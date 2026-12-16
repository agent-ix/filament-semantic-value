// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admission and ordered reads for model supplied navigation extents and population evidence.

use alloc::{boxed::Box, vec::Vec};
use core::ptr;
use ix_trace_rs::implements;

use filament_exact::{EffectiveId, ObjectReference};

use crate::declaration::{
    reserve_elements, GlobalReservations, OrderedIndex, ReservationPolicy, StorageFailure,
    StorageRequest, StorageUnit, TypeEnvironment,
};

mod funding;
use crate::native_funding::{FundingFailure, NativeFunding};
use funding::{Controlled, Legacy, Policy};

/// Original native materialization outcome, with caller/storage funding failure
/// outside the unchanged semantic refusal channel.
pub type Materialization<T, S, E> = Result<Result<T, S>, filament_exact::ValueFundingError<E>>;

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
    /// A representable reservation was denied.
    #[error("navigation table allocation denied: {0:?}")]
    Allocation(StorageRequest),
    /// Reservation size or representation overflowed.
    #[error("navigation table capacity exceeded: {0:?}")]
    Capacity(StorageRequest),
}

/// An admitted table of navigation relationships keyed by the caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavigationRelationshipTable<K: Ord + Clone> {
    entries: OrderedIndex<K, (RelationshipEnd, RelationshipEnd)>,
}

impl<K: Ord + Clone> NavigationRelationshipTable<K> {
    /// Admit an entire table; repeated keys precede unknown source and target types.
    pub fn new(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
    ) -> Result<Self, TableRefusal<K>> {
        Self::with_reservation(types, declarations, &GlobalReservations)
    }

    #[implements("FR-138-AC-5")]
    fn with_reservation<R: ReservationPolicy>(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        reservation: &R,
    ) -> Result<Self, TableRefusal<K>> {
        Self::admit(types, declarations, &Legacy(reservation))
    }

    /// Admit this table through the original mechanical policy and key owner.
    /// `compare` must preserve the native key order and fund its actual key work.
    /// # Errors
    /// Original caller/native funding failure, or the unchanged table refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn new_with_funding<E>(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Result<Self, TableRefusal<K>>, filament_exact::ValueFundingError<E>> {
        let policy = Controlled::new(before, compare);
        policy.finish(Self::admit(types, declarations, &policy))
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn admit<R: Policy<K>>(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        reservation: &R,
    ) -> Result<Self, TableRefusal<K>> {
        let mut entries = OrderedIndex::default();
        let mut declarations = reservation.begin(declarations).map_err(table_storage)?;
        while let Some(declaration) = reservation.next(&mut declarations).map_err(table_storage)? {
            let NavigationRelationship {
                key,
                source,
                target,
            } = declaration;
            if reservation
                .get(&entries, &key)
                .map_err(table_storage)?
                .is_some()
            {
                return Err(TableRefusal::DuplicateRelationshipKey(key));
            }
            let mut ends = reservation
                .begin([(EndSide::Source, &source), (EndSide::Target, &target)])
                .map_err(table_storage)?;
            while let Some((side, end)) = reservation.next(&mut ends).map_err(table_storage)? {
                if !reservation
                    .known(types, &end.object_type)
                    .map_err(table_storage)?
                {
                    return Err(TableRefusal::UnknownEndType {
                        relationship: key,
                        side,
                        object_type: reservation
                            .copy_effective(&end.object_type)
                            .map_err(table_storage)?,
                    });
                }
            }
            drop(ends);
            reservation
                .insert(&mut entries, key, (source, target))
                .map_err(table_storage)?;
        }
        Ok(Self { entries })
    }

    /// The source and target declarations for `key`.
    pub fn ends(&self, key: &K) -> Option<(RelationshipEnd, RelationshipEnd)> {
        self.entries.get(key).cloned()
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn ends_with<R: Policy<K>>(
        &self,
        key: &K,
        policy: &R,
    ) -> Result<Option<(RelationshipEnd, RelationshipEnd)>, StorageFailure> {
        let Some((source, target)) = policy.get(&self.entries, key)? else {
            return Ok(None);
        };
        let copy = |end: &RelationshipEnd| -> Result<RelationshipEnd, StorageFailure> {
            Ok(RelationshipEnd {
                object_type: policy.copy_effective(&end.object_type)?,
                unique: end.unique,
                ordered: end.ordered,
                multi_valued: end.multi_valued,
            })
        };
        Ok(Some((copy(source)?, copy(target)?)))
    }
}

fn table_storage<K>(failure: StorageFailure) -> TableRefusal<K> {
    match failure {
        StorageFailure::Allocation(request) => TableRefusal::Allocation(request),
        StorageFailure::Capacity(request) => TableRefusal::Capacity(request),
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
    /// A representable reservation was denied.
    #[error("extent allocation denied: {0:?}")]
    Allocation(StorageRequest),
    /// Reservation size or representation overflowed.
    #[error("extent capacity exceeded: {0:?}")]
    Capacity(StorageRequest),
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
    pub fn new(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
    ) -> Result<Self, ExtentRefusal<K>> {
        Self::with_reservation(types, table, extents, &GlobalReservations)
    }

    #[implements("FR-138-AC-5")]
    fn with_reservation<R: ReservationPolicy>(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        reservation: &R,
    ) -> Result<Self, ExtentRefusal<K>> {
        Self::admit(types, table, extents, &Legacy(reservation))
    }

    /// Materialize the original extent store through caller-controlled native actions.
    /// `compare` retains the original relationship-key order and actual key funding.
    /// # Errors
    /// Original funding denial remains distinct from the ordered extent refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn new_with_funding<E>(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Result<Self, ExtentRefusal<K>>, filament_exact::ValueFundingError<E>> {
        let policy = Controlled::new(before, compare);
        policy.finish(Self::admit(types, table, extents, &policy))
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn admit<R: Policy<K>>(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        reservation: &R,
    ) -> Result<Self, ExtentRefusal<K>> {
        let mut admitted = OrderedIndex::default();
        let mut extents = reservation
            .begin(extents)
            .map_err(extent_storage)?
            .enumerate();
        while let Some((extent_index, extent)) =
            reservation.next(&mut extents).map_err(extent_storage)?
        {
            let RelationshipExtent {
                relationship,
                complete,
                instances,
            } = extent;
            let Some((source_end, target_end)) = table
                .ends_with(&relationship, reservation)
                .map_err(extent_storage)?
            else {
                return Err(ExtentRefusal::NotNavigationRelationship {
                    relationship,
                    extent_index,
                });
            };
            if reservation
                .get(&admitted, &relationship)
                .map_err(extent_storage)?
                .is_some()
            {
                return Err(ExtentRefusal::DuplicateExtent {
                    relationship,
                    extent_index,
                });
            }
            let mut original = reservation
                .begin(instances.iter())
                .map_err(extent_storage)?
                .enumerate();
            while let Some((instance_index, instance)) =
                reservation.next(&mut original).map_err(extent_storage)?
            {
                let mut ends = reservation
                    .begin([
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
                    ])
                    .map_err(extent_storage)?;
                while let Some((side, actual, declared)) =
                    reservation.next(&mut ends).map_err(extent_storage)?
                {
                    if !reservation.known(types, actual).map_err(extent_storage)?
                        || !reservation
                            .conforms(types, actual, declared)
                            .map_err(extent_storage)?
                    {
                        return Err(ExtentRefusal::EndTypeMismatch {
                            relationship,
                            extent_index,
                            instance_index,
                            side,
                            actual_type: reservation
                                .copy_effective(actual)
                                .map_err(extent_storage)?,
                            declared_type: reservation
                                .copy_effective(declared)
                                .map_err(extent_storage)?,
                        });
                    }
                }
                if source_end.unique || target_end.unique {
                    let mut earlier = reservation
                        .begin(instances[..instance_index].iter())
                        .map_err(extent_storage)?;
                    while let Some(prior) =
                        reservation.next(&mut earlier).map_err(extent_storage)?
                    {
                        if reservation
                            .references(&prior.source, &instance.source)
                            .map_err(extent_storage)?
                            .is_eq()
                            && reservation
                                .references(&prior.target, &instance.target)
                                .map_err(extent_storage)?
                                .is_eq()
                        {
                            return Err(ExtentRefusal::DuplicateTriple {
                                relationship,
                                extent_index,
                                instance_index,
                            });
                        }
                    }
                }
                let mut ends = reservation
                    .begin([
                        (EndSide::Source, &source_end, instance.positions.source),
                        (EndSide::Target, &target_end, instance.positions.target),
                    ])
                    .map_err(extent_storage)?;
                while let Some((side, end, position)) =
                    reservation.next(&mut ends).map_err(extent_storage)?
                {
                    if end.ordered && end.multi_valued {
                        let Some(position) = position else {
                            return Err(ExtentRefusal::MissingPosition {
                                relationship,
                                extent_index,
                                instance_index,
                                side,
                            });
                        };
                        let mut earlier = reservation
                            .begin(instances[..instance_index].iter())
                            .map_err(extent_storage)?
                            .enumerate();
                        while let Some((earlier_instance_index, prior)) =
                            reservation.next(&mut earlier).map_err(extent_storage)?
                        {
                            let repeated = match side {
                                EndSide::Source => {
                                    reservation
                                        .references(&prior.target, &instance.target)
                                        .map_err(extent_storage)?
                                        .is_eq()
                                        && prior.positions.source == Some(position)
                                }
                                EndSide::Target => {
                                    reservation
                                        .references(&prior.source, &instance.source)
                                        .map_err(extent_storage)?
                                        .is_eq()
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
            let mut links = Vec::new();
            reserve_elements(&mut links, instances.len(), reservation).map_err(extent_storage)?;
            let mut original = reservation.begin(instances).map_err(extent_storage)?;
            while let Some(instance) = reservation.next(&mut original).map_err(extent_storage)? {
                reservation
                    .push(
                        &mut links,
                        StoredLink {
                            source: instance.source,
                            target: instance.target,
                            positions: instance.positions,
                        },
                        filament_exact::ValueRetention::Temporary,
                    )
                    .map_err(extent_storage)?;
            }
            funding::sort(
                &mut links,
                &mut |units| reservation.work(units),
                &mut |left, right| {
                    let order = reservation.references(&left.source, &right.source)?;
                    if order.is_eq() {
                        reservation.references(&left.target, &right.target)
                    } else {
                        Ok(order)
                    }
                },
            )
            .map_err(extent_storage)?;
            let mut targets = Vec::new();
            reserve_elements(&mut targets, links.len(), reservation).map_err(extent_storage)?;
            let mut source = reservation.begin(0..links.len()).map_err(extent_storage)?;
            while let Some(index) = reservation.next(&mut source).map_err(extent_storage)? {
                reservation
                    .push(&mut targets, index, filament_exact::ValueRetention::Temporary)
                    .map_err(extent_storage)?;
            }
            funding::sort(
                &mut targets,
                &mut |units| reservation.work(units),
                &mut |&a, &b| {
                    let left = &links[a];
                    let right = &links[b];
                    let order = reservation.references(&left.source, &right.source)?;
                    if !order.is_eq() {
                        return Ok(order);
                    }
                    let order = if target_end.ordered && target_end.multi_valued {
                        reservation.work(1)?;
                        left.positions.target.cmp(&right.positions.target)
                    } else {
                        reservation.references(&left.target, &right.target)?
                    };
                    if !order.is_eq() {
                        return Ok(order);
                    }
                    reservation.work(1)?;
                    Ok(a.cmp(&b))
                },
            )
            .map_err(extent_storage)?;
            let mut sources = Vec::new();
            reserve_elements(&mut sources, links.len(), reservation).map_err(extent_storage)?;
            let mut source = reservation.begin(0..links.len()).map_err(extent_storage)?;
            while let Some(index) = reservation.next(&mut source).map_err(extent_storage)? {
                reservation
                    .push(&mut sources, index, filament_exact::ValueRetention::Temporary)
                    .map_err(extent_storage)?;
            }
            funding::sort(
                &mut sources,
                &mut |units| reservation.work(units),
                &mut |&a, &b| {
                    let left = &links[a];
                    let right = &links[b];
                    let order = reservation.references(&left.target, &right.target)?;
                    if !order.is_eq() {
                        return Ok(order);
                    }
                    let order = if source_end.ordered && source_end.multi_valued {
                        reservation.work(1)?;
                        left.positions.source.cmp(&right.positions.source)
                    } else {
                        reservation.references(&left.source, &right.source)?
                    };
                    if !order.is_eq() {
                        return Ok(order);
                    }
                    reservation.work(1)?;
                    Ok(a.cmp(&b))
                },
            )
            .map_err(extent_storage)?;
            reservation
                .insert(
                    &mut admitted,
                    relationship,
                    StoredExtent {
                        complete,
                        links,
                        targets,
                        sources,
                    },
                )
                .map_err(extent_storage)?;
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

fn extent_storage<K>(failure: StorageFailure) -> ExtentRefusal<K> {
    match failure {
        StorageFailure::Allocation(request) => ExtentRefusal::Allocation(request),
        StorageFailure::Capacity(request) => ExtentRefusal::Capacity(request),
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
    /// A representable reservation was denied.
    #[error("population entry allocation denied: {0:?}")]
    Allocation(StorageRequest),
    /// Reservation size or representation overflowed.
    #[error("population entry capacity exceeded: {0:?}")]
    Capacity(StorageRequest),
}

impl<P: Ord> PopulationEntry<P> {
    /// Fallibly retain a nonempty, duplicate free sequence in caller order.
    pub fn try_new(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
    ) -> Result<Self, PopulationEntryFailure> {
        Self::with_reservation(population, covered_types, complete, &GlobalReservations)
    }

    #[implements("FR-138-AC-5")]
    fn with_reservation<R: ReservationPolicy>(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
        reservation: &R,
    ) -> Result<Self, PopulationEntryFailure> {
        Self::admit(population, covered_types, complete, &Legacy(reservation))
    }

    /// Retain the original population row through actual native admission.
    /// The supplied population identity moves without a copy or adoption fee.
    /// # Errors
    /// Original funding failure or the unchanged population-entry refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn try_new_with_funding<E>(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Self, PopulationEntryFailure>, filament_exact::ValueFundingError<E>> {
        let mut compare = |_: &(), _: &()| Ok(core::cmp::Ordering::Equal);
        let policy = Controlled::new(before, &mut compare);
        policy.finish(Self::admit(population, covered_types, complete, &policy))
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn admit<R: Policy<()>>(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
        reservation: &R,
    ) -> Result<Self, PopulationEntryFailure> {
        let mut covered = Vec::new();
        let mut source = reservation.begin(covered_types).map_err(entry_storage)?;
        while let Some(object_type) = reservation.next(&mut source).map_err(entry_storage)? {
            let mut earlier = reservation.begin(covered.iter()).map_err(entry_storage)?;
            while let Some(prior) = reservation.next(&mut earlier).map_err(entry_storage)? {
                if reservation
                    .effective(prior, &object_type)
                    .map_err(entry_storage)?
                    .is_eq()
                {
                    return Err(PopulationEntryFailure::DuplicateCoveredType(object_type));
                }
            }
            reservation
                .push(&mut covered, object_type, filament_exact::ValueRetention::Kept)
                .map_err(entry_storage)?;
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

    /// Copy an admitted row using its original population-key owner.
    /// The supplied callback funds and preserves that actual key's copy.
    /// # Errors
    /// Original caller, capacity or native allocation failure.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn try_clone_with_funding<E>(
        &self,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        copy_population: &mut impl FnMut(&P) -> Result<P, E>,
    ) -> Result<Self, filament_exact::ValueFundingError<E>> {
        self.copy_native(&NativeFunding::new(before), copy_population)
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn copy_native<E>(
        &self,
        funding: &NativeFunding<'_, E>,
        copy_population: &mut impl FnMut(&P) -> Result<P, E>,
    ) -> Result<Self, FundingFailure<E>> {
        funding.work(1)?;
        let population = copy_population(&self.population).map_err(FundingFailure::Caller)?;
        let mut covered_types = funding.vector(self.covered_types.len())?;
        funding.work(1)?;
        let mut source = self.covered_types.iter();
        loop {
            funding.work(1)?;
            let Some(value) = source.next() else { break };
            let value = funding.effective(value)?;
            funding.push(&mut covered_types, value)?;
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

fn entry_storage(failure: StorageFailure) -> PopulationEntryFailure {
    match failure {
        StorageFailure::Allocation(request) => PopulationEntryFailure::Allocation(request),
        StorageFailure::Capacity(request) => PopulationEntryFailure::Capacity(request),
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
    /// A representable reservation was denied.
    #[error("manifest allocation denied: {0:?}")]
    Allocation(StorageRequest),
    /// Reservation size or representation overflowed.
    #[error("manifest capacity exceeded: {0:?}")]
    Capacity(StorageRequest),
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
    Owned(Box<TypeEnvironment>),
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
            Self::Owned(types) => types.as_ref(),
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
    /// A representable reservation was denied.
    #[error("state completeness allocation denied: {0:?}")]
    Allocation(StorageRequest),
    /// Reservation size or representation overflowed.
    #[error("state completeness capacity exceeded: {0:?}")]
    Capacity(StorageRequest),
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

impl<'t, P: Ord + Clone> ClosedPopulationManifest<'t, P> {
    /// Enumerate at most `row_limit` retained rows and one probe row.
    pub fn from_enumerator<E: PopulationEnumerator<P>>(
        types: &'t TypeEnvironment,
        enumerator: &mut E,
        row_limit: usize,
    ) -> Result<ManifestOutcome<'t, P, E::Error>, ManifestFailure<P>> {
        Self::with_reservation(types, enumerator, row_limit, &GlobalReservations)
    }

    #[implements("FR-138-AC-5")]
    fn with_reservation<E: PopulationEnumerator<P>, R: ReservationPolicy>(
        types: &'t TypeEnvironment,
        enumerator: &mut E,
        row_limit: usize,
        reservation: &R,
    ) -> Result<ManifestOutcome<'t, P, E::Error>, ManifestFailure<P>> {
        Self::admit(
            CatalogTypes::Borrowed(types),
            enumerator,
            row_limit,
            &Legacy(reservation),
        )
    }

    /// Pull original population rows under the caller's native policy.
    /// The enumerator owns formation of each returned row; a caller refusal
    /// is distinct from its original partial enumeration outcome.
    /// # Errors
    /// Original funding failure or the unchanged manifest refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_enumerator_with_funding<N: PopulationEnumerator<P>, E>(
        types: &'t TypeEnvironment,
        enumerator: &mut N,
        row_limit: usize,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&P, &P) -> Result<core::cmp::Ordering, E>,
    ) -> Materialization<ManifestOutcome<'t, P, N::Error>, ManifestFailure<P>, E> {
        let policy = Controlled::new(before, compare);
        policy.finish(Self::admit(
            CatalogTypes::Borrowed(types),
            enumerator,
            row_limit,
            &policy,
        ))
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn admit<N: PopulationEnumerator<P>, R: Policy<P>>(
        types: CatalogTypes<'t>,
        enumerator: &mut N,
        row_limit: usize,
        reservation: &R,
    ) -> Result<ManifestOutcome<'t, P, N::Error>, ManifestFailure<P>> {
        let mut rows: Vec<PopulationEntry<P>> = Vec::new();
        let mut source_rows = 0usize;
        loop {
            reservation.work(1).map_err(manifest_storage)?;
            match enumerator.next_row() {
                Ok(None) => {
                    let coverage = build_coverage(types.get(), &rows, reservation)?;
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
                    source_rows = source_rows.checked_add(1).ok_or_else(|| {
                        ManifestFailure::Capacity(StorageRequest::new(
                            1,
                            StorageUnit::AdditionalElements,
                        ))
                    })?;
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
                    let position = crate::declaration::ordered_position(rows.len(), |index| {
                        reservation.keys(&rows[index].population, &row.population)
                    })
                    .map_err(manifest_storage)?;
                    let position = match position {
                        Ok(_) => return Err(ManifestFailure::DuplicatePopulation(row.population)),
                        Err(position) => position,
                    };
                    let mut covered = reservation
                        .begin(row.covered_types.iter())
                        .map_err(manifest_storage)?;
                    while let Some(covered_type) =
                        reservation.next(&mut covered).map_err(manifest_storage)?
                    {
                        if !reservation
                            .known(types.get(), covered_type)
                            .map_err(manifest_storage)?
                        {
                            let covered_type = reservation
                                .copy_effective(covered_type)
                                .map_err(manifest_storage)?;
                            return Err(ManifestFailure::UnknownCoveredType {
                                population: row.population,
                                covered_type,
                            });
                        }
                    }
                    reservation
                        .initialize_payload(
                            filament_exact::ValueRetention::Kept,
                            core::mem::size_of::<PopulationEntry<P>>(),
                        )
                        .map_err(manifest_storage)?;
                    reserve_elements(&mut rows, 1, reservation).map_err(manifest_storage)?;
                    reservation
                        .work(rows.len() - position)
                        .map_err(manifest_storage)?;
                    rows.insert(position, row);
                }
            }
        }
    }
}

impl<P: Ord + Clone> ClosedPopulationManifest<'static, P> {
    /// Retain the caller's genuine already-owned type root without cloning its
    /// descriptor graph. Moving the Arc does not acquire another reference.
    /// # Errors
    /// Original funding failure or the unchanged manifest refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_shared_enumerator_with_funding<N: PopulationEnumerator<P>, E>(
        types: alloc::sync::Arc<TypeEnvironment>,
        enumerator: &mut N,
        row_limit: usize,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&P, &P) -> Result<core::cmp::Ordering, E>,
    ) -> Materialization<ManifestOutcome<'static, P, N::Error>, ManifestFailure<P>, E> {
        Self::from_retained_enumerator_with_funding(types, enumerator, row_limit, before, compare)
    }

    /// Retain an actual broader checked/package root and its original type
    /// environment projection. The already owned Arc moves without a new pin.
    /// Consumer preparation must supply that genuine original native owner.
    /// # Errors
    /// Original funding failure or the unchanged manifest refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn from_retained_enumerator_with_funding<N: PopulationEnumerator<P>, E>(
        owner: alloc::sync::Arc<dyn TypeEnvironmentOwner>,
        enumerator: &mut N,
        row_limit: usize,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&P, &P) -> Result<core::cmp::Ordering, E>,
    ) -> Materialization<ManifestOutcome<'static, P, N::Error>, ManifestFailure<P>, E> {
        let policy = Controlled::new(before, compare);
        policy.finish(Self::admit(
            CatalogTypes::Shared(owner),
            enumerator,
            row_limit,
            &policy,
        ))
    }
}

fn manifest_storage<P>(failure: StorageFailure) -> ManifestFailure<P> {
    match failure {
        StorageFailure::Allocation(request) => ManifestFailure::Allocation(request),
        StorageFailure::Capacity(request) => ManifestFailure::Capacity(request),
    }
}

#[implements("FR-138-AC-5", "FR-138-AC-6")]
fn build_coverage<P: Ord, R: Policy<P>>(
    types: &TypeEnvironment,
    rows: &[PopulationEntry<P>],
    reservation: &R,
) -> Result<Vec<(EffectiveId, bool)>, ManifestFailure<P>> {
    let mut coverage = Vec::new();
    let mut declared = reservation
        .begin(types.object_types())
        .map_err(manifest_storage)?;
    while let Some(declared) = reservation.next(&mut declared).map_err(manifest_storage)? {
        let actual = declared.key_ref();
        let mut any = false;
        let mut all_complete = true;
        let mut source = reservation.begin(rows.iter()).map_err(manifest_storage)?;
        while let Some(row) = reservation.next(&mut source).map_err(manifest_storage)? {
            let mut members = reservation
                .begin(row.covered_types.iter())
                .map_err(manifest_storage)?;
            while let Some(member) = reservation.next(&mut members).map_err(manifest_storage)? {
                if reservation
                    .conforms(types, actual, member)
                    .map_err(manifest_storage)?
                {
                    any = true;
                    all_complete &= row.complete;
                    break;
                }
            }
        }
        if any {
            let actual = reservation
                .copy_effective(actual)
                .map_err(manifest_storage)?;
            reservation
                .push(
                    &mut coverage,
                    (actual, all_complete),
                    filament_exact::ValueRetention::Kept,
                )
                .map_err(manifest_storage)?;
        }
    }
    funding::sort(
        &mut coverage,
        &mut |units| reservation.work(units),
        &mut |(a, _), (b, _)| reservation.effective(a, b),
    )
    .map_err(manifest_storage)?;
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
    fn from_rows(
        types: &'t TypeEnvironment,
        rows: Vec<PopulationEntry<P>>,
    ) -> Result<Self, ManifestFailure<P>> {
        Self::from_rows_with_types(
            CatalogTypes::Borrowed(types),
            rows,
            &Legacy(&GlobalReservations),
        )
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn from_rows_with_types<R: Policy<P>>(
        types: CatalogTypes<'t>,
        rows: Vec<PopulationEntry<P>>,
        reservation: &R,
    ) -> Result<Self, ManifestFailure<P>> {
        let environment = types.get();
        let mut declarations = Vec::new();
        let mut source = reservation.begin(rows).map_err(manifest_storage)?;
        while let Some(row) = reservation.next(&mut source).map_err(manifest_storage)? {
            reservation
                .push(
                    &mut declarations,
                    PopulationDeclaration {
                        population: row.population,
                        covered_types: row.covered_types,
                    },
                    filament_exact::ValueRetention::Kept,
                )
                .map_err(manifest_storage)?;
        }
        let rows = declarations;
        let mut coverage: Vec<(EffectiveId, Vec<usize>)> = Vec::new();
        let mut source = reservation
            .begin(environment.object_types())
            .map_err(manifest_storage)?;
        while let Some(declared) = reservation.next(&mut source).map_err(manifest_storage)? {
            let actual = declared.key_ref();
            let mut row_indices = Vec::new();
            let mut source = reservation
                .begin(rows.iter())
                .map_err(manifest_storage)?
                .enumerate();
            while let Some((index, row)) =
                reservation.next(&mut source).map_err(manifest_storage)?
            {
                let mut members = reservation
                    .begin(row.covered_types.iter())
                    .map_err(manifest_storage)?;
                while let Some(member) = reservation.next(&mut members).map_err(manifest_storage)? {
                    if reservation
                        .conforms(environment, actual, member)
                        .map_err(manifest_storage)?
                    {
                        reservation
                            .push(&mut row_indices, index, filament_exact::ValueRetention::Kept)
                            .map_err(manifest_storage)?;
                        break;
                    }
                }
            }
            if !row_indices.is_empty() {
                let actual = reservation
                    .copy_effective(actual)
                    .map_err(manifest_storage)?;
                reservation
                    .push(
                        &mut coverage,
                        (actual, row_indices),
                        filament_exact::ValueRetention::Kept,
                    )
                    .map_err(manifest_storage)?;
            }
        }
        drop(source);
        funding::sort(
            &mut coverage,
            &mut |units| reservation.work(units),
            &mut |(a, _), (b, _)| reservation.effective(a, b),
        )
        .map_err(manifest_storage)?;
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
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5")]
    pub fn state_view(
        &self,
        complete_populations: impl IntoIterator<Item = P>,
    ) -> Result<PopulationStateView<'_, 't, P>, PopulationStateRefusal<P>> {
        self.state_view_native(complete_populations, &Legacy(&GlobalReservations))
    }

    /// Build a state-specific completeness view under original caller funding.
    /// The immutable catalog and its actual validation root remain borrowed.
    /// # Errors
    /// Original funding failure or the unchanged completeness refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn state_view_with_funding<E>(
        &self,
        complete_populations: impl IntoIterator<Item = P>,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
        compare: &mut impl FnMut(&P, &P) -> Result<core::cmp::Ordering, E>,
    ) -> Result<
        Result<PopulationStateView<'_, 't, P>, PopulationStateRefusal<P>>,
        filament_exact::ValueFundingError<E>,
    > {
        let policy = Controlled::new(before, compare);
        policy.finish(self.state_view_native(complete_populations, &policy))
    }

    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    fn state_view_native<R: Policy<P>>(
        &self,
        complete_populations: impl IntoIterator<Item = P>,
        policy: &R,
    ) -> Result<PopulationStateView<'_, 't, P>, PopulationStateRefusal<P>> {
        let storage = |failure| match failure {
            StorageFailure::Allocation(request) => PopulationStateRefusal::Allocation(request),
            StorageFailure::Capacity(request) => PopulationStateRefusal::Capacity(request),
        };
        let mut complete = Vec::new();
        let mut source = policy.begin(complete_populations).map_err(storage)?;
        while let Some(population) = policy.next(&mut source).map_err(storage)? {
            let mut earlier = policy.begin(complete.iter()).map_err(storage)?;
            while let Some(prior) = policy.next(&mut earlier).map_err(storage)? {
                if policy.keys(prior, &population).map_err(storage)?.is_eq() {
                    return Err(PopulationStateRefusal::DuplicateCompletePopulation(
                        population,
                    ));
                }
            }
            if crate::declaration::ordered_position(self.rows.len(), |index| {
                policy.keys(&self.rows[index].population, &population)
            })
            .map_err(storage)?
            .is_err()
            {
                return Err(PopulationStateRefusal::UnknownCompletePopulation(
                    population,
                ));
            }
            policy
                .push(&mut complete, population, filament_exact::ValueRetention::Kept)
                .map_err(storage)?;
        }
        funding::sort(
            &mut complete,
            &mut |units| policy.work(units),
            &mut |a, b| policy.keys(a, b),
        )
        .map_err(storage)?;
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

impl<P: Ord + Clone> PopulationCatalog<'static, P> {
    #[implements("FR-119-AC-26")]
    #[implements("FR-138-AC-5")]
    fn from_rows_owned(
        types: TypeEnvironment,
        rows: Vec<PopulationEntry<P>>,
    ) -> Result<Self, ManifestFailure<P>> {
        Self::from_rows_with_types(
            CatalogTypes::Owned(Box::new(types)),
            rows,
            &Legacy(&GlobalReservations),
        )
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
    /// No cloned row or partially copied output is published after refusal.
    /// # Errors
    /// Original caller, capacity or native allocation failure.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn copy_rows_with_funding<F>(
        &self,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), F>,
        copy_population: &mut impl FnMut(&P) -> Result<P, F>,
    ) -> Result<Vec<PopulationEntry<P>>, filament_exact::ValueFundingError<F>> {
        let funding = NativeFunding::new(before);
        let result = (|| {
            let mut result = funding.vector(match &self.state {
                OutcomeState::Closed(closed) => closed.rows.len(),
                OutcomeState::Partial(partial) => partial.rows.len(),
            })?;
            funding.work(1)?;
            let mut source = self.rows();
            loop {
                funding.work(1)?;
                let Some(row) = source.next() else { break };
                let row = row.copy_native(&funding, copy_population)?;
                funding.push(&mut result, row)?;
            }
            Ok(result)
        })();
        result.map_err(FundingFailure::into_value)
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
    #[implements("FR-119-AC-25")]
    #[implements("FR-138-AC-5")]
    pub fn into_catalog(self) -> Result<Option<PopulationCatalog<'t, P>>, ManifestFailure<P>> {
        match self.state {
            OutcomeState::Closed(closed) => match closed.types {
                CatalogTypes::Borrowed(types) => PopulationCatalog::from_rows(types, closed.rows),
                types => PopulationCatalog::from_rows_with_types(
                    types,
                    closed.rows,
                    &Legacy(&GlobalReservations),
                ),
            }
            .map(Some),
            OutcomeState::Partial(_) => Ok(None),
        }
    }

    /// Convert the admitted rows through the original native catalog owner.
    /// A shared input root remains the exact same owner, making this catalog
    /// static when the original manifest retained a static root.
    /// # Errors
    /// Original funding failure or the unchanged manifest refusal.
    #[implements("FR-138-AC-5", "FR-138-AC-6")]
    pub fn into_catalog_with_funding<F>(
        self,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), F>,
        compare: &mut impl FnMut(&P, &P) -> Result<core::cmp::Ordering, F>,
    ) -> Materialization<Option<PopulationCatalog<'t, P>>, ManifestFailure<P>, F> {
        let policy = Controlled::new(before, compare);
        let result = match self.state {
            OutcomeState::Closed(closed) => {
                PopulationCatalog::from_rows_with_types(closed.types, closed.rows, &policy)
                    .map(Some)
            }
            OutcomeState::Partial(_) => Ok(None),
        };
        policy.finish(result)
    }

    /// Consume a normally exhausted outcome into a catalog that owns its validation environment.
    #[implements("FR-119-AC-26")]
    #[implements("FR-138-AC-5")]
    pub fn into_owned_catalog(
        self,
    ) -> Result<Option<PopulationCatalog<'static, P>>, ManifestFailure<P>> {
        match self.state {
            OutcomeState::Closed(closed) => {
                PopulationCatalog::from_rows_owned(closed.types.get().clone(), closed.rows)
                    .map(Some)
            }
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
    use crate::declaration::ObjectTypeDeclaration;
    use alloc::vec;
    use core::cell::Cell;
    use filament_exact::ObjectId;
    use ix_trace_rs::trace;

    struct CapacityPolicy;

    impl ReservationPolicy for CapacityPolicy {
        fn permit(&self, _request: StorageRequest) -> bool {
            true
        }
        fn check_request(&self, request: StorageRequest) -> Result<(), StorageFailure> {
            Err(StorageFailure::Capacity(request))
        }
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "fixture supplies identities; production mints none"
    )]
    fn ty(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    fn types() -> TypeEnvironment {
        TypeEnvironment::new(
            [],
            [
                ObjectTypeDeclaration::new(ty(1), "A", vec![]),
                ObjectTypeDeclaration::new(ty(2), "B", vec![]),
            ],
        )
        .expect("fixture model")
    }

    fn reference(object_type: u8) -> ObjectReference {
        ObjectReference::new(
            crate::test_identity::universe(9),
            ty(object_type),
            ObjectId::new("x").expect("fixture id"),
        )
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

    #[trace("TC-919", "FR-119-AC-11")]
    #[test]
    fn table_and_extent_reservations_refuse_exact_request_then_retry() {
        let types = types();
        let observed = Cell::new(None);
        let deny = |request| {
            observed.set(Some(request));
            false
        };
        let request = StorageRequest::new(1, StorageUnit::AdditionalElements);
        assert_eq!(
            NavigationRelationshipTable::with_reservation(&types, [declaration()], &deny),
            Err(TableRefusal::Allocation(request))
        );
        assert_eq!(observed.get(), Some(request));
        let table = NavigationRelationshipTable::new(&types, [declaration()]).unwrap();
        let before = table.clone();
        let extent = || RelationshipExtent {
            relationship: "r",
            complete: true,
            instances: vec![relationship_instance(reference(1), reference(2))],
        };
        let prior_store = RelationshipExtentStore::new(&types, &table, [extent()]).unwrap();
        let prior_before = prior_store.clone();
        observed.set(None);
        assert_eq!(
            RelationshipExtentStore::with_reservation(&types, &table, [extent()], &deny),
            Err(ExtentRefusal::Allocation(request))
        );
        assert_eq!(observed.get(), Some(request));
        assert_eq!(prior_store, prior_before);
        let repeated = RelationshipExtent {
            relationship: "r",
            complete: true,
            instances: vec![
                relationship_instance(reference(1), reference(2)),
                relationship_instance(reference(1), reference(2)),
            ],
        };
        assert_eq!(
            RelationshipExtentStore::with_reservation(&types, &table, [repeated], &deny),
            Err(ExtentRefusal::DuplicateTriple {
                relationship: "r",
                extent_index: 0,
                instance_index: 1
            })
        );
        let store = RelationshipExtentStore::new(&types, &table, [extent()]).unwrap();
        let store_before = store.clone();
        assert!(store.complete(&"r"));
        assert_eq!(store, store_before);
        assert_eq!(table, before);
        assert_eq!(
            NavigationRelationshipTable::with_reservation(&types, [declaration()], &CapacityPolicy),
            Err(TableRefusal::Capacity(request))
        );
        assert_eq!(
            RelationshipExtentStore::with_reservation(&types, &table, [extent()], &CapacityPolicy),
            Err(ExtentRefusal::Capacity(request))
        );
        let overflow = reserve_elements::<u64, _>(&mut Vec::new(), usize::MAX, &GlobalReservations)
            .expect_err("array layout cannot represent max elements");
        assert_eq!(
            table_storage::<&str>(overflow),
            TableRefusal::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements
            ))
        );
        assert_eq!(
            extent_storage::<&str>(overflow),
            ExtentRefusal::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements
            ))
        );
    }

    #[trace("TC-919", "FR-119-AC-11", "FR-119-AC-10")]
    #[test]
    fn read_indexes_are_fallible_and_sources_borrow_stored_links() {
        let types = types();
        let mut nonunique = declaration();
        nonunique.source.unique = false;
        nonunique.target.unique = false;
        let table = NavigationRelationshipTable::new(&types, [nonunique]).unwrap();
        let extent = || RelationshipExtent {
            relationship: "r",
            complete: true,
            instances: vec![relationship_instance(reference(1), reference(2))],
        };
        let reservations = Cell::new(0);
        let deny_inverse = |request: StorageRequest| {
            assert_eq!(
                request,
                StorageRequest::new(1, StorageUnit::AdditionalElements)
            );
            reservations.set(reservations.get() + 1);
            reservations.get() != 2
        };
        assert_eq!(
            RelationshipExtentStore::with_reservation(&types, &table, [extent()], &deny_inverse),
            Err(ExtentRefusal::Allocation(StorageRequest::new(
                1,
                StorageUnit::AdditionalElements
            )))
        );
        assert_eq!(reservations.get(), 2);

        let store = RelationshipExtentStore::new(&types, &table, [extent()]).unwrap();
        let source = store.sources(&"r", &reference(2)).next().unwrap();
        let stored = &store.extents.get(&"r").unwrap().links[0].source;
        assert!(core::ptr::eq(source, stored));
    }

    struct OneRow(Option<PopulationEntry<&'static str>>);
    struct TwoRows(alloc::vec::IntoIter<PopulationEntry<&'static str>>);
    impl PopulationEnumerator<&'static str> for TwoRows {
        type Error = ();
        fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Self::Error> {
            Ok(self.0.next())
        }
    }
    impl PopulationEnumerator<&'static str> for OneRow {
        type Error = ();
        fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Self::Error> {
            Ok(self.0.take())
        }
    }

    #[trace("TC-919", "FR-119-AC-15")]
    #[test]
    fn entry_and_manifest_storage_refuse_exact_request_and_capacity() {
        let request = StorageRequest::new(1, StorageUnit::AdditionalElements);
        let observed = Cell::new(None);
        let deny = |request| {
            observed.set(Some(request));
            false
        };
        assert_eq!(
            PopulationEntry::with_reservation("Q", [ty(1)], true, &deny),
            Err(PopulationEntryFailure::Allocation(request))
        );
        assert_eq!(observed.get(), Some(request));
        let types = types();
        let make_row = || PopulationEntry::try_new("Q", [ty(1)], true).unwrap();
        let mut source = OneRow(Some(make_row()));
        observed.set(None);
        assert_eq!(
            ClosedPopulationManifest::with_reservation(&types, &mut source, 1, &deny),
            Err(ManifestFailure::Allocation(request))
        );
        assert_eq!(observed.get(), Some(request));
        let mut retry = OneRow(Some(make_row()));
        let admitted = ClosedPopulationManifest::from_enumerator(&types, &mut retry, 1).unwrap();
        assert_eq!(admitted.state(), ManifestState::Closed);
        let mut duplicate_source = TwoRows(vec![make_row(), make_row()].into_iter());
        let reservations = Cell::new(0);
        let deny_second = |_: StorageRequest| {
            reservations.set(reservations.get() + 1);
            reservations.get() == 1
        };
        assert_eq!(
            ClosedPopulationManifest::with_reservation(
                &types,
                &mut duplicate_source,
                2,
                &deny_second
            ),
            Err(ManifestFailure::DuplicatePopulation("Q"))
        );
        assert_eq!(reservations.get(), 1);
        assert_eq!(
            PopulationEntry::with_reservation("Q", [ty(1)], true, &CapacityPolicy),
            Err(PopulationEntryFailure::Capacity(request))
        );
        let mut capacity_source = OneRow(Some(make_row()));
        assert_eq!(
            ClosedPopulationManifest::with_reservation(
                &types,
                &mut capacity_source,
                1,
                &CapacityPolicy
            ),
            Err(ManifestFailure::Capacity(request))
        );
        let overflow = reserve_elements::<u64, _>(&mut Vec::new(), usize::MAX, &GlobalReservations)
            .expect_err("array layout cannot represent max elements");
        assert_eq!(
            entry_storage(overflow),
            PopulationEntryFailure::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements
            ))
        );
        assert_eq!(
            manifest_storage::<&str>(overflow),
            ManifestFailure::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements
            ))
        );
    }
}
