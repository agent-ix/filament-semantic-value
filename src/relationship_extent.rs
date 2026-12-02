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

    fn with_reservation<R: ReservationPolicy>(
        types: &TypeEnvironment,
        declarations: impl IntoIterator<Item = NavigationRelationship<K>>,
        reservation: &R,
    ) -> Result<Self, TableRefusal<K>> {
        let mut entries = OrderedIndex::default();
        for declaration in declarations {
            let NavigationRelationship {
                key,
                source,
                target,
            } = declaration;
            if entries.contains_key(&key) {
                return Err(TableRefusal::DuplicateRelationshipKey(key));
            }
            for (side, end) in [(EndSide::Source, &source), (EndSide::Target, &target)] {
                if types.object_type(end.object_type.clone()).is_none() {
                    return Err(TableRefusal::UnknownEndType {
                        relationship: key,
                        side,
                        object_type: end.object_type.clone(),
                    });
                }
            }
            entries
                .try_insert(key, (source, target), reservation)
                .map_err(table_storage)?;
        }
        Ok(Self { entries })
    }

    /// The source and target declarations for `key`.
    pub fn ends(&self, key: &K) -> Option<(RelationshipEnd, RelationshipEnd)> {
        self.entries.get(key).cloned()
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

    fn with_reservation<R: ReservationPolicy>(
        types: &TypeEnvironment,
        table: &NavigationRelationshipTable<K>,
        extents: impl IntoIterator<Item = RelationshipExtent<K>>,
        reservation: &R,
    ) -> Result<Self, ExtentRefusal<K>> {
        let mut admitted = OrderedIndex::default();
        for (extent_index, extent) in extents.into_iter().enumerate() {
            let RelationshipExtent {
                relationship,
                complete,
                instances,
            } = extent;
            let Some((source_end, target_end)) = table.ends(&relationship) else {
                return Err(ExtentRefusal::NotNavigationRelationship {
                    relationship,
                    extent_index,
                });
            };
            if admitted.contains_key(&relationship) {
                return Err(ExtentRefusal::DuplicateExtent {
                    relationship,
                    extent_index,
                });
            }
            for (instance_index, instance) in instances.iter().enumerate() {
                for (side, actual, declared) in [
                    (
                        EndSide::Source,
                        instance.source.object_type(),
                        source_end.object_type.clone(),
                    ),
                    (
                        EndSide::Target,
                        instance.target.object_type(),
                        target_end.object_type.clone(),
                    ),
                ] {
                    if types.object_type(actual.clone()).is_none()
                        || !types.conforms(actual.clone(), declared.clone())
                    {
                        return Err(ExtentRefusal::EndTypeMismatch {
                            relationship,
                            extent_index,
                            instance_index,
                            side,
                            actual_type: actual.clone(),
                            declared_type: declared,
                        });
                    }
                }
                if (source_end.unique || target_end.unique)
                    && instances.iter().take(instance_index).any(|prior| {
                        prior.source == instance.source && prior.target == instance.target
                    })
                {
                    return Err(ExtentRefusal::DuplicateTriple {
                        relationship,
                        extent_index,
                        instance_index,
                    });
                }

                for (side, end, position) in [
                    (EndSide::Source, &source_end, instance.positions.source),
                    (EndSide::Target, &target_end, instance.positions.target),
                ] {
                    if end.ordered && end.multi_valued {
                        let Some(position) = position else {
                            return Err(ExtentRefusal::MissingPosition {
                                relationship,
                                extent_index,
                                instance_index,
                                side,
                            });
                        };
                        let earlier_instance_index = instances
                            .iter()
                            .take(instance_index)
                            .position(|prior| match side {
                                EndSide::Source => {
                                    prior.target == instance.target
                                        && prior.positions.source == Some(position)
                                }
                                EndSide::Target => {
                                    prior.source == instance.source
                                        && prior.positions.target == Some(position)
                                }
                            });
                        if let Some(earlier_instance_index) = earlier_instance_index {
                            return Err(ExtentRefusal::DuplicatePosition {
                                relationship,
                                extent_index,
                                instance_index,
                                side,
                                earlier_instance_index,
                            });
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
            links.extend(instances.into_iter().map(|instance| StoredLink {
                source: instance.source,
                target: instance.target,
                positions: instance.positions,
            }));
            links.sort_unstable_by(|a, b| (&a.source, &a.target).cmp(&(&b.source, &b.target)));
            let mut targets = Vec::new();
            reserve_elements(&mut targets, links.len(), reservation).map_err(extent_storage)?;
            targets.extend(0..links.len());
            targets.sort_unstable_by(|&a, &b| {
                let left = &links[a];
                let right = &links[b];
                if target_end.ordered && target_end.multi_valued {
                    (&left.source, left.positions.target, a).cmp(&(
                        &right.source,
                        right.positions.target,
                        b,
                    ))
                } else {
                    (&left.source, &left.target, a).cmp(&(&right.source, &right.target, b))
                }
            });
            let mut sources = Vec::new();
            reserve_elements(&mut sources, links.len(), reservation).map_err(extent_storage)?;
            sources.extend(0..links.len());
            sources.sort_unstable_by(|&a, &b| {
                let left = &links[a];
                let right = &links[b];
                if source_end.ordered && source_end.multi_valued {
                    (&left.target, left.positions.source, a).cmp(&(
                        &right.target,
                        right.positions.source,
                        b,
                    ))
                } else {
                    (&left.target, &left.source, a).cmp(&(&right.target, &right.source, b))
                }
            });
            admitted
                .try_insert(
                    relationship,
                    StoredExtent {
                        complete,
                        links,
                        targets,
                        sources,
                    },
                    reservation,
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

    fn with_reservation<R: ReservationPolicy>(
        population: P,
        covered_types: impl IntoIterator<Item = EffectiveId>,
        complete: bool,
        reservation: &R,
    ) -> Result<Self, PopulationEntryFailure> {
        let mut covered = Vec::new();
        for object_type in covered_types {
            if covered.contains(&object_type) {
                return Err(PopulationEntryFailure::DuplicateCoveredType(object_type));
            }
            reserve_elements(&mut covered, 1, reservation).map_err(entry_storage)?;
            covered.push(object_type);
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
    types: &'t TypeEnvironment,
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
}

impl CatalogTypes<'_> {
    fn get(&self) -> &TypeEnvironment {
        match self {
            Self::Borrowed(types) => types,
            Self::Owned(types) => types.as_ref(),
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
    types: &'t TypeEnvironment,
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

    fn with_reservation<E: PopulationEnumerator<P>, R: ReservationPolicy>(
        types: &'t TypeEnvironment,
        enumerator: &mut E,
        row_limit: usize,
        reservation: &R,
    ) -> Result<ManifestOutcome<'t, P, E::Error>, ManifestFailure<P>> {
        let mut rows: Vec<PopulationEntry<P>> = Vec::new();
        let mut source_rows = 0usize;
        loop {
            match enumerator.next_row() {
                Ok(None) => {
                    let coverage = build_coverage(types, &rows, reservation)?;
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
                    let position = match rows
                        .binary_search_by(|held| held.population.cmp(&row.population))
                    {
                        Ok(_) => return Err(ManifestFailure::DuplicatePopulation(row.population)),
                        Err(position) => position,
                    };
                    for covered_type in &row.covered_types {
                        if types.object_type(covered_type.clone()).is_none() {
                            return Err(ManifestFailure::UnknownCoveredType {
                                population: row.population,
                                covered_type: covered_type.clone(),
                            });
                        }
                    }
                    reserve_elements(&mut rows, 1, reservation).map_err(manifest_storage)?;
                    rows.insert(position, row);
                }
            }
        }
    }
}

fn manifest_storage<P>(failure: StorageFailure) -> ManifestFailure<P> {
    match failure {
        StorageFailure::Allocation(request) => ManifestFailure::Allocation(request),
        StorageFailure::Capacity(request) => ManifestFailure::Capacity(request),
    }
}

fn build_coverage<P: Ord, R: ReservationPolicy>(
    types: &TypeEnvironment,
    rows: &[PopulationEntry<P>],
    reservation: &R,
) -> Result<Vec<(EffectiveId, bool)>, ManifestFailure<P>> {
    let mut coverage = Vec::new();
    for declared in types.object_types() {
        let actual = declared.key();
        let mut any = false;
        let mut all_complete = true;
        for row in rows {
            if row
                .covered_types
                .iter()
                .any(|member| types.conforms(actual.clone(), member.clone()))
            {
                any = true;
                all_complete &= row.complete;
            }
        }
        if any {
            reserve_elements(&mut coverage, 1, reservation).map_err(manifest_storage)?;
            coverage.push((actual, all_complete));
        }
    }
    coverage.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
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
    fn from_rows(
        types: &'t TypeEnvironment,
        rows: Vec<PopulationEntry<P>>,
    ) -> Result<Self, ManifestFailure<P>> {
        Self::from_rows_with_types(CatalogTypes::Borrowed(types), rows)
    }

    fn from_rows_with_types(
        types: CatalogTypes<'t>,
        rows: Vec<PopulationEntry<P>>,
    ) -> Result<Self, ManifestFailure<P>> {
        let environment = types.get();
        let mut declarations = Vec::new();
        for row in rows {
            reserve_elements(&mut declarations, 1, &GlobalReservations)
                .map_err(manifest_storage)?;
            declarations.push(PopulationDeclaration {
                population: row.population,
                covered_types: row.covered_types,
            });
        }
        let rows = declarations;
        let mut coverage: Vec<(EffectiveId, Vec<usize>)> = Vec::new();
        for declared in environment.object_types() {
            let actual = declared.key();
            let mut row_indices = Vec::new();
            for (index, row) in rows.iter().enumerate() {
                if row
                    .covered_types
                    .iter()
                    .any(|member| environment.conforms(actual.clone(), member.clone()))
                {
                    reserve_elements(&mut row_indices, 1, &GlobalReservations)
                        .map_err(manifest_storage)?;
                    row_indices.push(index);
                }
            }
            if !row_indices.is_empty() {
                reserve_elements(&mut coverage, 1, &GlobalReservations)
                    .map_err(manifest_storage)?;
                coverage.push((actual, row_indices));
            }
        }
        coverage.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        Ok(Self {
            rows,
            coverage,
            types,
        })
    }

    /// The exact environment used to validate and index this catalog.
    #[implements("FR-119-AC-26")]
    pub fn types(&self) -> &TypeEnvironment {
        self.types.get()
    }

    /// Admit state-specific complete population identities in caller order.
    #[implements("FR-119-AC-25")]
    pub fn state_view(
        &self,
        complete_populations: impl IntoIterator<Item = P>,
    ) -> Result<PopulationStateView<'_, 't, P>, PopulationStateRefusal<P>> {
        let mut complete = Vec::new();
        for population in complete_populations {
            if complete.contains(&population) {
                return Err(PopulationStateRefusal::DuplicateCompletePopulation(
                    population,
                ));
            }
            if self
                .rows
                .binary_search_by(|row| row.population.cmp(&population))
                .is_err()
            {
                return Err(PopulationStateRefusal::UnknownCompletePopulation(
                    population,
                ));
            }
            reserve_elements(&mut complete, 1, &GlobalReservations).map_err(
                |failure| match failure {
                    StorageFailure::Allocation(request) => {
                        PopulationStateRefusal::Allocation(request)
                    }
                    StorageFailure::Capacity(request) => PopulationStateRefusal::Capacity(request),
                },
            )?;
            complete.push(population);
        }
        complete.sort_unstable();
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
    fn from_rows_owned(
        types: TypeEnvironment,
        rows: Vec<PopulationEntry<P>>,
    ) -> Result<Self, ManifestFailure<P>> {
        Self::from_rows_with_types(CatalogTypes::Owned(Box::new(types)), rows)
    }
}

impl<P: Ord + Clone> PopulationStateView<'_, '_, P> {
    /// Whether complete catalog rows cover `actual` under this state's choices.
    #[implements("FR-119-AC-25")]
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
    pub fn into_catalog(self) -> Result<Option<PopulationCatalog<'t, P>>, ManifestFailure<P>> {
        match self.state {
            OutcomeState::Closed(closed) => {
                PopulationCatalog::from_rows(closed.types, closed.rows).map(Some)
            }
            OutcomeState::Partial(_) => Ok(None),
        }
    }

    /// Consume a normally exhausted outcome into a catalog that owns its validation environment.
    #[implements("FR-119-AC-26")]
    pub fn into_owned_catalog(
        self,
    ) -> Result<Option<PopulationCatalog<'static, P>>, ManifestFailure<P>> {
        match self.state {
            OutcomeState::Closed(closed) => {
                PopulationCatalog::from_rows_owned(closed.types.clone(), closed.rows).map(Some)
            }
            OutcomeState::Partial(_) => Ok(None),
        }
    }

    pub(crate) fn closed_coverage(&self, types: &TypeEnvironment, actual: &EffectiveId) -> bool {
        let OutcomeState::Closed(closed) = &self.state else {
            return false;
        };
        if !ptr::eq(closed.types, types) {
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
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.types, other.types)
            && self.source_rows == other.source_rows
            && self.rows == other.rows
    }
}
impl<'t, P: Ord + Clone + Eq> Eq for ClosedPopulationManifest<'t, P> {}
impl<'t, P: Ord + Clone + PartialEq, E: PartialEq> PartialEq for PartialPopulationRows<'t, P, E> {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.types, other.types)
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
