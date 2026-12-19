// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public admission, read, and resolution checks for FR-119.

mod common;

use filament_exact::{
    Bounds, Cancel, EffectiveId, ObjectReference, StorageBudget, StorageClass, ValueLimits,
};
use filament_semantic_value::declaration::{ObjectTypeDeclaration, TypeEnvironment};
use filament_semantic_value::object_closure::ObjectClosure;
use filament_semantic_value::relationship_extent::{
    ClosedPopulationManifest, EndSide, ExtentRefusal, ExtentState, ManifestFailure,
    ManifestOutcome, ManifestState, NavigationRelationship, NavigationRelationshipTable,
    PopulationEntry, PopulationEntryFailure, PopulationEnumerator, PopulationStateRefusal,
    RelationshipEnd, RelationshipExtent, RelationshipExtentStore, RelationshipInstance,
    RelationshipPositions, Resolution, StopReason, TableRefusal,
};
use ix_trace_rs::trace;

fn bounds() -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        },
        Cancel::new(),
    )
}

fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, u64::MAX)
}

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies identities; FSV mints none"
)]
fn ty(byte: u8) -> EffectiveId {
    common::effective(u64::from(byte))
}

const SYS: u8 = 1;
const PUMP: u8 = 2;
const TANK: u8 = 3;
const UNKNOWN: u8 = 4;

fn types() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [],
        [
            ObjectTypeDeclaration::new(ty(SYS), "Sys", vec![]),
            ObjectTypeDeclaration::new(ty(PUMP), "Pump", vec![]).with_supertypes(vec![ty(SYS)]),
            ObjectTypeDeclaration::new(ty(TANK), "Tank", vec![]),
        ],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &bounds(),
        &storage(),
    )
    .expect("fixture model")
}

fn types_with_unrelated() -> TypeEnvironment {
    let mut declarations = vec![
        ObjectTypeDeclaration::new(ty(SYS), "Sys", vec![]),
        ObjectTypeDeclaration::new(ty(PUMP), "Pump", vec![]).with_supertypes(vec![ty(SYS)]),
        ObjectTypeDeclaration::new(ty(TANK), "Tank", vec![]),
    ];
    declarations.extend(
        (10..50).map(|byte| {
            ObjectTypeDeclaration::new(ty(byte), std::format!("Unrelated{byte}"), vec![])
        }),
    );
    TypeEnvironment::bounded(
        [],
        declarations,
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("fixture model with unrelated types")
}

fn reference(universe: u8, object_type: u8, object: &str) -> ObjectReference {
    common::object_reference(
        common::universe(u64::from(universe)),
        ty(object_type),
        common::object_id(object),
    )
}

fn closure(types: &TypeEnvironment) -> ObjectClosure {
    ObjectClosure::new(
        types,
        [
            (reference(9, SYS, "s1"), vec![]),
            (reference(9, PUMP, "p1"), vec![]),
        ],
        &[],
        &bounds(),
        &storage(),
    )
    .expect("fixture closure")
}

fn end(object_type: u8, unique: bool) -> RelationshipEnd {
    RelationshipEnd {
        object_type: ty(object_type),
        unique,
        ordered: false,
        multi_valued: true,
    }
}

fn declaration(
    key: &'static str,
    source: u8,
    target: u8,
    unique: bool,
) -> NavigationRelationship<&'static str> {
    NavigationRelationship {
        key,
        source: end(source, unique),
        target: end(target, unique),
    }
}

fn table(types: &TypeEnvironment, unique: bool) -> NavigationRelationshipTable<&'static str> {
    NavigationRelationshipTable::new(
        types,
        [
            declaration("composition", SYS, PUMP, unique),
            declaration("housing", PUMP, TANK, unique),
        ],
        &bounds(),
        &storage(),
    )
    .expect("fixture table")
}

fn extent(
    relationship: &'static str,
    complete: bool,
    instances: Vec<(ObjectReference, ObjectReference)>,
) -> RelationshipExtent<&'static str> {
    positioned_extent(
        relationship,
        complete,
        instances
            .into_iter()
            .map(|(source, target)| RelationshipInstance {
                source,
                target,
                positions: RelationshipPositions::default(),
            })
            .collect(),
    )
}

fn positioned_extent(
    relationship: &'static str,
    complete: bool,
    instances: Vec<RelationshipInstance>,
) -> RelationshipExtent<&'static str> {
    RelationshipExtent {
        relationship,
        complete,
        instances,
    }
}

fn link() -> (ObjectReference, ObjectReference) {
    (reference(9, SYS, "s1"), reference(9, PUMP, "p1"))
}

#[derive(Clone)]
struct Rows<E> {
    rows: std::vec::IntoIter<Result<Option<PopulationEntry<&'static str>>, E>>,
}

impl<E> Rows<E> {
    fn new(rows: Vec<Result<Option<PopulationEntry<&'static str>>, E>>) -> Self {
        Self {
            rows: rows.into_iter(),
        }
    }
}

impl<E> PopulationEnumerator<&'static str> for Rows<E> {
    type Error = E;
    fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, E> {
        self.rows
            .next()
            .expect("finite fixture enumerator has a terminal row")
    }
}

fn row(population: &'static str, covered: &[u8], complete: bool) -> PopulationEntry<&'static str> {
    PopulationEntry::try_new(
        population,
        covered.iter().map(|byte| ty(*byte)),
        complete,
        &bounds(),
        &storage(),
    )
    .expect("fixture population row")
}

struct CountingRows {
    rows: std::vec::IntoIter<PopulationEntry<&'static str>>,
    pulls: std::rc::Rc<std::cell::Cell<usize>>,
}

impl PopulationEnumerator<&'static str> for CountingRows {
    type Error = &'static str;
    fn next_row(&mut self) -> Result<Option<PopulationEntry<&'static str>>, Self::Error> {
        self.pulls.set(self.pulls.get() + 1);
        Ok(self.rows.next())
    }
}

#[trace("TC-919", "FR-119-AC-25")]
#[test]
fn state_views_reuse_catalog_and_match_fresh_manifest_resolution() {
    let type_env = types_with_unrelated();
    let source_pulls = std::rc::Rc::new(std::cell::Cell::new(0));
    let rows = vec![row("p1", &[SYS], false), row("p2", &[PUMP], false)];
    let mut source = CountingRows {
        rows: rows.clone().into_iter(),
        pulls: source_pulls.clone(),
    };
    let outcome =
        ClosedPopulationManifest::from_enumerator(&type_env, &mut source, 4, &bounds(), &storage())
            .expect("closed package populations");
    let catalog = outcome
        .into_catalog(&bounds(), &storage())
        .expect("catalog index")
        .expect("normal exhaustion");
    assert_eq!(source_pulls.get(), 3, "two rows and one exhaustion probe");

    let state_one = catalog
        .state_view(["p1"], &bounds(), &storage())
        .expect("known completion");
    let state_two = catalog
        .state_view(["p1", "p2"], &bounds(), &storage())
        .expect("known completions");
    assert_eq!(
        source_pulls.get(),
        3,
        "state views do not pull static declarations"
    );
    assert_eq!(
        catalog.populations_covering(&ty(SYS)).collect::<Vec<_>>(),
        vec![&"p1"]
    );
    assert_eq!(
        catalog.populations_covering(&ty(PUMP)).collect::<Vec<_>>(),
        vec![&"p1", &"p2"]
    );
    assert!(catalog.populations_covering(&ty(TANK)).next().is_none());
    assert!(catalog.populations_covering(&ty(49)).next().is_none());

    let navigation = table(&type_env, true);
    let state_one_extents = RelationshipExtentStore::new(
        &type_env,
        &navigation,
        [extent("composition", true, vec![link()])],
        &bounds(),
        &storage(),
    )
    .expect("first state's composition extent");
    let state_two_extents = RelationshipExtentStore::new(
        &type_env,
        &navigation,
        [extent("housing", false, vec![])],
        &bounds(),
        &storage(),
    )
    .expect("second state's housing extent");
    assert_eq!(
        state_one_extents
            .targets(&"composition", &reference(9, SYS, "s1"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![reference(9, PUMP, "p1")]
    );
    assert_eq!(state_two_extents.state(&"housing"), ExtentState::Incomplete);

    let admitted = closure(&type_env);
    let held = reference(9, PUMP, "p1");
    let absent_sys = reference(9, SYS, "missing-sys");
    let absent_pump = reference(9, PUMP, "missing-pump");
    for (view, completeness) in [(&state_one, [true, false]), (&state_two, [true, true])] {
        let fresh = manifest(
            &type_env,
            rows.iter()
                .zip(completeness)
                .map(|(row, complete)| {
                    PopulationEntry::try_new(
                        *row.population(),
                        row.covered_types().iter().cloned(),
                        complete,
                        &bounds(),
                        &storage(),
                    )
                    .expect("fresh state row")
                })
                .collect(),
            4,
        );
        for reference in [&held, &absent_sys, &absent_pump] {
            assert_eq!(
                admitted.resolve_in_state(reference, &type_env, view),
                admitted.resolve(reference, &type_env, &fresh),
                "state view agrees with fresh manifest for {reference:?}"
            );
        }
    }
    assert_eq!(
        admitted.resolve_in_state(&held, &type_env, &state_one),
        Resolution::Present
    );
    assert_eq!(
        admitted.resolve_in_state(&absent_pump, &type_env, &state_one),
        Resolution::Undecidable
    );
    assert_eq!(
        admitted.resolve_in_state(&absent_pump, &type_env, &state_two),
        Resolution::Dangling
    );
    let other_types = types();
    assert_eq!(
        admitted.resolve_in_state(&absent_sys, &other_types, &state_two),
        Resolution::Undecidable
    );
    assert!(matches!(
        catalog.state_view(["unknown"], &bounds(), &storage()),
        Err(PopulationStateRefusal::UnknownCompletePopulation("unknown"))
    ));
    assert!(matches!(
        catalog.state_view(["p1", "p1"], &bounds(), &storage()),
        Err(PopulationStateRefusal::DuplicateCompletePopulation("p1"))
    ));
}

#[trace("TC-919", "FR-119-AC-26")]
#[test]
fn owned_catalog_keeps_its_validation_environment_without_borrowing_the_outcome() {
    let catalog = {
        let type_env = std::sync::Arc::new(types_with_unrelated());
        let mut source =
            Rows::<&'static str>::new(vec![Ok(Some(row("p1", &[SYS], false))), Ok(None)]);
        let outcome = ClosedPopulationManifest::from_shared_enumerator(
            type_env,
            &mut source,
            4,
            &bounds(),
            &storage(),
        )
        .expect("closed package populations");
        outcome
            .into_catalog(&bounds(), &storage())
            .expect("owned catalog index")
            .expect("normal exhaustion")
    };
    let state = catalog
        .state_view(["p1"], &bounds(), &storage())
        .expect("known completion");
    let admitted = closure(catalog.types());
    let absent = reference(9, SYS, "missing-sys");

    assert_eq!(
        admitted.resolve_in_state(&absent, catalog.types(), &state),
        Resolution::Dangling
    );
    assert_eq!(
        admitted.resolve_in_state(&absent, &types(), &state),
        Resolution::Undecidable,
        "a distinct environment reference cannot use the owned catalog"
    );

    let type_env = std::sync::Arc::new(types_with_unrelated());
    let mut partial_source = Rows::<&'static str>::new(vec![Ok(Some(row("p1", &[SYS], false)))]);
    let partial = ClosedPopulationManifest::from_shared_enumerator(
        type_env,
        &mut partial_source,
        0,
        &bounds(),
        &storage(),
    )
    .expect("row limit records a partial outcome");
    assert!(partial
        .into_catalog(&bounds(), &storage())
        .expect("partial has no catalog")
        .is_none());
}

fn manifest<'t>(
    types: &'t TypeEnvironment,
    rows: Vec<PopulationEntry<&'static str>>,
    limit: usize,
) -> ManifestOutcome<'t, &'static str, &'static str> {
    let mut source = Rows::new(
        rows.into_iter()
            .map(Some)
            .map(Ok)
            .chain([Ok(None)])
            .collect(),
    );
    ClosedPopulationManifest::from_enumerator(types, &mut source, limit, &bounds(), &storage())
        .expect("fixture manifest")
}

#[trace("TC-919", "FR-119-AC-1")]
#[test]
fn table_refuses_duplicate_before_unknown_and_checks_both_end_memberships() {
    let types = types();
    let prior = table(&types, true);
    let before = prior.clone();
    assert_eq!(
        prior.ends(&"housing"),
        Some((end(PUMP, true), end(TANK, true)))
    );
    let duplicate = NavigationRelationshipTable::new(
        &types,
        [
            declaration("a", SYS, PUMP, true),
            declaration("a", UNKNOWN, PUMP, true),
        ],
        &bounds(),
        &storage(),
    );
    assert_eq!(duplicate, Err(TableRefusal::DuplicateRelationshipKey("a")));
    for (source, target, side) in [
        (UNKNOWN, PUMP, EndSide::Source),
        (SYS, UNKNOWN, EndSide::Target),
        (UNKNOWN, UNKNOWN, EndSide::Source),
    ] {
        assert_eq!(
            NavigationRelationshipTable::new(
                &types,
                [declaration("a", source, target, true)],
                &bounds(),
                &storage()
            ),
            Err(TableRefusal::UnknownEndType {
                relationship: "a",
                side,
                object_type: ty(UNKNOWN)
            })
        );
    }
    assert_eq!(prior, before);
}

#[trace("TC-919", "FR-119-AC-2")]
#[test]
fn unknown_relationship_refuses_whole_call_at_its_position() {
    let types = types();
    let table = table(&types, true);
    let prior = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", true, vec![link()])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let before = prior.clone();
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [
                extent("composition", true, vec![link()]),
                extent("pipe", true, vec![]),
            ],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::NotNavigationRelationship {
            relationship: "pipe",
            extent_index: 1
        })
    );
    assert_eq!(prior, before);
}

#[trace("TC-919", "FR-119-AC-3")]
#[test]
fn duplicate_extent_is_local_to_one_constructor_call() {
    let types = types();
    let table = table(&types, true);
    let first = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", true, vec![link()])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let before = first.clone();
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [
                extent("composition", true, vec![link()]),
                extent(
                    "composition",
                    true,
                    vec![(reference(9, TANK, "t1"), reference(9, TANK, "t1"))]
                ),
            ],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::DuplicateExtent {
            relationship: "composition",
            extent_index: 1
        })
    );
    let second = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", false, vec![])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(second.state(&"composition"), ExtentState::Incomplete);
    assert_eq!(first, before);
}

#[trace("TC-919", "FR-119-AC-4")]
#[test]
fn type_mismatch_checks_missing_and_unknown_ends_in_source_order() {
    let types = types();
    let table = table(&types, true);
    for (source_type, target_type, side, actual, declared) in [
        (TANK, PUMP, EndSide::Source, TANK, SYS),
        (SYS, TANK, EndSide::Target, TANK, PUMP),
        (UNKNOWN, PUMP, EndSide::Source, UNKNOWN, SYS),
        (TANK, TANK, EndSide::Source, TANK, SYS),
    ] {
        assert_eq!(
            RelationshipExtentStore::new(
                &types,
                &table,
                [extent(
                    "composition",
                    true,
                    vec![(
                        reference(9, source_type, "missing"),
                        reference(9, target_type, "missing")
                    ),]
                )],
                &bounds(),
                &storage()
            ),
            Err(ExtentRefusal::EndTypeMismatch {
                relationship: "composition",
                extent_index: 0,
                instance_index: 0,
                side,
                actual_type: ty(actual),
                declared_type: ty(declared),
            })
        );
    }
    let missing = reference(9, PUMP, "missing");
    let store = RelationshipExtentStore::new(
        &types,
        &table,
        [extent(
            "composition",
            true,
            vec![(reference(9, SYS, "s1"), missing.clone())],
        )],
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(
        store
            .targets(&"composition", &reference(9, SYS, "s1"))
            .next(),
        Some(&missing)
    );
    let held = closure(&types);
    let closed = manifest(&types, vec![row("Q", &[PUMP], true)], 1);
    assert_eq!(
        held.resolve(&missing, &types, &closed),
        Resolution::Dangling
    );
    let table_types = self::types();
    let store_types = TypeEnvironment::bounded(
        [],
        [ObjectTypeDeclaration::new(ty(PUMP), "Pump", vec![])],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &bounds(),
        &storage(),
    )
    .unwrap();
    let foreign_table = NavigationRelationshipTable::new(
        &table_types,
        [declaration("foreign", SYS, PUMP, true)],
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(
        RelationshipExtentStore::new(
            &store_types,
            &foreign_table,
            [extent("foreign", true, vec![link()])],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::EndTypeMismatch {
            relationship: "foreign",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Source,
            actual_type: ty(SYS),
            declared_type: ty(SYS),
        })
    );
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [extent(
                "composition",
                true,
                vec![link(), (reference(9, TANK, "t"), link().1), link()],
            )],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::EndTypeMismatch {
            relationship: "composition",
            extent_index: 0,
            instance_index: 1,
            side: EndSide::Source,
            actual_type: ty(TANK),
            declared_type: ty(SYS),
        })
    );
}

#[trace("TC-919", "FR-119-AC-5")]
#[test]
fn duplicate_triple_depends_on_end_uniqueness_and_precedes_later_faults() {
    let types = types();
    for (source_unique, target_unique) in
        [(true, false), (false, true), (true, true), (false, false)]
    {
        let table = NavigationRelationshipTable::new(
            &types,
            [NavigationRelationship {
                key: "composition",
                source: end(SYS, source_unique),
                target: end(PUMP, target_unique),
            }],
            &bounds(),
            &storage(),
        )
        .unwrap();
        let result = RelationshipExtentStore::new(
            &types,
            &table,
            [extent(
                "composition",
                true,
                vec![
                    link(),
                    link(),
                    (reference(9, TANK, "t"), reference(9, PUMP, "p")),
                ],
            )],
            &bounds(),
            &storage(),
        );
        if source_unique || target_unique {
            assert_eq!(
                result,
                Err(ExtentRefusal::DuplicateTriple {
                    relationship: "composition",
                    extent_index: 0,
                    instance_index: 1,
                })
            );
        } else {
            // The later type fault proves repeated triples were admitted first.
            assert_eq!(
                result,
                Err(ExtentRefusal::EndTypeMismatch {
                    relationship: "composition",
                    extent_index: 0,
                    instance_index: 2,
                    side: EndSide::Source,
                    actual_type: ty(TANK),
                    declared_type: ty(SYS),
                })
            );
            let store = RelationshipExtentStore::new(
                &types,
                &table,
                [extent("composition", true, vec![link(), link()])],
                &bounds(),
                &storage(),
            )
            .unwrap();
            assert_eq!(store.targets(&"composition", &link().0).count(), 2);
            assert_eq!(store.sources(&"composition", &link().1).count(), 2);
        }
    }
    let table = table(&types, true);
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [
                extent(
                    "composition",
                    true,
                    vec![(reference(9, TANK, "t"), link().1)]
                ),
                extent("composition", true, vec![]),
            ],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::EndTypeMismatch {
            relationship: "composition",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Source,
            actual_type: ty(TANK),
            declared_type: ty(SYS),
        })
    );
}

#[trace("TC-919", "FR-119-AC-6")]
#[test]
fn extent_admission_has_no_count_bound() {
    let types = types();
    let table = table(&types, false);
    for count in [0, 1, 128] {
        let instances = (0..count)
            .map(|n| {
                (
                    reference(9, SYS, "s1"),
                    reference(9, PUMP, &format!("p{n}")),
                )
            })
            .collect();
        let store = RelationshipExtentStore::new(
            &types,
            &table,
            [extent("composition", true, instances)],
            &bounds(),
            &storage(),
        )
        .unwrap();
        assert_eq!(store.state(&"composition"), ExtentState::Complete);
        assert_eq!(
            store
                .targets(&"composition", &reference(9, SYS, "s1"))
                .count(),
            count
        );
    }
}

#[trace("TC-919", "FR-119-AC-7")]
#[test]
fn unlisted_incomplete_and_complete_empty_remain_distinct() {
    let types = types();
    let table = table(&types, true);
    let incomplete = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", false, vec![link()])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(incomplete.state(&"housing"), ExtentState::Unlisted);
    assert!(!incomplete.complete(&"housing"));
    assert!(incomplete.sources(&"housing", &link().1).next().is_none());
    assert_eq!(incomplete.state(&"composition"), ExtentState::Incomplete);
    assert!(!incomplete.complete(&"composition"));
    assert_eq!(incomplete.targets(&"composition", &link().0).count(), 1);
    let complete = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", true, vec![])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    assert_eq!(complete.state(&"composition"), ExtentState::Complete);
    assert!(complete.complete(&"composition"));
    assert!(complete.targets(&"composition", &link().0).next().is_none());
    assert_eq!(complete.state(&"housing"), ExtentState::Unlisted);
}

#[trace("TC-919", "FR-119-AC-8")]
#[test]
fn reads_sort_full_reference_keys_and_retain_adjacent_repeats() {
    let types = types();
    let table = table(&types, false);
    let source = reference(9, SYS, "s1");
    let p1 = reference(9, PUMP, "p1");
    let p2 = reference(9, PUMP, "p2");
    let other_universe = reference(8, PUMP, "p1");
    let other_type = reference(9, SYS, "p1");
    let same_identity_child = reference(9, PUMP, "p1");
    let instances = vec![
        (source.clone(), p2.clone()),
        (source.clone(), p1.clone()),
        (source.clone(), p1.clone()),
        (source.clone(), other_universe.clone()),
        (other_type.clone(), p1.clone()),
        (same_identity_child.clone(), p1.clone()),
    ];
    let t1 = reference(9, TANK, "t1");
    let housing = vec![(p2.clone(), t1.clone()), (p1.clone(), t1.clone())];
    let a = RelationshipExtentStore::new(
        &types,
        &table,
        [
            extent("composition", true, instances.clone()),
            extent("housing", true, housing.clone()),
        ],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let mut reversed = instances;
    reversed.reverse();
    let mut reversed_housing = housing;
    reversed_housing.reverse();
    let b = RelationshipExtentStore::new(
        &types,
        &table,
        [
            extent("housing", true, reversed_housing),
            extent("composition", true, reversed),
        ],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let retained_target = {
        let query = source.clone();
        a.targets(&"composition", &query).next().unwrap()
    };
    assert_eq!(retained_target, &other_universe);
    let retained_source = {
        let query = p1.clone();
        a.sources(&"composition", &query).next().unwrap()
    };
    assert_eq!(retained_source, &other_type);
    let expected = vec![other_universe, p1.clone(), p1.clone(), p2.clone()];
    assert_eq!(
        a.targets(&"composition", &source)
            .cloned()
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        b.targets(&"composition", &source)
            .cloned()
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        a.sources(&"composition", &p1).cloned().collect::<Vec<_>>(),
        vec![
            other_type,
            source.clone(),
            source.clone(),
            same_identity_child
        ]
    );
    assert_eq!(
        a.sources(&"housing", &t1).cloned().collect::<Vec<_>>(),
        vec![p1.clone(), p2.clone()]
    );
    assert_eq!(
        b.sources(&"housing", &t1).cloned().collect::<Vec<_>>(),
        vec![p1.clone(), p2]
    );
    assert_eq!(
        a.targets(&"composition", &reference(8, SYS, "s1")).count(),
        0
    );
    assert_eq!(
        a.targets(&"composition", &reference(9, PUMP, "s1")).count(),
        0
    );
}

#[trace("TC-919", "FR-119-AC-21")]
#[test]
fn positions_are_checked_after_type_and_duplicate_instance_conditions() {
    let types = types();
    let mut relationship = declaration("composition", SYS, PUMP, true);
    relationship.target.ordered = true;
    let table =
        NavigationRelationshipTable::new(&types, [relationship], &bounds(), &storage()).unwrap();
    let source = reference(9, SYS, "s1");
    let target = reference(9, PUMP, "p1");

    let no_position = positioned_extent(
        "composition",
        true,
        vec![RelationshipInstance {
            source: source.clone(),
            target: target.clone(),
            positions: RelationshipPositions::default(),
        }],
    );
    assert_eq!(
        RelationshipExtentStore::new(&types, &table, [no_position], &bounds(), &storage()),
        Err(ExtentRefusal::MissingPosition {
            relationship: "composition",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Target,
        })
    );

    let mismatch = positioned_extent(
        "composition",
        true,
        vec![RelationshipInstance {
            source: reference(9, TANK, "t1"),
            target: target.clone(),
            positions: RelationshipPositions::default(),
        }],
    );
    assert!(matches!(
        RelationshipExtentStore::new(&types, &table, [mismatch], &bounds(), &storage()),
        Err(ExtentRefusal::EndTypeMismatch {
            side: EndSide::Source,
            instance_index: 0,
            ..
        })
    ));

    let repeated = positioned_extent(
        "composition",
        true,
        vec![
            RelationshipInstance {
                source: source.clone(),
                target: target.clone(),
                positions: RelationshipPositions {
                    source: None,
                    target: Some(4),
                },
            },
            RelationshipInstance {
                source: source.clone(),
                target: target.clone(),
                positions: RelationshipPositions {
                    source: None,
                    target: Some(4),
                },
            },
        ],
    );
    assert_eq!(
        RelationshipExtentStore::new(&types, &table, [repeated], &bounds(), &storage()),
        Err(ExtentRefusal::DuplicateTriple {
            relationship: "composition",
            extent_index: 0,
            instance_index: 1,
        })
    );

    let mut single_valued = declaration("composition", SYS, PUMP, true);
    single_valued.source.ordered = true;
    single_valued.source.multi_valued = false;
    let single_table =
        NavigationRelationshipTable::new(&types, [single_valued], &bounds(), &storage()).unwrap();
    let unexpected_single = positioned_extent(
        "composition",
        true,
        vec![RelationshipInstance {
            source: source.clone(),
            target: target.clone(),
            positions: RelationshipPositions {
                source: Some(0),
                target: None,
            },
        }],
    );
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &single_table,
            [unexpected_single],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::UnexpectedPosition {
            relationship: "composition",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Source,
        })
    );

    let unexpected_unordered = positioned_extent(
        "composition",
        true,
        vec![RelationshipInstance {
            source,
            target,
            positions: RelationshipPositions {
                source: Some(0),
                target: Some(1),
            },
        }],
    );
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [unexpected_unordered],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::UnexpectedPosition {
            relationship: "composition",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Source,
        })
    );

    let duplicate_target_position = positioned_extent(
        "composition",
        true,
        vec![
            RelationshipInstance {
                source: reference(9, SYS, "s1"),
                target: reference(9, PUMP, "p1"),
                positions: RelationshipPositions {
                    source: None,
                    target: Some(2),
                },
            },
            RelationshipInstance {
                source: reference(9, SYS, "s1"),
                target: reference(9, PUMP, "p2"),
                positions: RelationshipPositions {
                    source: None,
                    target: Some(2),
                },
            },
        ],
    );
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &table,
            [duplicate_target_position],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::DuplicatePosition {
            relationship: "composition",
            extent_index: 0,
            instance_index: 1,
            side: EndSide::Target,
            earlier_instance_index: 0,
        })
    );

    let duplicate_source_position = positioned_extent(
        "housing",
        true,
        vec![
            RelationshipInstance {
                source: reference(9, PUMP, "p1"),
                target: reference(9, TANK, "t1"),
                positions: RelationshipPositions {
                    source: Some(2),
                    target: None,
                },
            },
            RelationshipInstance {
                source: reference(9, PUMP, "p2"),
                target: reference(9, TANK, "t1"),
                positions: RelationshipPositions {
                    source: Some(2),
                    target: None,
                },
            },
        ],
    );
    let mut housing = declaration("housing", PUMP, TANK, true);
    housing.source.ordered = true;
    let housing_table =
        NavigationRelationshipTable::new(&types, [housing], &bounds(), &storage()).unwrap();
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &housing_table,
            [duplicate_source_position],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::DuplicatePosition {
            relationship: "housing",
            extent_index: 0,
            instance_index: 1,
            side: EndSide::Source,
            earlier_instance_index: 0,
        })
    );

    let missing_source_position = positioned_extent(
        "housing",
        true,
        vec![RelationshipInstance {
            source: reference(9, PUMP, "p1"),
            target: reference(9, TANK, "t1"),
            positions: RelationshipPositions::default(),
        }],
    );
    assert_eq!(
        RelationshipExtentStore::new(
            &types,
            &housing_table,
            [missing_source_position],
            &bounds(),
            &storage()
        ),
        Err(ExtentRefusal::MissingPosition {
            relationship: "housing",
            extent_index: 0,
            instance_index: 0,
            side: EndSide::Source,
        })
    );
}

#[trace("TC-919", "FR-119-AC-22", "FR-119-AC-23")]
#[test]
fn ordered_target_and_source_reads_use_positions_scoped_to_the_opposite_end() {
    let types = types();
    let mut composition = declaration("composition", SYS, PUMP, true);
    composition.target.ordered = true;
    let target_table =
        NavigationRelationshipTable::new(&types, [composition], &bounds(), &storage()).unwrap();
    let s1 = reference(9, SYS, "s1");
    let s2 = reference(9, SYS, "s2");
    let p1 = reference(9, PUMP, "p1");
    let p2 = reference(9, PUMP, "p2");
    let ordered_targets = vec![
        RelationshipInstance {
            source: s1.clone(),
            target: p2.clone(),
            positions: RelationshipPositions {
                source: None,
                target: Some(8),
            },
        },
        RelationshipInstance {
            source: s1.clone(),
            target: p1.clone(),
            positions: RelationshipPositions {
                source: None,
                target: Some(2),
            },
        },
        RelationshipInstance {
            source: s2.clone(),
            target: p2.clone(),
            positions: RelationshipPositions {
                source: None,
                target: Some(2),
            },
        },
    ];
    let target_store = RelationshipExtentStore::new(
        &types,
        &target_table,
        [positioned_extent(
            "composition",
            true,
            ordered_targets.clone(),
        )],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let mut reversed_targets = ordered_targets;
    reversed_targets.reverse();
    let reordered_store = RelationshipExtentStore::new(
        &types,
        &target_table,
        [positioned_extent("composition", true, reversed_targets)],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let target_result = vec![p1.clone(), p2.clone()];
    assert_eq!(
        target_store
            .targets(&"composition", &s1)
            .cloned()
            .collect::<Vec<_>>(),
        target_result
    );
    assert_eq!(
        reordered_store
            .targets(&"composition", &s1)
            .cloned()
            .collect::<Vec<_>>(),
        target_result
    );
    assert_eq!(target_store.targets(&"composition", &s2).next(), Some(&p2));

    let mut housing = declaration("housing", PUMP, TANK, true);
    housing.source.ordered = true;
    let source_table =
        NavigationRelationshipTable::new(&types, [housing], &bounds(), &storage()).unwrap();
    let t1 = reference(9, TANK, "t1");
    let t2 = reference(9, TANK, "t2");
    let ordered_sources = vec![
        RelationshipInstance {
            source: p2.clone(),
            target: t1.clone(),
            positions: RelationshipPositions {
                source: Some(8),
                target: None,
            },
        },
        RelationshipInstance {
            source: p1.clone(),
            target: t1.clone(),
            positions: RelationshipPositions {
                source: Some(2),
                target: None,
            },
        },
        RelationshipInstance {
            source: p2.clone(),
            target: t2,
            positions: RelationshipPositions {
                source: Some(2),
                target: None,
            },
        },
    ];
    let source_store = RelationshipExtentStore::new(
        &types,
        &source_table,
        [positioned_extent("housing", true, ordered_sources.clone())],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let mut reversed_sources = ordered_sources;
    reversed_sources.reverse();
    let reordered_source_store = RelationshipExtentStore::new(
        &types,
        &source_table,
        [positioned_extent("housing", true, reversed_sources)],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let source_result = vec![p1, p2];
    assert_eq!(
        source_store
            .sources(&"housing", &t1)
            .cloned()
            .collect::<Vec<_>>(),
        source_result
    );
    assert_eq!(
        reordered_source_store
            .sources(&"housing", &t1)
            .cloned()
            .collect::<Vec<_>>(),
        source_result
    );
}

#[trace("TC-919", "FR-119-AC-9")]
#[test]
fn held_object_is_present_even_when_manifest_is_partial_or_incomplete() {
    let types = types();
    let different = self::types();
    let held = closure(&types);
    let x = reference(9, PUMP, "p1");
    let partial = manifest(&different, vec![row("Q", &[PUMP], true)], 0);
    assert_eq!(partial.state(), ManifestState::Partial);
    assert_eq!(held.resolve(&x, &types, &partial), Resolution::Present);
    let incomplete = manifest(&types, vec![row("Q", &[PUMP], false)], 1);
    assert_eq!(incomplete.state(), ManifestState::Closed);
    assert_eq!(held.resolve(&x, &types, &incomplete), Resolution::Present);
}

#[trace("TC-919", "FR-119-AC-10")]
#[test]
fn repeated_reads_are_pure_and_float_identity_uses_bits() {
    let types = types();
    let table = table(&types, true);
    let store = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", false, vec![link()])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let before = store.clone();
    let complete_store = RelationshipExtentStore::new(
        &types,
        &table,
        [extent("composition", true, vec![])],
        &bounds(),
        &storage(),
    )
    .unwrap();
    let held = closure(&types);
    let partial = manifest(&types, vec![row("Q", &[SYS], false)], 1);
    let source = reference(9, SYS, "s1");
    let target = reference(9, PUMP, "p1");
    for _ in 0..3 {
        let info = allocation_counter::measure(|| assert!(complete_store.complete(&"composition")));
        assert_eq!(info.count_total, 0, "complete listed");
        for (key, expected) in [
            ("composition", false),
            ("housing", false),
            ("absent", false),
        ] {
            let info = allocation_counter::measure(|| assert_eq!(store.complete(&key), expected));
            assert_eq!(info.count_total, 0, "complete {key}");
        }
        for (key, query, expected) in [
            ("composition", &source, 1),
            ("composition", &reference(9, SYS, "missing"), 0),
            ("housing", &source, 0),
        ] {
            let info = allocation_counter::measure(|| {
                assert_eq!(store.targets(&key, query).count(), expected)
            });
            assert_eq!(info.count_total, 0, "targets {key}");
        }
        for (key, query, expected) in [
            ("composition", &target, 1),
            ("composition", &reference(9, PUMP, "missing"), 0),
            ("housing", &target, 0),
        ] {
            let info = allocation_counter::measure(|| {
                assert_eq!(store.sources(&key, query).count(), expected)
            });
            assert_eq!(info.count_total, 0, "sources {key}");
        }
        let complete_manifest = manifest(&types, vec![row("Q", &[PUMP], true)], 1);
        let different = self::types();
        let foreign_manifest = manifest(&different, vec![row("Q", &[PUMP], true)], 1);
        let missing = reference(9, PUMP, "missing");
        for (outcome, query, expected) in [
            (&partial, &source, Resolution::Present),
            (&complete_manifest, &missing, Resolution::Dangling),
            (&partial, &missing, Resolution::Undecidable),
            (&foreign_manifest, &missing, Resolution::Undecidable),
        ] {
            let info = allocation_counter::measure(|| {
                assert_eq!(held.resolve(query, &types, outcome), expected)
            });
            assert_eq!(info.count_total, 0, "resolve {expected:?}");
            let outcome_before = (*outcome).clone();
            let info = allocation_counter::measure(|| {
                assert_eq!(held.resolve(query, &types, &outcome_before), expected)
            });
            assert_eq!(info.count_total, 0, "resolve cloned {expected:?}");
            assert_eq!(outcome, &outcome_before);
        }
    }
    let control = allocation_counter::measure(|| {
        let copied = store.clone();
        std::hint::black_box(copied);
    });
    assert!(control.count_total > 0);
    assert_eq!(store, before);
}

#[trace("TC-919", "FR-119-AC-12")]
#[test]
fn complete_covering_rows_prove_missing_exact_supertype_and_multi_type_references() {
    let types = types();
    let held = closure(&types);
    let missing = reference(9, PUMP, "missing");
    for covered in [vec![PUMP], vec![SYS], vec![TANK, SYS]] {
        let closed = manifest(&types, vec![row("Q", &covered, true)], 1);
        assert_eq!(
            held.resolve(&missing, &types, &closed),
            Resolution::Dangling
        );
    }
}

#[trace("TC-919", "FR-119-AC-13")]
#[test]
fn missing_object_is_undecidable_without_complete_covering_evidence() {
    let types = types();
    let held = closure(&types);
    let missing = reference(9, PUMP, "missing");
    let partial = manifest(&types, vec![row("Q", &[PUMP], true)], 0);
    let incomplete = manifest(&types, vec![row("Q", &[PUMP], false)], 1);
    let unrelated = manifest(&types, vec![row("Q", &[TANK], true)], 1);
    for outcome in [&partial, &incomplete, &unrelated] {
        assert_eq!(
            held.resolve(&missing, &types, outcome),
            Resolution::Undecidable
        );
    }
    let complete = manifest(&types, vec![row("Q", &[PUMP], true)], 1);
    assert_eq!(
        held.resolve(&missing, &types, &complete),
        Resolution::Dangling
    );
    assert_eq!(
        held.resolve(&reference(9, UNKNOWN, "missing"), &types, &complete),
        Resolution::Undecidable
    );
    let mut unknown = Rows::<&str>::new(vec![
        Ok(Some(row("Q", &[UNKNOWN], true))),
        Ok(None::<PopulationEntry<_>>),
    ]);
    assert_eq!(
        ClosedPopulationManifest::from_enumerator(&types, &mut unknown, 1, &bounds(), &storage()),
        Err(ManifestFailure::UnknownCoveredType {
            population: "Q",
            covered_type: ty(UNKNOWN)
        })
    );
}

#[trace("TC-919", "FR-119-AC-14")]
#[test]
fn any_incomplete_covering_population_prevents_dangling() {
    let types = types();
    let held = closure(&types);
    let x = reference(9, PUMP, "missing");
    for broad in [vec![SYS], vec![TANK, SYS]] {
        let mixed = manifest(
            &types,
            vec![row("exact", &[PUMP], true), row("broad", &broad, false)],
            2,
        );
        assert_eq!(held.resolve(&x, &types, &mixed), Resolution::Undecidable);
        let complete = manifest(
            &types,
            vec![row("exact", &[PUMP], true), row("broad", &broad, true)],
            2,
        );
        assert_eq!(held.resolve(&x, &types, &complete), Resolution::Dangling);
    }
}

#[trace("TC-919", "FR-119-AC-15")]
#[test]
fn population_rows_and_manifest_refusals_preserve_order_and_typed_causes() {
    let types = types();
    assert_eq!(
        PopulationEntry::<&str>::try_new("Q", [], true, &bounds(), &storage()),
        Err(PopulationEntryFailure::EmptyCoveredTypes)
    );
    assert_eq!(
        PopulationEntry::try_new("Q", [ty(SYS), ty(SYS)], true, &bounds(), &storage()),
        Err(PopulationEntryFailure::DuplicateCoveredType(ty(SYS)))
    );
    let ordered = row("Q", &[TANK, SYS, PUMP], true);
    assert_eq!(ordered.covered_types(), &[ty(TANK), ty(SYS), ty(PUMP)]);
    let mut duplicate = Rows::<&str>::new(vec![
        Ok(Some(row("Q", &[SYS], true))),
        Ok(Some(row("Q", &[UNKNOWN], true))),
    ]);
    assert_eq!(
        ClosedPopulationManifest::from_enumerator(&types, &mut duplicate, 2, &bounds(), &storage()),
        Err(ManifestFailure::DuplicatePopulation("Q"))
    );
    let mut unknown = Rows::<&str>::new(vec![Ok(Some(row("Q", &[5, UNKNOWN], true)))]);
    assert_eq!(
        ClosedPopulationManifest::from_enumerator(&types, &mut unknown, 1, &bounds(), &storage()),
        Err(ManifestFailure::UnknownCoveredType {
            population: "Q",
            covered_type: ty(5)
        })
    );
    let closed = manifest(
        &types,
        vec![row("Z", &[SYS], true), row("A", &[TANK], false)],
        2,
    );
    assert_eq!(
        closed
            .rows()
            .map(|entry| *entry.population())
            .collect::<Vec<_>>(),
        vec!["A", "Z"]
    );
    assert_eq!(closed.source_rows(), 2);
    assert_eq!(closed.stop(), None);
}

#[trace("TC-919", "FR-119-AC-16")]
#[test]
fn row_limit_probes_before_validating_duplicate_or_unknown_row() {
    let types = types();
    let held = closure(&types);
    for excess in [row("Q", &[SYS], true), row("X", &[UNKNOWN], true)] {
        let mut source =
            Rows::<&str>::new(vec![Ok(Some(row("Q", &[PUMP], true))), Ok(Some(excess))]);
        let partial = ClosedPopulationManifest::from_enumerator(
            &types,
            &mut source,
            1,
            &bounds(),
            &storage(),
        )
        .unwrap();
        assert_eq!(partial.state(), ManifestState::Partial);
        assert_eq!(partial.source_rows(), 2);
        assert_eq!(partial.partial().unwrap().source_rows(), 2);
        assert_eq!(partial.stop(), Some(&StopReason::RowLimit { limit: 1 }));
        assert_eq!(
            partial
                .rows()
                .map(|entry| *entry.population())
                .collect::<Vec<_>>(),
            vec!["Q"]
        );
        assert_eq!(
            held.resolve(&reference(9, PUMP, "missing"), &types, &partial),
            Resolution::Undecidable
        );
        assert_eq!(
            held.resolve(&reference(9, PUMP, "p1"), &types, &partial),
            Resolution::Present
        );
    }
}

#[trace("TC-919", "FR-119-AC-17")]
#[test]
fn exact_limit_and_zero_limit_check_exhaustion_before_stopping() {
    let types = types();
    let closed = manifest(&types, vec![row("Q", &[SYS], true)], 1);
    assert_eq!(closed.state(), ManifestState::Closed);
    assert_eq!(closed, closed.clone());
    assert_eq!(closed.closed().unwrap().source_rows(), 1);
    let empty = manifest(&types, vec![], 0);
    assert_eq!(empty.state(), ManifestState::Closed);
    assert_eq!(empty.source_rows(), 0);
    let partial = manifest(&types, vec![row("Q", &[SYS], true)], 0);
    assert_eq!(partial.state(), ManifestState::Partial);
    assert_eq!(partial.source_rows(), 1);
    assert_eq!(partial.rows().count(), 0);
    assert_eq!(partial.stop(), Some(&StopReason::RowLimit { limit: 0 }));
}

#[trace("TC-919", "FR-119-AC-18")]
#[test]
fn enumerator_error_keeps_sorted_rows_without_counting_failed_pull() {
    let types = types();
    let held = closure(&types);
    let mut source = Rows::new(vec![
        Ok(Some(row("Z", &[PUMP], true))),
        Ok(Some(row("A", &[TANK], true))),
        Err("source broke"),
    ]);
    let partial =
        ClosedPopulationManifest::from_enumerator(&types, &mut source, 3, &bounds(), &storage())
            .unwrap();
    assert_eq!(partial.state(), ManifestState::Partial);
    assert_eq!(partial.source_rows(), 2);
    assert_eq!(partial.partial().unwrap().source_rows(), 2);
    assert_eq!(
        partial
            .rows()
            .map(|entry| *entry.population())
            .collect::<Vec<_>>(),
        vec!["A", "Z"]
    );
    assert_eq!(
        partial.stop(),
        Some(&StopReason::EnumeratorError("source broke"))
    );
    assert_eq!(
        held.resolve(&reference(9, PUMP, "missing"), &types, &partial),
        Resolution::Undecidable
    );
}

#[trace("TC-919", "FR-119-AC-19")]
#[test]
fn environment_identity_only_matters_for_missing_objects() {
    let types = types();
    let other = self::types();
    let held = closure(&types);
    let closed = manifest(&other, vec![row("Q", &[PUMP], true)], 1);
    assert_eq!(
        held.resolve(&reference(9, PUMP, "missing"), &types, &closed),
        Resolution::Undecidable
    );
    let partial = manifest(&other, vec![row("Q", &[PUMP], true)], 0);
    assert_eq!(
        held.resolve(&reference(9, PUMP, "p1"), &types, &partial),
        Resolution::Present
    );
    assert_ne!(closed, manifest(&types, vec![row("Q", &[PUMP], true)], 1));
}

#[trace("TC-919", "FR-119-AC-20")]
#[test]
fn child_only_population_does_not_cover_parent_reference() {
    let types = types();
    let held = closure(&types);
    let closed = manifest(&types, vec![row("Q", &[PUMP], true)], 1);
    assert_eq!(
        held.resolve(&reference(9, SYS, "missing"), &types, &closed),
        Resolution::Undecidable
    );
    assert_eq!(
        held.resolve(&reference(9, PUMP, "missing"), &types, &closed),
        Resolution::Dangling
    );
}
