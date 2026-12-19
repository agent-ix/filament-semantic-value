// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded materialization of relationship extents and population manifests
//! (FR-138): ordering, refusal precedence, retained roots, original caller
//! errors, byte-sized storage stops and cancellation from inside a callback.

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use filament_exact::{
    Bounds, Cancel, CancelCause, EffectiveId, Needed, ObjectReference, PhysicalStop, Stop,
    StorageBudget, StorageClass, ValueLimits,
};
use filament_semantic_value::declaration::{
    ObjectTypeDeclaration, TypeEnvironment, TypeEnvironmentLimits,
};
use filament_semantic_value::relationship_extent::{
    ClosedPopulationManifest, ManifestFailure, ManifestState, NavigationRelationship,
    NavigationRelationshipTable, PopulationEntry, PopulationEntryFailure, PopulationEnumerator,
    RelationshipEnd, RelationshipExtent, RelationshipExtentStore, RelationshipInstance,
    RelationshipPositions, StopReason, TableRefusal, TypeEnvironmentOwner,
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

fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, u64::MAX)
}

fn types() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [],
        [
            ObjectTypeDeclaration::new(common::effective(1), "Base", vec![]),
            ObjectTypeDeclaration::new(common::effective(2), "Child", vec![])
                .with_supertypes(vec![common::effective(1)]),
            ObjectTypeDeclaration::new(common::effective(3), "Other", vec![]),
        ],
        TypeEnvironmentLimits::default(),
        &bounds(),
        &storage(),
    )
    .unwrap()
}

fn reference(kind: u64, object: &str) -> ObjectReference {
    common::object_reference(
        common::universe(9),
        common::effective(kind),
        common::object_id(object),
    )
}

fn end(kind: u64, ordered: bool) -> RelationshipEnd {
    RelationshipEnd {
        object_type: common::effective(kind),
        unique: true,
        ordered,
        multi_valued: true,
    }
}

fn declarations() -> Vec<NavigationRelationship<&'static str>> {
    vec![
        NavigationRelationship {
            key: "ordered",
            source: end(1, false),
            target: end(2, true),
        },
        NavigationRelationship {
            key: "empty",
            source: end(1, false),
            target: end(3, false),
        },
    ]
}

fn instance(
    source: ObjectReference,
    target: ObjectReference,
    position: u64,
) -> RelationshipInstance {
    RelationshipInstance {
        source,
        target,
        positions: RelationshipPositions {
            source: None,
            target: Some(position),
        },
    }
}

fn extents() -> Vec<RelationshipExtent<&'static str>> {
    vec![
        RelationshipExtent {
            relationship: "ordered",
            complete: true,
            instances: vec![
                instance(reference(1, "source"), reference(2, "a"), 8),
                instance(reference(2, "source"), reference(2, "c"), 2),
                instance(reference(1, "source"), reference(2, "b"), 1),
            ],
        },
        RelationshipExtent {
            relationship: "empty",
            complete: true,
            instances: vec![],
        },
    ]
}

fn table(types: &TypeEnvironment) -> NavigationRelationshipTable<&'static str> {
    NavigationRelationshipTable::new(types, declarations(), &bounds(), &storage()).unwrap()
}

fn population(
    name: &'static str,
    covered: &[u64],
    complete: bool,
) -> PopulationEntry<&'static str> {
    PopulationEntry::try_new(
        name,
        covered.iter().map(|id| common::effective(*id)),
        complete,
        &bounds(),
        &storage(),
    )
    .unwrap()
}

fn populations() -> Vec<PopulationEntry<&'static str>> {
    vec![
        population("z", &[2], false),
        population("a", &[1], false),
        population("empty", &[3], true),
    ]
}

#[derive(Debug, Eq, PartialEq)]
struct EnumeratorFailed {
    pulls: usize,
}

struct Rows {
    values: std::vec::IntoIter<PopulationEntry<&'static str>>,
    pulls: Rc<Cell<usize>>,
    failure: bool,
}

impl Rows {
    fn new(values: Vec<PopulationEntry<&'static str>>) -> Self {
        Self {
            values: values.into_iter(),
            pulls: Rc::new(Cell::new(0)),
            failure: false,
        }
    }
}

impl PopulationEnumerator<&'static str> for Rows {
    type Error = EnumeratorFailed;
    fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, EnumeratorFailed> {
        self.pulls.set(self.pulls.get() + 1);
        match self.values.next() {
            Some(row) => Ok(Some(row)),
            None if self.failure => Err(EnumeratorFailed {
                pulls: self.pulls.get(),
            }),
            None => Ok(None),
        }
    }
}

fn workspace_need(stop: &Stop) -> (u64, u64) {
    match stop {
        Stop::Physical(PhysicalStop::WorkspaceLimit {
            bound,
            requested: Needed::Exact(needed),
            ..
        }) => (*bound, *needed),
        other => panic!("expected a workspace limit, got {other:?}"),
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn relationships_preserve_order_empty_extents_and_refusal_precedence() {
    let types = types();
    let table = table(&types);
    let store =
        RelationshipExtentStore::new(&types, &table, extents(), &bounds(), &storage()).unwrap();
    assert_eq!(
        store
            .targets(&"ordered", &reference(1, "source"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![reference(2, "b"), reference(2, "a")]
    );
    assert_eq!(
        store
            .sources(&"ordered", &reference(2, "a"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![reference(1, "source")]
    );
    assert!(store.complete(&"empty"));
    assert!(store
        .targets(&"empty", &reference(1, "source"))
        .next()
        .is_none());

    let mut duplicate = extents();
    let repeated = duplicate[0].instances[0].clone();
    duplicate[0].instances.push(repeated);
    let mut unknown = extents();
    unknown[0].relationship = "missing";
    let mut mismatch = extents();
    mismatch[0].instances[0].target = reference(3, "wrong");
    let mut duplicate_position = extents();
    duplicate_position[0].instances[2].positions.target = Some(8);
    let mut duplicate_extent = extents();
    duplicate_extent.push(duplicate_extent[1].clone());
    for input in [
        duplicate,
        unknown,
        mismatch,
        duplicate_position,
        duplicate_extent,
    ] {
        let result = RelationshipExtentStore::new(&types, &table, input, &bounds(), &storage());
        assert!(
            result.is_err()
                && !matches!(
                    result,
                    Err(filament_semantic_value::relationship_extent::ExtentRefusal::Stopped(_))
                ),
            "{result:?}"
        );
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn manifests_keep_overlap_probe_partial_and_warm_catalog_semantics() {
    let types = types();
    let mut source = Rows::new(populations());
    let pulls = source.pulls.clone();
    let outcome =
        ClosedPopulationManifest::from_enumerator(&types, &mut source, 3, &bounds(), &storage())
            .unwrap();
    assert_eq!(pulls.get(), 4);
    assert_eq!(outcome.state(), ManifestState::Closed);
    let catalog = outcome
        .into_catalog(&bounds(), &storage())
        .unwrap()
        .unwrap();
    assert_eq!(
        catalog
            .populations_covering(&common::effective(2))
            .copied()
            .collect::<Vec<_>>(),
        vec!["a", "z"]
    );
    let view = catalog
        .state_view(["z", "a", "empty"], &bounds(), &storage())
        .unwrap();
    assert!(view.closed_coverage(&types, &common::effective(3)));
    assert_eq!(pulls.get(), 4, "a warm state view does not repull");
    assert!(std::ptr::eq(catalog.types(), &types));

    for (limit, failure, expected_pulls) in [(0, false, 1), (2, false, 3), (3, true, 4)] {
        let mut rows = Rows::new(populations());
        rows.failure = failure;
        let result = ClosedPopulationManifest::from_enumerator(
            &types,
            &mut rows,
            limit,
            &bounds(),
            &storage(),
        )
        .unwrap();
        assert_eq!(rows.pulls.get(), expected_pulls);
        assert_eq!(result.state(), ManifestState::Partial);
        match result.stop().unwrap() {
            StopReason::RowLimit { limit: actual } => assert_eq!(*actual, limit),
            StopReason::EnumeratorError(error) => assert_eq!(error.pulls, 4),
        }
        assert!(result
            .into_catalog(&bounds(), &storage())
            .unwrap()
            .is_none());
    }
}

#[derive(Debug)]
struct Root {
    types: TypeEnvironment,
    dropped: Arc<AtomicUsize>,
}

impl TypeEnvironmentOwner for Root {
    fn type_environment(&self) -> &TypeEnvironment {
        &self.types
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn static_catalog_retains_actual_broader_root_without_cloning_environment_or_pin() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let root = Arc::new(Root {
        types: types(),
        dropped: dropped.clone(),
    });
    let address = &root.types as *const _;
    let weak = Arc::downgrade(&root);
    let owner: Arc<dyn TypeEnvironmentOwner> = root;
    let outcome = ClosedPopulationManifest::from_retained_enumerator(
        owner,
        &mut Rows::new(populations()),
        3,
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(weak.strong_count(), 1, "the root moves without another pin");
    let catalog = outcome
        .into_catalog(&bounds(), &storage())
        .unwrap()
        .unwrap();
    assert_eq!(catalog.types() as *const _, address);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    let view = catalog.state_view([], &bounds(), &storage()).unwrap();
    assert!(!view.closed_coverage(catalog.types(), &common::effective(1)));
    drop(view);
    drop(catalog);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert!(weak.upgrade().is_none());
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn copy_rows_returns_the_original_population_copier_error_unchanged() {
    let types = types();
    let outcome = ClosedPopulationManifest::from_enumerator(
        &types,
        &mut Rows::new(populations()),
        3,
        &bounds(),
        &storage(),
    )
    .unwrap();
    let copied = outcome
        .copy_rows(&bounds(), &storage(), &mut |key| Ok(*key))
        .unwrap();
    assert_eq!(copied, outcome.rows().cloned().collect::<Vec<_>>());

    let mut calls = 0;
    let stop = Stop::Physical(PhysicalStop::Allocation {
        requested_bytes: 24,
    });
    let failed = outcome.copy_rows(&bounds(), &storage(), &mut |key| {
        calls += 1;
        if calls == 2 {
            Err(stop.clone())
        } else {
            Ok(*key)
        }
    });
    assert_eq!(failed, Err(stop));
    assert_eq!(calls, 2, "no row is copied after the callback's stop");
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn copy_rows_cancelled_from_inside_the_copier_reports_the_cause_unchanged() {
    let types = types();
    let outcome = ClosedPopulationManifest::from_enumerator(
        &types,
        &mut Rows::new(populations()),
        3,
        &bounds(),
        &storage(),
    )
    .unwrap();
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = Cancel::new();
        let bounds = Bounds::new(limits(), cancel.clone());
        let mut copies = 0;
        let result = outcome.copy_rows(&bounds, &storage(), &mut |key| {
            copies += 1;
            cancel.cancel(cause);
            Ok(*key)
        });
        assert_eq!(result, Err(Stop::Cancelled { cause }));
        assert_eq!(copies, 1, "the next row is never copied");
    }
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn storage_stops_report_bytes_and_leave_nothing_live() {
    let types = types();
    let entry_bytes = u64::try_from(std::mem::size_of::<EffectiveId>()).unwrap();
    let exact = StorageBudget::new(StorageClass::Workspace, entry_bytes);
    assert!(
        PopulationEntry::try_new("actual", [common::effective(2)], false, &bounds(), &exact)
            .is_ok()
    );
    assert_eq!(exact.live(), 0);
    let short = StorageBudget::new(StorageClass::Workspace, entry_bytes - 1);
    let Err(PopulationEntryFailure::Stopped(stop)) =
        PopulationEntry::try_new("actual", [common::effective(2)], false, &bounds(), &short)
    else {
        panic!("one byte short must stop");
    };
    assert_eq!(workspace_need(&stop), (entry_bytes - 1, entry_bytes));
    assert_eq!(short.live(), 0);

    let none = StorageBudget::new(StorageClass::Workspace, 0);
    let Err(TableRefusal::Stopped(stop)) =
        NavigationRelationshipTable::new(&types, declarations(), &bounds(), &none)
    else {
        panic!("a zero byte bound must stop the first reservation");
    };
    let (bound, needed) = workspace_need(&stop);
    assert_eq!(bound, 0);
    assert!(needed > 0);

    let mut rows = Rows::new(populations());
    let Err(ManifestFailure::Stopped(stop)) =
        ClosedPopulationManifest::from_enumerator(&types, &mut rows, 3, &bounds(), &none)
    else {
        panic!("a zero byte bound must stop the first row");
    };
    assert_eq!(workspace_need(&stop).0, 0);
    assert_eq!(none.live(), 0);
}

#[trace("FR-138-AC-5", "FR-138-AC-6")]
#[test]
fn a_cancelled_handle_stops_every_entry_with_its_own_cause() {
    let types = types();
    let table = table(&types);
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = Cancel::new();
        cancel.cancel(cause);
        let cancelled = Bounds::new(limits(), cancel);
        let stop = Stop::Cancelled { cause };
        assert_eq!(
            RelationshipExtentStore::new(&types, &table, extents(), &cancelled, &storage()),
            Err(filament_semantic_value::relationship_extent::ExtentRefusal::Stopped(stop.clone()))
        );
        assert_eq!(
            ClosedPopulationManifest::from_enumerator(
                &types,
                &mut Rows::new(populations()),
                3,
                &cancelled,
                &storage()
            )
            .err(),
            Some(ManifestFailure::Stopped(stop))
        );
    }
}
