// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admission and ordered reads for model supplied navigation extents and population evidence.

use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ptr;
use filament_exact::{Bounds, EffectiveId, ObjectReference, Stop, StorageBudget};
use ix_trace_rs::implements;

use crate::declaration::{OrderedIndex, StorageFailure, TypeEnvironment};
use crate::scratch::Scratch;

/// The side of a navigation relationship.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndSide {
    /// The source end.
    Source,
    /// The target end.
    Target,
}

/// The authenticated type and uniqueness flag supplied for one end.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelationshipEnd {
    /// The declared effective object type.
    pub object_type: EffectiveId,
    /// Whether this end declares uniqueness.
    pub unique: bool,
    /// Whether navigation over this end is ordered.
    pub ordered: bool,
    /// Whether this end can contain more than one value.
    pub multi_valued: bool,
}

/// One model supplied navigation relationship.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavigationRelationship<K> {
    /// Caller owned relationship identity.
    pub key: K,
    /// Source end declaration.
    pub source: RelationshipEnd,
    /// Target end declaration.
    pub target: RelationshipEnd,
}

/// Why a navigation table could not be admitted.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TableRefusal<K> {
    /// A key occurs more than once.
    #[error("duplicate navigation relationship")]
    DuplicateRelationshipKey(K),
    /// An end type is absent from the admitted model.
    #[error("unknown navigation relationship end type")]
    UnknownEndType {
        /// Relationship identity.
        relationship: K,
        /// Refused end.
        side: EndSide,
        /// The unknown declared type.
        object_type: EffectiveId,
    },
    /// Admission stopped: cancellation, a bound or an allocator denial.
    #[error("navigation table admission stopped: {0:?}")]
    Stopped(Stop),
}

impl<K> From<Stop> for TableRefusal<K> {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// The ordered position of `key` in `index`, polling once per comparison.
fn known(scratch: &Scratch<'_>, types: &TypeEnvironment, key: &EffectiveId) -> Result<bool, Stop> {
    scratch.poll()?;
    Ok(types.object_type_ref(key).is_some())
}

fn conforms(
    scratch: &Scratch<'_>,
    types: &TypeEnvironment,
    sub: &EffectiveId,
    sup: &EffectiveId,
) -> Result<bool, Stop> {
    scratch.poll()?;
    types.conforms_in(sub, sup, scratch)
}

/// Heap sort with one cancellation poll per step, so a stop is observed
/// without any allocation.
#[implements("FR-138-AC-5", "FR-138-AC-6")]
fn sort<T>(
    scratch: &Scratch<'_>,
    values: &mut [T],
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering, Stop>,
) -> Result<(), Stop> {
    fn sift<T>(
        scratch: &Scratch<'_>,
        values: &mut [T],
        mut root: usize,
        end: usize,
        compare: &mut impl FnMut(&T, &T) -> Result<Ordering, Stop>,
    ) -> Result<(), Stop> {
        loop {
            scratch.poll()?;
            let Some(mut child) = root
                .checked_mul(2)
                .and_then(|value| value.checked_add(1))
                .filter(|child| *child < end)
            else {
                return Ok(());
            };
            if child + 1 < end && compare(&values[child], &values[child + 1])?.is_lt() {
                child += 1;
            }
            if !compare(&values[root], &values[child])?.is_lt() {
                return Ok(());
            }
            values.swap(root, child);
            root = child;
        }
    }
    scratch.poll()?;
    for root in (0..values.len() / 2).rev() {
        sift(scratch, values, root, values.len(), compare)?;
    }
    for end in (1..values.len()).rev() {
        scratch.poll()?;
        values.swap(0, end);
        sift(scratch, values, 0, end, compare)?;
    }
    Ok(())
}

/// An admitted table of navigation relationships keyed by the caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavigationRelationshipTable<K: Ord + Clone> {
    entries: OrderedIndex<K, (RelationshipEnd, RelationshipEnd)>,
}

impl<K: Ord + Clone> NavigationRelationshipTable<K> {
    /// Admit an entire table; repeated keys precede unknown source and target types.
    ///
    /// # Errors
    /// The unchanged table refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn new(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, TableRefusal<K>> {
        Self::admit(types, declarations, &Scratch::new(bounds, storage))
    }

    fn admit(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        scratch: &Scratch<'_>,
    ) -> Result<Self, TableRefusal<K>> {
        let mut entries = OrderedIndex::default();
        for declaration in declarations {
            scratch.poll()?;
            let NavigationRelationship {
                key,
                source,
                target,
            } = declaration;
            if scratch.get(&entries, &key)?.is_some() {
                return Err(TableRefusal::DuplicateRelationshipKey(key));
            }
            for (side, end) in [(EndSide::Source, &source), (EndSide::Target, &target)] {
                if !known(scratch, types, &end.object_type)? {
                    return Err(TableRefusal::UnknownEndType {
                        relationship: key,
                        side,
                        object_type: scratch.effective(&end.object_type)?,
                    });
                }
            }
            scratch.insert(&mut entries, key, (source, target))?;
        }
        Ok(Self { entries })
    }

    /// The source and target declarations for `key`.
    pub fn ends(&self, key: &K) -> Option<(RelationshipEnd, RelationshipEnd)> {
        self.entries.get(key).cloned()
    }

    fn ends_with(
        &self,
        key: &K,
        scratch: &Scratch<'_>,
    ) -> Result<Option<(RelationshipEnd, RelationshipEnd)>, Stop> {
        let Some((source, target)) = scratch.get(&self.entries, key)? else {
            return Ok(None);
        };
        let copy = |end: &RelationshipEnd| -> Result<RelationshipEnd, Stop> {
            Ok(RelationshipEnd {
                object_type: scratch.effective(&end.object_type)?,
                unique: end.unique,
                ordered: end.ordered,
                multi_valued: end.multi_valued,
            })
        };
        Ok(Some((copy(source)?, copy(target)?)))
    }
}

/// One supplied relationship extent; instances retain their supplied order until admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelationshipExtent<K> {
    /// Relationship identity.
    pub relationship: K,
    /// Whether enumeration of this relationship was complete.
    pub complete: bool,
    /// Full relationship instances.
    pub instances: Vec<RelationshipInstance>,
}

/// One model supplied relationship instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelationshipInstance {
    /// Full source reference.
    pub source: ObjectReference,
    /// Full target reference.
    pub target: ObjectReference,
    /// Optional ordered positions for each end.
    pub positions: RelationshipPositions,
}

/// Optional source and target positions for an instance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RelationshipPositions {
    /// Position for the source end, when ordered and multi-valued.
    pub source: Option<u64>,
    /// Position for the target end, when ordered and multi-valued.
    pub target: Option<u64>,
}

/// One borrowed link in an admitted relationship observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservedRelationshipLink<'a> {
    /// The original whole source reference.
    pub source: &'a ObjectReference,
    /// The original whole target reference.
    pub target: &'a ObjectReference,
    /// Original coordinates at both ordered ends.
    pub positions: RelationshipPositions,
}

/// The immutable contents of one listed relationship extent.
#[derive(Clone, Copy, Debug)]
pub struct ObservedRelationshipExtent<'a> {
    extent: &'a StoredExtent,
}

impl<'a> ObservedRelationshipExtent<'a> {
    /// Whether this extent was listed as complete.
    pub const fn complete(self) -> bool {
        self.extent.complete
    }

    /// Every link in retained source-then-target key order.
    ///
    /// Repeated endpoint pairs follow their existing retained store order.
    /// The caller polls its execution owner between rows.
    pub fn links(self) -> impl ExactSizeIterator<Item = ObservedRelationshipLink<'a>> + Clone {
        self.extent
            .links
            .iter()
            .map(|link| ObservedRelationshipLink {
                source: &link.source,
                target: &link.target,
                positions: link.positions,
            })
    }
}

/// Whether a relationship was listed, and whether its listed extent is complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtentState {
    /// No extent was supplied.
    Unlisted,
    /// A listed extent has incomplete evidence.
    Incomplete,
    /// A listed extent has complete evidence, possibly with no instances.
    Complete,
}

/// Why an extent sequence could not be admitted.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ExtentRefusal<K> {
    /// Condition 1: the key is absent from the navigation table.
    #[error("not a navigation relationship")]
    NotNavigationRelationship {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
    },
    /// Condition 2: another extent in this call already names the relationship.
    #[error("duplicate extent")]
    DuplicateExtent {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
    },
    /// Condition 3: an actual reference type does not conform to its declared end.
    #[error("relationship end type mismatch")]
    EndTypeMismatch {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
        /// Zero based instance index.
        instance_index: usize,
        /// Refused end.
        side: EndSide,
        /// Type carried by the full reference.
        actual_type: EffectiveId,
        /// Authenticated declared end type.
        declared_type: EffectiveId,
    },
    /// Condition 4: a repeated full triple when either end is unique.
    #[error("duplicate relationship triple")]
    DuplicateTriple {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
        /// Zero based instance index.
        instance_index: usize,
    },
    /// An ordered multi-valued end lacks a position.
    #[error("missing ordered relationship position")]
    MissingPosition {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
        /// Zero based instance index.
        instance_index: usize,
        /// End whose position is missing.
        side: EndSide,
    },
    /// A position was supplied for an unordered or single-valued end.
    #[error("unexpected relationship position")]
    UnexpectedPosition {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
        /// Zero based instance index.
        instance_index: usize,
        /// End with an unexpected position.
        side: EndSide,
    },
    /// Two instances in the same opposite-end group have the same position.
    #[error("duplicate relationship position")]
    DuplicatePosition {
        /// Relationship identity.
        relationship: K,
        /// Zero based extent index.
        extent_index: usize,
        /// Zero based instance index of the later occurrence.
        instance_index: usize,
        /// End whose position repeats.
        side: EndSide,
        /// Zero based instance index of the earlier occurrence.
        earlier_instance_index: usize,
    },
    /// Admission stopped: cancellation, a bound or an allocator denial.
    #[error("extent admission stopped: {0:?}")]
    Stopped(Stop),
}

impl<K> From<Stop> for ExtentRefusal<K> {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredLink {
    source: ObjectReference,
    target: ObjectReference,
    positions: RelationshipPositions,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredExtent {
    complete: bool,
    links: Vec<StoredLink>,
    // Private immutable permutations of 0..links.len(); every index is valid for links.
    targets: Vec<usize>,
    sources: Vec<usize>,
}

/// One transactionally admitted sequence of relationship extents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelationshipExtentStore<K: Ord + Clone> {
    extents: OrderedIndex<K, StoredExtent>,
}

impl<K: Ord + Clone> RelationshipExtentStore<K> {
    /// Admit a sequence in one call, stopping at the first condition failure.
    ///
    /// # Errors
    /// The unchanged ordered extent refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn new(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, ExtentRefusal<K>> {
        Self::admit(types, table, extents, &Scratch::new(bounds, storage))
    }

    fn admit(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        scratch: &Scratch<'_>,
    ) -> Result<Self, ExtentRefusal<K>> {
        let mut admitted = OrderedIndex::default();
        for (extent_index, extent) in extents.into_iter().enumerate() {
            scratch.poll()?;
            let RelationshipExtent {
                relationship,
                complete,
                instances,
            } = extent;
            let Some((source_end, target_end)) = table.ends_with(&relationship, scratch)? else {
                return Err(ExtentRefusal::NotNavigationRelationship {
                    relationship,
                    extent_index,
                });
            };
            if scratch.get(&admitted, &relationship)?.is_some() {
                return Err(ExtentRefusal::DuplicateExtent {
                    relationship,
                    extent_index,
                });
            }
            for (instance_index, instance) in instances.iter().enumerate() {
                scratch.poll()?;
                for (side, actual, declared) in [
                    (
                        EndSide::Source,
                        instance.source.object_type(),
                        &source_end.object_type,
                    ),
                    (
                        EndSide::Target,
                        instance.target.object_type(),
                        &target_end.object_type,
                    ),
                ] {
                    if !known(scratch, types, actual)?
                        || !conforms(scratch, types, actual, declared)?
                    {
                        return Err(ExtentRefusal::EndTypeMismatch {
                            relationship,
                            extent_index,
                            instance_index,
                            side,
                            actual_type: scratch.effective(actual)?,
                            declared_type: scratch.effective(declared)?,
                        });
                    }
                }
                if source_end.unique || target_end.unique {
                    for prior in &instances[..instance_index] {
                        scratch.poll()?;
                        if scratch.compare(&prior.source, &instance.source)?.is_eq()
                            && scratch.compare(&prior.target, &instance.target)?.is_eq()
                        {
                            return Err(ExtentRefusal::DuplicateTriple {
                                relationship,
                                extent_index,
                                instance_index,
                            });
                        }
                    }
                }
                for (side, end, position) in [
                    (EndSide::Source, &source_end, instance.positions.source),
                    (EndSide::Target, &target_end, instance.positions.target),
                ] {
                    scratch.poll()?;
                    if end.ordered && end.multi_valued {
                        let Some(position) = position else {
                            return Err(ExtentRefusal::MissingPosition {
                                relationship,
                                extent_index,
                                instance_index,
                                side,
                            });
                        };
                        for (earlier_instance_index, prior) in
                            instances[..instance_index].iter().enumerate()
                        {
                            scratch.poll()?;
                            let repeated = match side {
                                EndSide::Source => {
                                    scratch.compare(&prior.target, &instance.target)?.is_eq()
                                        && prior.positions.source == Some(position)
                                }
                                EndSide::Target => {
                                    scratch.compare(&prior.source, &instance.source)?.is_eq()
                                        && prior.positions.target == Some(position)
                                }
                            };
                            if repeated {
                                return Err(ExtentRefusal::DuplicatePosition {
                                    relationship,
                                    extent_index,
                                    instance_index,
                                    side,
                                    earlier_instance_index,
                                });
                            }
                        }
                    } else if position.is_some() {
                        return Err(ExtentRefusal::UnexpectedPosition {
                            relationship,
                            extent_index,
                            instance_index,
                            side,
                        });
                    }
                }
            }
            let mut links = scratch.vector(instances.len())?;
            for instance in instances {
                scratch.push(
                    &mut links,
                    StoredLink {
                        source: instance.source,
                        target: instance.target,
                        positions: instance.positions,
                    },
                )?;
            }
            sort(scratch, &mut links, &mut |left, right| {
                let order = scratch.compare(&left.source, &right.source)?;
                if order.is_eq() {
                    scratch.compare(&left.target, &right.target)
                } else {
                    Ok(order)
                }
            })?;
            let mut targets = scratch.vector(links.len())?;
            for index in 0..links.len() {
                scratch.push(&mut targets, index)?;
            }
            sort(scratch, &mut targets, &mut |&a, &b| {
                let left = &links[a];
                let right = &links[b];
                let order = scratch.compare(&left.source, &right.source)?;
                if !order.is_eq() {
                    return Ok(order);
                }
                let order = if target_end.ordered && target_end.multi_valued {
                    left.positions.target.cmp(&right.positions.target)
                } else {
                    scratch.compare(&left.target, &right.target)?
                };
                if !order.is_eq() {
                    return Ok(order);
                }
                Ok(a.cmp(&b))
            })?;
            let mut sources = scratch.vector(links.len())?;
            for index in 0..links.len() {
                scratch.push(&mut sources, index)?;
            }
            sort(scratch, &mut sources, &mut |&a, &b| {
                let left = &links[a];
                let right = &links[b];
                let order = scratch.compare(&left.target, &right.target)?;
                if !order.is_eq() {
                    return Ok(order);
                }
                let order = if source_end.ordered && source_end.multi_valued {
                    left.positions.source.cmp(&right.positions.source)
                } else {
                    scratch.compare(&left.source, &right.source)?
                };
                if !order.is_eq() {
                    return Ok(order);
                }
                Ok(a.cmp(&b))
            })?;
            scratch.insert(
                &mut admitted,
                relationship,
                StoredExtent {
                    complete,
                    links,
                    targets,
                    sources,
                },
            )?;
        }
        Ok(Self { extents: admitted })
    }

    /// The listed state of `relationship`.
    pub fn state(&self, relationship: &K) -> ExtentState {
        match self.extents.get(relationship) {
            None => ExtentState::Unlisted,
            Some(extent) if extent.complete => ExtentState::Complete,
            Some(_) => ExtentState::Incomplete,
        }
    }

    /// Whether this relationship has a listed complete extent.
    pub fn complete(&self, relationship: &K) -> bool {
        self.state(relationship) == ExtentState::Complete
    }

    /// Borrow a listed extent and its original endpoint coordinates.
    ///
    /// `None` means that the relationship was unlisted. A listed empty
    /// extent has an empty link iterator and retains its completeness.
    #[implements("FR-138-AC-7")]
    pub fn observed_extent(
        &self,
        relationship: &K,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<ObservedRelationshipExtent<'_>>, Stop> {
        Ok(Scratch::new(bounds, storage)
            .get(&self.extents, relationship)?
            .map(|extent| ObservedRelationshipExtent { extent }))
    }

    /// Targets for the whole source reference, ordered by position or whole target key.
    pub fn targets<'a>(
        &'a self,
        relationship: &K,
        source: &ObjectReference,
    ) -> impl Iterator<Item = &'a ObjectReference> {
        let (links, order) = self
            .extents
            .get(relationship)
            .map_or((&[][..], &[][..]), |extent| {
                (extent.links.as_slice(), extent.targets.as_slice())
            });
        let start = order.partition_point(|&index| &links[index].source < source);
        let end = order.partition_point(|&index| &links[index].source <= source);
        order
            .get(start..end)
            .into_iter()
            .flatten()
            .map(|&index| &links[index].target)
    }

    /// Sources for the whole target reference, ordered by position or whole source key.
    pub fn sources<'a>(
        &'a self,
        relationship: &K,
        target: &ObjectReference,
    ) -> impl Iterator<Item = &'a ObjectReference> {
        let (links, order) = self
            .extents
            .get(relationship)
            .map_or((&[][..], &[][..]), |extent| {
                (extent.links.as_slice(), extent.sources.as_slice())
            });
        let start = order.partition_point(|&index| &links[index].target < target);
        let end = order.partition_point(|&index| &links[index].target <= target);
        order
            .get(start..end)
            .into_iter()
            .flatten()
            .map(|&index| &links[index].source)
    }
}

/// A checked population row with caller ordered, nonempty covered types.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PopulationEntry<P: Ord> {
    population: P,
    covered_types: Vec<EffectiveId>,
    complete: bool,
}

/// Why a population entry could not be constructed.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PopulationEntryFailure {
    /// No covered type was supplied.
    #[error("population entry has no covered types")]
    EmptyCoveredTypes,
    /// A covered type was repeated.
    #[error("duplicate covered type {0:?}")]
    DuplicateCoveredType(EffectiveId),
    /// Construction stopped: cancellation, a bound or an allocator denial.
    #[error("population entry stopped: {0:?}")]
    Stopped(Stop),
}

impl From<Stop> for PopulationEntryFailure {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl<P: Ord> PopulationEntry<P> {
    /// Fallibly retain a nonempty, duplicate free sequence in caller order.
    /// The supplied population identity moves without a copy.
    ///
    /// # Errors
    /// The unchanged population-entry refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn try_new(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, PopulationEntryFailure> {
        let scratch = Scratch::new(bounds, storage);
        let mut covered = Vec::new();
        for object_type in covered_types {
            scratch.poll()?;
            for prior in &covered {
                if scratch.compare(prior, &object_type)?.is_eq() {
                    return Err(PopulationEntryFailure::DuplicateCoveredType(object_type));
                }
            }
            scratch.push(&mut covered, object_type)?;
        }
        if covered.is_empty() {
            return Err(PopulationEntryFailure::EmptyCoveredTypes);
        }
        Ok(Self {
            population,
            covered_types: covered,
            complete,
        })
    }

    /// Copy an admitted row using its original population-key owner. The
    /// callback copies that actual key and reports its own stop.
    ///
    /// # Errors
    /// The callback's stop, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn try_clone(
        &self,
        bounds: &Bounds,
        storage: &StorageBudget,
        copy_population: &mut impl FnMut(&P) -> Result<P, Stop>,
    ) -> Result<Self, Stop> {
        self.copy(&Scratch::new(bounds, storage), copy_population)
    }

    fn copy(
        &self,
        scratch: &Scratch<'_>,
        copy_population: &mut impl FnMut(&P) -> Result<P, Stop>,
    ) -> Result<Self, Stop> {
        scratch.poll()?;
        let population = copy_population(&self.population)?;
        let mut covered_types = scratch.vector(self.covered_types.len())?;
        for value in &self.covered_types {
            let value = scratch.effective(value)?;
            scratch.push(&mut covered_types, value)?;
        }
        Ok(Self {
            population,
            covered_types,
            complete: self.complete,
        })
    }

    /// The caller supplied population identity.
    pub fn population(&self) -> &P {
        &self.population
    }

    /// Covered types in their caller supplied order.
    pub fn covered_types(&self) -> &[EffectiveId] {
        &self.covered_types
    }

    /// The explicit completeness state of this population.
    pub fn complete(&self) -> bool {
        self.complete
    }
}

/// Pulls authenticated population rows from the model owner.
pub trait PopulationEnumerator<P: Ord + Clone> {
    /// The enumerator's original failure type.
    type Error;
    /// `None` means normal exhaustion; an error means incomplete traversal.
    fn next_row(&mut self) -> Result<Option<PopulationEntry<P>>, Self::Error>;
}

/// Why retaining a population row failed.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ManifestFailure<P> {
    /// A retained population identity was repeated.
    #[error("duplicate population")]
    DuplicatePopulation(P),
    /// A retained row names a type absent from the environment.
    #[error("unknown covered type")]
    UnknownCoveredType {
        /// Population identity.
        population: P,
        /// First unknown type in caller order.
        covered_type: EffectiveId,
    },
    /// Retention stopped: cancellation, a bound or an allocator denial.
    #[error("manifest stopped: {0:?}")]
    Stopped(Stop),
}

impl<P> From<Stop> for ManifestFailure<P> {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// Why population enumeration stopped before normal exhaustion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StopReason<E> {
    /// One probe row exceeded the number retained.
    RowLimit {
        /// Maximum number of retained rows.
        limit: usize,
    },
    /// The enumerator failed, retaining the rows before this pull.
    EnumeratorError(E),
}

/// Manifest traversal state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestState {
    /// Normal exhaustion established closure.
    Closed,
    /// Enumeration stopped before exhaustion.
    Partial,
}

/// Population rows proved complete by normal enumerator exhaustion.
#[derive(Clone, Debug)]
pub struct ClosedPopulationManifest<'t, P: Ord + Clone> {
    rows: Vec<PopulationEntry<P>>,
    coverage: Vec<(EffectiveId, bool)>,
    source_rows: usize,
    types: CatalogTypes<'t>,
}

/// Immutable, validated package population declarations shared by state views.
#[derive(Clone, Debug)]
pub struct PopulationCatalog<'t, P: Ord + Clone> {
    rows: Vec<PopulationDeclaration<P>>,
    coverage: Vec<(EffectiveId, Vec<usize>)>,
    types: CatalogTypes<'t>,
}

#[derive(Clone, Debug)]
enum CatalogTypes<'t> {
    Borrowed(&'t TypeEnvironment),
    Shared(alloc::sync::Arc<dyn TypeEnvironmentOwner>),
}

/// A genuine retained native owner of an admitted type environment.
///
/// The projection must be a stable direct borrow of that owner's original
/// field, without allocation, traversal, cloning or a replacement environment.
/// This permits a broader checked/package owner to retain its actual field;
/// it does not require an Arc alias to an interior TypeEnvironment.
pub trait TypeEnvironmentOwner: core::fmt::Debug + Send + Sync {
    /// Borrow the original admitted environment retained by this owner.
    fn type_environment(&self) -> &TypeEnvironment;
}

impl TypeEnvironmentOwner for TypeEnvironment {
    #[implements("FR-138-AC-5")]
    fn type_environment(&self) -> &TypeEnvironment {
        self
    }
}

impl CatalogTypes<'_> {
    #[implements("FR-138-AC-5")]
    fn get(&self) -> &TypeEnvironment {
        match self {
            Self::Borrowed(types) => types,
            Self::Shared(types) => types.type_environment(),
        }
    }
}

#[derive(Clone, Debug)]
struct PopulationDeclaration<P: Ord> {
    population: P,
    covered_types: Vec<EffectiveId>,
}

/// Per-state completeness choices over a shared population catalog.
#[derive(Clone, Debug)]
pub struct PopulationStateView<'c, 't, P: Ord + Clone> {
    catalog: &'c PopulationCatalog<'t, P>,
    complete: Vec<P>,
}

/// Why a state completeness set could not be admitted against a catalog.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PopulationStateRefusal<P> {
    /// A complete population is not declared in the catalog.
    #[error("unknown complete population")]
    UnknownCompletePopulation(P),
    /// A complete population identity is repeated.
    #[error("duplicate complete population")]
    DuplicateCompletePopulation(P),
    /// Admission stopped: cancellation, a bound or an allocator denial.
    #[error("state completeness stopped: {0:?}")]
    Stopped(Stop),
}

/// Rows retained before a row limit or enumerator error.
#[derive(Clone, Debug)]
pub struct PartialPopulationRows<'t, P: Ord + Clone, E> {
    rows: Vec<PopulationEntry<P>>,
    source_rows: usize,
    stop: StopReason<E>,
    types: CatalogTypes<'t>,
}

/// Closed or partial population enumeration, with no caller controlled state constructor.
#[derive(Clone, Debug)]
pub struct ManifestOutcome<'t, P: Ord + Clone, E> {
    state: OutcomeState<'t, P, E>,
}

#[derive(Clone, Debug)]
enum OutcomeState<'t, P: Ord + Clone, E> {
    Closed(ClosedPopulationManifest<'t, P>),
    Partial(PartialPopulationRows<'t, P, E>),
}

impl<P> From<Stop> for PopulationStateRefusal<P> {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl<'t, P: Ord + Clone> ClosedPopulationManifest<'t, P> {
    /// Enumerate at most `row_limit` retained rows and one probe row.
    ///
    /// # Errors
    /// The unchanged manifest refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_enumerator<E: PopulationEnumerator<P>>(
        types: &'t TypeEnvironment,
        enumerator: &mut E,
        row_limit: usize,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<ManifestOutcome<'t, P, E::Error>, ManifestFailure<P>> {
        Self::admit(
            CatalogTypes::Borrowed(types),
            enumerator,
            row_limit,
            &Scratch::new(bounds, storage),
        )
    }

    fn admit<N: PopulationEnumerator<P>>(
        types: CatalogTypes<'t>,
        enumerator: &mut N,
        row_limit: usize,
        scratch: &Scratch<'_>,
    ) -> Result<ManifestOutcome<'t, P, N::Error>, ManifestFailure<P>> {
        let mut rows: Vec<PopulationEntry<P>> = Vec::new();
        let mut source_rows = 0usize;
        loop {
            scratch.poll()?;
            match enumerator.next_row() {
                Ok(None) => {
                    let coverage = build_coverage(types.get(), &rows, scratch)?;
                    return Ok(ManifestOutcome {
                        state: OutcomeState::Closed(Self {
                            rows,
                            coverage,
                            source_rows,
                            types,
                        }),
                    });
                }
                Err(error) => {
                    return Ok(ManifestOutcome {
                        state: OutcomeState::Partial(PartialPopulationRows {
                            rows,
                            source_rows,
                            stop: StopReason::EnumeratorError(error),
                            types,
                        }),
                    })
                }
                Ok(Some(row)) => {
                    source_rows = source_rows
                        .checked_add(1)
                        .ok_or_else(|| Stop::from(StorageFailure::Capacity))?;
                    if rows.len() == row_limit {
                        return Ok(ManifestOutcome {
                            state: OutcomeState::Partial(PartialPopulationRows {
                                rows,
                                source_rows,
                                stop: StopReason::RowLimit { limit: row_limit },
                                types,
                            }),
                        });
                    }
                    let position = crate::declaration::ordered_position(&rows, |existing| {
                        scratch.poll()?;
                        Ok::<_, Stop>(existing.population.cmp(&row.population))
                    })?;
                    let position = match position {
                        Ok(_) => return Err(ManifestFailure::DuplicatePopulation(row.population)),
                        Err(position) => position,
                    };
                    for covered_type in &row.covered_types {
                        if !known(scratch, types.get(), covered_type)? {
                            let covered_type = scratch.effective(covered_type)?;
                            return Err(ManifestFailure::UnknownCoveredType {
                                population: row.population,
                                covered_type,
                            });
                        }
                    }
                    scratch.reserve(&mut rows, 1)?;
                    rows.insert(position, row);
                }
            }
        }
    }
}

impl<P: Ord + Clone> ClosedPopulationManifest<'static, P> {
    /// Retain the caller's genuine already-owned type root without cloning its
    /// descriptor graph. Moving the Arc does not acquire another reference.
    ///
    /// # Errors
    /// The unchanged manifest refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_shared_enumerator<N: PopulationEnumerator<P>>(
        types: alloc::sync::Arc<TypeEnvironment>,
        enumerator: &mut N,
        row_limit: usize,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<ManifestOutcome<'static, P, N::Error>, ManifestFailure<P>> {
        Self::from_retained_enumerator(types, enumerator, row_limit, bounds, storage)
    }

    /// Retain an actual broader checked/package root and its original type
    /// environment projection. The already owned Arc moves without a new pin.
    /// Consumer preparation must supply that genuine original native owner.
    ///
    /// # Errors
    /// The unchanged manifest refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_retained_enumerator<N: PopulationEnumerator<P>>(
        owner: alloc::sync::Arc<dyn TypeEnvironmentOwner>,
        enumerator: &mut N,
        row_limit: usize,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<ManifestOutcome<'static, P, N::Error>, ManifestFailure<P>> {
        Self::admit(
            CatalogTypes::Shared(owner),
            enumerator,
            row_limit,
            &Scratch::new(bounds, storage),
        )
    }
}

fn build_coverage<P: Ord>(
    types: &TypeEnvironment,
    rows: &[PopulationEntry<P>],
    scratch: &Scratch<'_>,
) -> Result<Vec<(EffectiveId, bool)>, Stop> {
    let mut coverage = Vec::new();
    for declared in types.object_types() {
        scratch.poll()?;
        let actual = declared.key_ref();
        let mut any = false;
        let mut all_complete = true;
        for row in rows {
            scratch.poll()?;
            for member in &row.covered_types {
                if conforms(scratch, types, actual, member)? {
                    any = true;
                    all_complete &= row.complete;
                    break;
                }
            }
        }
        if any {
            let actual = scratch.effective(actual)?;
            scratch.push(&mut coverage, (actual, all_complete))?;
        }
    }
    sort(scratch, &mut coverage, &mut |(a, _), (b, _)| {
        scratch.compare(a, b)
    })?;
    Ok(coverage)
}

impl<'t, P: Ord + Clone> ClosedPopulationManifest<'t, P> {
    /// Retained rows sorted by population identity.
    pub fn rows(&self) -> impl Iterator<Item = &PopulationEntry<P>> {
        self.rows.iter()
    }
    /// Number of pulled source rows.
    pub fn source_rows(&self) -> usize {
        self.source_rows
    }
}

impl<'t, P: Ord + Clone> PopulationCatalog<'t, P> {
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5")]
    fn from_rows_with_types(
        types: CatalogTypes<'t>,
        rows: Vec<PopulationEntry<P>>,
        scratch: &Scratch<'_>,
    ) -> Result<Self, Stop> {
        let environment = types.get();
        let mut declarations = scratch.vector(rows.len())?;
        for row in rows {
            scratch.push(
                &mut declarations,
                PopulationDeclaration {
                    population: row.population,
                    covered_types: row.covered_types,
                },
            )?;
        }
        let rows = declarations;
        let mut coverage: Vec<(EffectiveId, Vec<usize>)> = Vec::new();
        for declared in environment.object_types() {
            scratch.poll()?;
            let actual = declared.key_ref();
            let mut row_indices = Vec::new();
            for (index, row) in rows.iter().enumerate() {
                scratch.poll()?;
                for member in &row.covered_types {
                    if conforms(scratch, environment, actual, member)? {
                        scratch.push(&mut row_indices, index)?;
                        break;
                    }
                }
            }
            if !row_indices.is_empty() {
                let actual = scratch.effective(actual)?;
                scratch.push(&mut coverage, (actual, row_indices))?;
            }
        }
        sort(scratch, &mut coverage, &mut |(a, _), (b, _)| {
            scratch.compare(a, b)
        })?;
        Ok(Self {
            rows,
            coverage,
            types,
        })
    }

    /// The exact environment used to validate and index this catalog.
    #[implements("FR-119-AC-26")]
    #[implements("FR-138-AC-5")]
    pub fn types(&self) -> &TypeEnvironment {
        self.types.get()
    }

    /// Admit state-specific complete population identities in caller order.
    /// The immutable catalog and its actual validation root remain borrowed.
    ///
    /// # Errors
    /// The unchanged completeness refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn state_view(
        &self,
        complete_populations: impl IntoIterator<Item = P>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<PopulationStateView<'_, 't, P>, PopulationStateRefusal<P>> {
        let scratch = Scratch::new(bounds, storage);
        let mut complete = Vec::new();
        for population in complete_populations {
            scratch.poll()?;
            for prior in &complete {
                scratch.poll()?;
                if prior == &population {
                    return Err(PopulationStateRefusal::DuplicateCompletePopulation(
                        population,
                    ));
                }
            }
            if crate::declaration::ordered_position(&self.rows, |row| {
                scratch.poll()?;
                Ok::<_, Stop>(row.population.cmp(&population))
            })?
            .is_err()
            {
                return Err(PopulationStateRefusal::UnknownCompletePopulation(
                    population,
                ));
            }
            scratch.push(&mut complete, population)?;
        }
        sort(&scratch, &mut complete, &mut |a, b| {
            scratch.poll()?;
            Ok(a.cmp(b))
        })?;
        Ok(PopulationStateView {
            catalog: self,
            complete,
        })
    }

    /// Population identities indexed as covering `actual`, in identity order.
    #[implements("FR-119-AC-25")]
    pub fn populations_covering(&self, actual: &EffectiveId) -> impl Iterator<Item = &P> {
        self.coverage
            .binary_search_by(|(object_type, _)| object_type.cmp(actual))
            .ok()
            .and_then(|position| self.coverage.get(position))
            .map(|(_, indices)| indices.as_slice())
            .into_iter()
            .flatten()
            .filter_map(|index| self.rows.get(*index).map(|row| &row.population))
    }
}

impl<P: Ord + Clone> PopulationStateView<'_, '_, P> {
    /// Whether complete catalog rows cover `actual` under this state's choices.
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5")]
    pub fn closed_coverage(&self, types: &TypeEnvironment, actual: &EffectiveId) -> bool {
        if !ptr::eq(self.catalog.types(), types) {
            return false;
        }
        let Some((_, candidates)) = self
            .catalog
            .coverage
            .binary_search_by(|(object_type, _)| object_type.cmp(actual))
            .ok()
            .and_then(|position| self.catalog.coverage.get(position))
        else {
            return false;
        };
        candidates.iter().all(|index| {
            self.catalog
                .rows
                .get(*index)
                .is_some_and(|row| self.complete.binary_search(&row.population).is_ok())
        })
    }
}

impl<'t, P: Ord + Clone, E> PartialPopulationRows<'t, P, E> {
    /// Retained rows sorted by population identity.
    pub fn rows(&self) -> impl Iterator<Item = &PopulationEntry<P>> {
        self.rows.iter()
    }
    /// Number of pulled source rows, including a row limit probe.
    pub fn source_rows(&self) -> usize {
        self.source_rows
    }
    /// The typed stop reason.
    pub fn stop(&self) -> &StopReason<E> {
        &self.stop
    }
}

impl<'t, P: Ord + Clone, E> ManifestOutcome<'t, P, E> {
    /// Retain the admitted source rows through their actual copy owners.
    /// No cloned row or partially copied output is published after a stop.
    ///
    /// # Errors
    /// The callback's stop, or the [`Stop`] of the caller's bounds.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn copy_rows(
        &self,
        bounds: &Bounds,
        storage: &StorageBudget,
        copy_population: &mut impl FnMut(&P) -> Result<P, Stop>,
    ) -> Result<Vec<PopulationEntry<P>>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let count = match &self.state {
            OutcomeState::Closed(closed) => closed.rows.len(),
            OutcomeState::Partial(partial) => partial.rows.len(),
        };
        let mut result = scratch.vector(count)?;
        for row in self.rows() {
            scratch.poll()?;
            let row = row.copy(&scratch, copy_population)?;
            scratch.push(&mut result, row)?;
        }
        Ok(result)
    }

    /// Whether enumeration exhausted normally.
    pub fn state(&self) -> ManifestState {
        match self.state {
            OutcomeState::Closed(_) => ManifestState::Closed,
            OutcomeState::Partial(_) => ManifestState::Partial,
        }
    }
    /// The closed view, only after normal exhaustion.
    pub fn closed(&self) -> Option<&ClosedPopulationManifest<'t, P>> {
        match &self.state {
            OutcomeState::Closed(closed) => Some(closed),
            OutcomeState::Partial(_) => None,
        }
    }
    /// The partial view, only after an early stop.
    pub fn partial(&self) -> Option<&PartialPopulationRows<'t, P, E>> {
        match &self.state {
            OutcomeState::Closed(_) => None,
            OutcomeState::Partial(partial) => Some(partial),
        }
    }
    /// Retained rows sorted by population identity.
    pub fn rows(&self) -> impl Iterator<Item = &PopulationEntry<P>> {
        match &self.state {
            OutcomeState::Closed(closed) => closed.rows.iter(),
            OutcomeState::Partial(partial) => partial.rows.iter(),
        }
    }
    /// Number of successfully pulled rows, including a row limit probe.
    pub fn source_rows(&self) -> usize {
        match &self.state {
            OutcomeState::Closed(closed) => closed.source_rows,
            OutcomeState::Partial(partial) => partial.source_rows,
        }
    }
    /// The stop reason, absent only after normal exhaustion.
    pub fn stop(&self) -> Option<&StopReason<E>> {
        self.partial().map(PartialPopulationRows::stop)
    }

    /// Consume a normally exhausted outcome into a reusable population catalog.
    /// A shared input root remains the exact same owner, making this catalog
    /// static when the original manifest retained a static root.
    ///
    /// # Errors
    /// The unchanged manifest refusal, or the [`Stop`] of the caller's bounds.
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn into_catalog(
        self,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<PopulationCatalog<'t, P>>, ManifestFailure<P>> {
        match self.state {
            OutcomeState::Closed(closed) => PopulationCatalog::from_rows_with_types(
                closed.types,
                closed.rows,
                &Scratch::new(bounds, storage),
            )
            .map(Some)
            .map_err(ManifestFailure::from),
            OutcomeState::Partial(_) => Ok(None),
        }
    }

    #[implements("FR-138-AC-5")]
    pub(crate) fn closed_coverage(&self, types: &TypeEnvironment, actual: &EffectiveId) -> bool {
        let OutcomeState::Closed(closed) = &self.state else {
            return false;
        };
        if !ptr::eq(closed.types.get(), types) {
            return false;
        }
        closed
            .coverage
            .binary_search_by(|(object_type, _)| object_type.cmp(actual))
            .ok()
            .and_then(|position| closed.coverage.get(position))
            .is_some_and(|(_, complete)| *complete)
    }
}

impl<'t, P: Ord + Clone + PartialEq> PartialEq for ClosedPopulationManifest<'t, P> {
    #[implements("FR-138-AC-5")]
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.types.get(), other.types.get())
            && self.source_rows == other.source_rows
            && self.rows == other.rows
    }
}
impl<'t, P: Ord + Clone + Eq> Eq for ClosedPopulationManifest<'t, P> {}
impl<'t, P: Ord + Clone + PartialEq, E: PartialEq> PartialEq for PartialPopulationRows<'t, P, E> {
    #[implements("FR-138-AC-5")]
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.types.get(), other.types.get())
            && self.source_rows == other.source_rows
            && self.rows == other.rows
            && self.stop == other.stop
    }
}
impl<'t, P: Ord + Clone + Eq, E: Eq> Eq for PartialPopulationRows<'t, P, E> {}
impl<'t, P: Ord + Clone + PartialEq, E: PartialEq> PartialEq for ManifestOutcome<'t, P, E> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.state, &other.state) {
            (OutcomeState::Closed(a), OutcomeState::Closed(b)) => a == b,
            (OutcomeState::Partial(a), OutcomeState::Partial(b)) => a == b,
            (OutcomeState::Closed(_), OutcomeState::Partial(_))
            | (OutcomeState::Partial(_), OutcomeState::Closed(_)) => false,
        }
    }
}
impl<'t, P: Ord + Clone + Eq, E: Eq> Eq for ManifestOutcome<'t, P, E> {}

/// Result of resolving a full object reference against held objects and population evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution {
    /// The object is admitted in the closure.
    Present,
    /// Exhaustive, complete covering evidence proves the object missing.
    Dangling,
    /// The supplied evidence cannot establish absence.
    Undecidable,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declaration::{ObjectTypeDeclaration, TypeEnvironmentLimits};
    use alloc::vec;
    use filament_exact::{
        Cancel, CancelCause, Needed, ObjectId, PhysicalStop, StorageClass, ValueLimits,
    };
    use ix_trace_rs::trace;

    fn limits() -> ValueLimits {
        ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        }
    }

    fn bounds() -> Bounds {
        Bounds::new(limits(), Cancel::new())
    }

    fn storage(bound: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bound)
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "fixture supplies identities; production mints none"
    )]
    fn ty(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    fn types() -> TypeEnvironment {
        TypeEnvironment::bounded(
            [],
            [
                ObjectTypeDeclaration::new(ty(1), "A", vec![]),
                ObjectTypeDeclaration::new(ty(2), "B", vec![]),
            ],
            TypeEnvironmentLimits::default(),
            &bounds(),
            &storage(u64::MAX),
        )
        .expect("fixture model")
    }

    fn reference(object_type: u8) -> ObjectReference {
        ObjectReference::construct(
            crate::test_identity::universe(9),
            ty(object_type),
            ObjectId::construct("x".into(), &bounds(), &storage(u64::MAX)).expect("fixture id"),
            &bounds(),
            &storage(u64::MAX),
        )
        .expect("fixture reference")
    }

    fn relationship_instance(
        source: ObjectReference,
        target: ObjectReference,
    ) -> RelationshipInstance {
        RelationshipInstance {
            source,
            target,
            positions: RelationshipPositions::default(),
        }
    }

    fn declaration() -> NavigationRelationship<&'static str> {
        NavigationRelationship {
            key: "r",
            source: RelationshipEnd {
                object_type: ty(1),
                unique: true,
                ordered: false,
                multi_valued: true,
            },
            target: RelationshipEnd {
                object_type: ty(2),
                unique: true,
                ordered: false,
                multi_valued: true,
            },
        }
    }

    fn extent() -> RelationshipExtent<&'static str> {
        RelationshipExtent {
            relationship: "r",
            complete: true,
            instances: vec![relationship_instance(reference(1), reference(2))],
        }
    }

    fn table(types: &TypeEnvironment) -> NavigationRelationshipTable<&'static str> {
        NavigationRelationshipTable::new(types, [declaration()], &bounds(), &storage(u64::MAX))
            .unwrap()
    }

    fn stopped_bytes(stop: &Stop) -> (u64, u64) {
        match stop {
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound,
                requested: Needed::Exact(needed),
                ..
            }) => (*bound, *needed),
            other => panic!("expected a workspace limit, got {other:?}"),
        }
    }

    #[test]
    #[trace("FR-138-AC-7")]
    fn borrowed_extent_preserves_original_positions_and_completeness() {
        let bounds = bounds();
        let storage = storage(u64::MAX);
        let types = types();
        let mut relationship = declaration();
        relationship.source.ordered = true;
        relationship.target.ordered = true;
        let mut empty = relationship.clone();
        empty.key = "empty";
        let table =
            NavigationRelationshipTable::new(&types, [relationship, empty], &bounds, &storage)
                .unwrap();
        let source = reference(1);
        let target_a = ObjectReference::construct(
            reference(2).universe().clone(),
            ty(2),
            ObjectId::construct("a".into(), &bounds, &storage).unwrap(),
            &bounds,
            &storage,
        )
        .unwrap();
        let target_b = reference(2);
        let later_source = ObjectReference::construct(
            source.universe().clone(),
            ty(1),
            ObjectId::construct("z".into(), &bounds, &storage).unwrap(),
            &bounds,
            &storage,
        )
        .unwrap();
        let a = RelationshipPositions {
            source: Some(7),
            target: Some(29),
        };
        let b = RelationshipPositions {
            source: Some(23),
            target: Some(11),
        };
        let crossed = RelationshipPositions {
            source: Some(2),
            target: Some(17),
        };
        let store = RelationshipExtentStore::new(
            &types,
            &table,
            [
                RelationshipExtent {
                    relationship: "r",
                    complete: false,
                    instances: vec![
                        RelationshipInstance {
                            source: later_source.clone(),
                            target: target_a.clone(),
                            positions: crossed,
                        },
                        RelationshipInstance {
                            source: source.clone(),
                            target: target_b.clone(),
                            positions: b,
                        },
                        RelationshipInstance {
                            source: source.clone(),
                            target: target_a.clone(),
                            positions: a,
                        },
                    ],
                },
                RelationshipExtent {
                    relationship: "empty",
                    complete: true,
                    instances: vec![],
                },
            ],
            &bounds,
            &storage,
        )
        .unwrap();
        let zero = StorageBudget::new(StorageClass::Workspace, 0);
        let view = store
            .observed_extent(&"r", &bounds, &zero)
            .unwrap()
            .unwrap();
        assert!(!view.complete());
        assert!(view.links().eq([
            ObservedRelationshipLink {
                source: &source,
                target: &target_a,
                positions: a,
            },
            ObservedRelationshipLink {
                source: &source,
                target: &target_b,
                positions: b,
            },
            ObservedRelationshipLink {
                source: &later_source,
                target: &target_a,
                positions: crossed,
            },
        ]));
        let targets: Vec<_> = store.targets(&"r", &source).collect();
        assert_eq!(targets, [&target_b, &target_a]);
        let sources: Vec<_> = store.sources(&"r", &target_a).collect();
        assert_eq!(sources, [&later_source, &source]);
        let first = view.links().next().unwrap();
        assert!(ptr::eq(first.source, sources[1]));
        assert!(ptr::eq(first.target, targets[1]));
        let empty = store
            .observed_extent(&"empty", &bounds, &zero)
            .unwrap()
            .unwrap();
        assert!(empty.complete());
        assert_eq!(empty.links().len(), 0);
        assert!(store
            .observed_extent(&"missing", &bounds, &zero)
            .unwrap()
            .is_none());
        bounds.cancel().cancel(CancelCause::Deadline);
        assert!(matches!(
            store.observed_extent(&"r", &bounds, &zero),
            Err(Stop::Cancelled {
                cause: CancelCause::Deadline
            })
        ));
        assert_eq!(zero.live(), 0);
    }

    #[test]
    #[trace("FR-138-AC-7")]
    fn borrowed_extent_keeps_retained_order_for_repeated_endpoint_pairs() {
        let bounds = bounds();
        let storage = storage(u64::MAX);
        let types = types();
        let mut relationship = declaration();
        relationship.source.unique = false;
        relationship.source.ordered = true;
        relationship.target.unique = false;
        relationship.target.ordered = true;
        let table =
            NavigationRelationshipTable::new(&types, [relationship], &bounds, &storage).unwrap();
        let stored = RelationshipExtentStore::new(
            &types,
            &table,
            [RelationshipExtent {
                relationship: "r",
                complete: true,
                instances: [(1, 29), (7, 11)]
                    .map(|(source, target)| RelationshipInstance {
                        source: reference(1),
                        target: reference(2),
                        positions: RelationshipPositions {
                            source: Some(source),
                            target: Some(target),
                        },
                    })
                    .into(),
            }],
            &bounds,
            &storage,
        )
        .unwrap();
        let retained = &stored.extents.get(&"r").unwrap().links;
        let observed = stored
            .observed_extent(&"r", &bounds, &storage)
            .unwrap()
            .unwrap();
        assert_eq!(observed.links().len(), 2);
        assert!(observed.links().zip(retained).all(|(link, retained)| {
            link.positions == retained.positions
                && ptr::eq(link.source, &retained.source)
                && ptr::eq(link.target, &retained.target)
        }));
    }

    #[trace("TC-919", "FR-119-AC-11")]
    #[test]
    fn table_storage_fits_exactly_and_one_byte_less_reports_the_byte_need() {
        let types = types();
        let bytes = core::mem::size_of::<(&str, (RelationshipEnd, RelationshipEnd))>() as u64;
        let exact = storage(bytes);
        let table =
            NavigationRelationshipTable::new(&types, [declaration()], &bounds(), &exact).unwrap();
        assert!(table.ends(&"r").is_some());
        assert_eq!(exact.live(), 0);

        let short = storage(bytes - 1);
        let Err(TableRefusal::Stopped(stop)) =
            NavigationRelationshipTable::new(&types, [declaration()], &bounds(), &short)
        else {
            panic!("one byte less must stop");
        };
        assert_eq!(stopped_bytes(&stop), (bytes - 1, bytes));
        assert_eq!(short.live(), 0);
    }

    #[trace("TC-919", "FR-119-AC-11")]
    #[test]
    fn extent_storage_stop_keeps_the_prior_store_and_reports_bytes() {
        let types = types();
        let table = table(&types);
        let prior =
            RelationshipExtentStore::new(&types, &table, [extent()], &bounds(), &storage(u64::MAX))
                .unwrap();
        let before = prior.clone();
        let link_bytes = core::mem::size_of::<StoredLink>() as u64;
        let short = storage(link_bytes - 1);
        let Err(ExtentRefusal::Stopped(stop)) =
            RelationshipExtentStore::new(&types, &table, [extent()], &bounds(), &short)
        else {
            panic!("a too small bound must stop");
        };
        assert_eq!(stopped_bytes(&stop), (link_bytes - 1, link_bytes));
        assert_eq!(prior, before);
        assert_eq!(short.live(), 0);
    }

    #[trace("TC-919", "FR-119-AC-11")]
    #[test]
    fn refusals_precede_storage_and_a_repeated_triple_is_still_a_refusal() {
        let types = types();
        let table = table(&types);
        let repeated = RelationshipExtent {
            relationship: "r",
            complete: true,
            instances: vec![
                relationship_instance(reference(1), reference(2)),
                relationship_instance(reference(1), reference(2)),
            ],
        };
        assert_eq!(
            RelationshipExtentStore::new(&types, &table, [repeated], &bounds(), &storage(0)),
            Err(ExtentRefusal::DuplicateTriple {
                relationship: "r",
                extent_index: 0,
                instance_index: 1
            })
        );
    }

    #[trace("TC-919", "FR-119-AC-10", "FR-119-AC-11")]
    #[test]
    fn cancellation_passes_through_unchanged_at_entry_for_each_cause() {
        let types = types();
        let table = table(&types);
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let cancel = Cancel::new();
            cancel.cancel(cause);
            let cancelled = Bounds::new(limits(), cancel);
            let storage = storage(u64::MAX);
            let stop = Stop::Cancelled { cause };
            assert_eq!(
                NavigationRelationshipTable::new(&types, [declaration()], &cancelled, &storage),
                Err(TableRefusal::Stopped(stop.clone()))
            );
            assert_eq!(
                RelationshipExtentStore::new(&types, &table, [extent()], &cancelled, &storage),
                Err(ExtentRefusal::Stopped(stop.clone()))
            );
            assert_eq!(
                PopulationEntry::try_new("Q", [ty(1)], true, &cancelled, &storage),
                Err(PopulationEntryFailure::Stopped(stop))
            );
        }
    }

    #[trace("TC-919", "FR-119-AC-10")]
    #[test]
    fn read_indexes_are_fallible_and_sources_borrow_stored_links() {
        let types = types();
        let mut nonunique = declaration();
        nonunique.source.unique = false;
        nonunique.target.unique = false;
        let table =
            NavigationRelationshipTable::new(&types, [nonunique], &bounds(), &storage(u64::MAX))
                .unwrap();
        let store =
            RelationshipExtentStore::new(&types, &table, [extent()], &bounds(), &storage(u64::MAX))
                .unwrap();
        let source = store.sources(&"r", &reference(2)).next().unwrap();
        let stored = &store.extents.get(&"r").unwrap().links[0].source;
        assert!(core::ptr::eq(source, stored));
    }

    struct OneRow(Option<PopulationEntry<&'static str>>);
    impl PopulationEnumerator<&'static str> for OneRow {
        type Error = ();
        fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Self::Error> {
            Ok(self.0.take())
        }
    }

    struct CancelsAfterRow {
        row: Option<PopulationEntry<&'static str>>,
        cancel: Cancel,
    }
    impl PopulationEnumerator<&'static str> for CancelsAfterRow {
        type Error = ();
        fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Self::Error> {
            let row = self.row.take();
            if row.is_some() {
                self.cancel.cancel(CancelCause::Deadline);
            }
            Ok(row)
        }
    }

    fn make_row() -> PopulationEntry<&'static str> {
        PopulationEntry::try_new("Q", [ty(1)], true, &bounds(), &storage(u64::MAX)).unwrap()
    }

    #[trace("TC-919", "FR-119-AC-15")]
    #[test]
    fn entry_storage_denial_names_bytes_not_elements() {
        let bytes = core::mem::size_of::<EffectiveId>() as u64;
        let exact = storage(bytes);
        assert!(PopulationEntry::try_new("Q", [ty(1)], true, &bounds(), &exact).is_ok());
        let short = storage(bytes - 1);
        let Err(PopulationEntryFailure::Stopped(stop)) =
            PopulationEntry::try_new("Q", [ty(1)], true, &bounds(), &short)
        else {
            panic!("one byte less must stop");
        };
        assert_eq!(stopped_bytes(&stop), (bytes - 1, bytes));
    }

    #[trace("TC-919", "FR-119-AC-15")]
    #[test]
    fn manifest_stops_with_bytes_and_cancels_from_inside_the_enumerator() {
        let types = types();
        let row_bytes = core::mem::size_of::<PopulationEntry<&str>>() as u64;
        let short = storage(row_bytes - 1);
        let mut source = OneRow(Some(make_row()));
        let Err(ManifestFailure::Stopped(stop)) =
            ClosedPopulationManifest::from_enumerator(&types, &mut source, 1, &bounds(), &short)
        else {
            panic!("a too small bound must stop");
        };
        assert_eq!(stopped_bytes(&stop), (row_bytes - 1, row_bytes));

        let mut retry = OneRow(Some(make_row()));
        let admitted = ClosedPopulationManifest::from_enumerator(
            &types,
            &mut retry,
            1,
            &bounds(),
            &storage(u64::MAX),
        )
        .unwrap();
        assert_eq!(admitted.state(), ManifestState::Closed);

        let cancel = Cancel::new();
        let mut tripping = CancelsAfterRow {
            row: Some(make_row()),
            cancel: cancel.clone(),
        };
        assert_eq!(
            ClosedPopulationManifest::from_enumerator(
                &types,
                &mut tripping,
                1,
                &Bounds::new(limits(), cancel),
                &storage(u64::MAX),
            )
            .err(),
            Some(ManifestFailure::Stopped(Stop::Cancelled {
                cause: CancelCause::Deadline
            }))
        );
    }
}
