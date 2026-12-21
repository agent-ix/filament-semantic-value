// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded copies of declarations and unit tables, and the environment
//! extension built on them.

mod common;

use std::collections::BTreeMap;

use filament_exact::{
    CancelCause, Integer, NodeKey, PhysicalStop, Presence, Rational, Stop, StorageBudget, ValueType,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, DeclarationCause, EnvironmentError, EnvironmentFailure,
    FieldDeclaration, FieldRef, ObjectTypeDeclaration, TypeEnvironment, TypeEnvironmentLimits,
    UnionMemberDeclaration,
};
use filament_semantic_value::quantity::{IdentifiedUnit, UnitTable};
use filament_semantic_value::semantic_node::IDENTITY_LIMITS;
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
use ix_trace_rs::trace;

fn rat(numerator: i64, denominator: i64) -> Rational {
    Rational::from_parts(
        &Integer::from(numerator),
        &Integer::from(denominator),
        &common::bounds(),
        &common::storage(),
    )
    .expect("fixture rational")
}

fn unit_node(target: Option<u64>, scale: i64) -> UnitNode {
    UnitNode::checked(
        common::node(1),
        target.map(common::node),
        rat(scale, 1),
        rat(0, 1),
        NominalDeclaration::default(),
    )
    .expect("fixture unit node")
}

fn table(second: bool) -> UnitTable {
    scaled_table(second, 1000)
}

fn scaled_table(second: bool, scale: i64) -> UnitTable {
    let dimensions = BTreeMap::from([(
        common::node(1),
        DimensionNode::checked(vec![], NominalDeclaration::default()).expect("fixture dimension"),
    )]);
    let mut units = BTreeMap::from([(common::node(11), unit_node(None, 1))]);
    if second {
        units.insert(common::node(12), unit_node(Some(11), scale));
    }
    let graph =
        UnitGraph::from_checked_nodes(&dimensions, &units, &common::bounds(), &common::storage())
            .expect("fixture graph");
    UnitTable::declared(&graph, &common::bounds(), &common::storage()).expect("fixture table")
}

fn record(n: u64) -> CompositeDeclaration {
    CompositeDeclaration::new(
        common::node(n),
        format!("Record{n}"),
        CompositeShape::Record(vec![
            FieldDeclaration::new("left", ValueType::Integer, Presence::Required),
            FieldDeclaration::new(
                "right",
                common::option(ValueType::String),
                Presence::Optional,
            ),
        ]),
    )
}

fn union(n: u64) -> CompositeDeclaration {
    CompositeDeclaration::new(
        common::node(n),
        format!("Union{n}"),
        CompositeShape::Union(vec![
            UnionMemberDeclaration::resolved(common::identifier("Empty"), vec![]),
            UnionMemberDeclaration::resolved(
                common::identifier("Pair"),
                vec![ValueType::Integer, ValueType::String],
            ),
        ]),
    )
}

fn tuple(n: u64, supertypes: Vec<NodeKey>) -> CompositeDeclaration {
    CompositeDeclaration::new(
        common::node(n),
        format!("Tuple{n}"),
        CompositeShape::Tuple(vec![
            ValueType::Boolean,
            ValueType::Composite(common::node(1)),
        ]),
    )
    .with_supertypes(supertypes)
}

fn object(n: u64, supertype: Option<u64>) -> ObjectTypeDeclaration {
    let mut field = FieldDeclaration::new("name", ValueType::String, Presence::Required);
    if let Some(parent) = supertype {
        field = field.with_redefines(FieldRef::new(common::effective(parent), "name"));
    }
    ObjectTypeDeclaration::new(common::effective(n), format!("Object{n}"), vec![field])
        .with_supertypes(supertype.map(common::effective).into_iter().collect())
}

fn base() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [record(1), union(2)],
        [object(100, None)],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("fixture environment")
    .with_units(table(false))
}

#[trace("FR-137-AC-4")]
#[test]
fn a_checked_copy_equals_its_source() {
    let (bounds, storage) = (common::bounds(), common::storage());
    for declaration in [record(1), union(2), tuple(3, vec![common::node(1)])] {
        let copy = declaration.checked_copy(&bounds, &storage).unwrap();
        assert_eq!(copy, declaration);
        assert_eq!(copy.key(), declaration.key());
    }
    let object = object(101, Some(100));
    assert_eq!(object.checked_copy(&bounds, &storage).unwrap(), object);
    let field = FieldDeclaration::new("f", ValueType::Integer, Presence::Optional)
        .with_redefines(FieldRef::new(common::effective(100), "f"));
    assert_eq!(field.checked_copy(&bounds, &storage).unwrap(), field);
    let member = UnionMemberDeclaration::resolved(common::identifier("M"), vec![ValueType::Bytes]);
    assert_eq!(member.checked_copy(&bounds, &storage).unwrap(), member);
    let units = table(true);
    assert_eq!(units.checked_copy(&bounds, &storage).unwrap(), units);
    for id in units.ids() {
        let unit = units.get(id).unwrap();
        assert_eq!(&unit.checked_copy(&bounds, &storage).unwrap(), unit);
    }
    let key = common::node(1);
    let node = units.nominal_node(&key).unwrap();
    assert_eq!(&node.checked_copy(&bounds, &storage).unwrap(), node);
    assert_eq!(storage.live(), 0);
}

/// Sweep the storage bound upward: every refusal is a workspace limit
/// that leaves nothing leased, and the bound that finally admits the copy
/// reproduces its source.
fn denied_until_it_fits<T: PartialEq + std::fmt::Debug>(
    copy: impl Fn(&StorageBudget) -> Result<T, Stop>,
    source: &T,
) {
    let mut denied = 0;
    for bound in 0..1 << 14 {
        let storage = common::storage_of(bound);
        match copy(&storage) {
            Ok(copied) => {
                assert!(denied > 0, "some bound below the need denied the copy");
                assert_eq!(&copied, source);
                assert_eq!(storage.live(), 0);
                return;
            }
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. })) => denied += 1,
            Err(other) => panic!("expected a workspace limit, got {other:?}"),
        }
        assert_eq!(storage.live(), 0, "a denial retains no bytes");
    }
    panic!("no bound up to 16 KiB admitted the copy");
}

#[trace("FR-137-AC-4")]
#[test]
fn storage_denial_retains_no_bytes() {
    let bounds = common::bounds();
    let declaration = record(1);
    denied_until_it_fits(|s| declaration.checked_copy(&bounds, s), &declaration);
    let declaration = union(2);
    denied_until_it_fits(|s| declaration.checked_copy(&bounds, s), &declaration);
    let declaration = object(101, Some(100));
    denied_until_it_fits(|s| declaration.checked_copy(&bounds, s), &declaration);
    let units = table(true);
    denied_until_it_fits(|s| units.checked_copy(&bounds, s), &units);
}

#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_handle_is_the_observed_cause() {
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = filament_exact::Cancel::new();
        cancel.cancel(cause);
        let bounds = common::bounds_with(&cancel);
        let storage = common::storage();
        let stopped = Stop::Cancelled { cause };
        assert_eq!(
            record(1).checked_copy(&bounds, &storage).unwrap_err(),
            stopped
        );
        assert_eq!(
            object(100, None)
                .checked_copy(&bounds, &storage)
                .unwrap_err(),
            stopped
        );
        assert_eq!(
            table(true).checked_copy(&bounds, &storage).unwrap_err(),
            stopped
        );
        let environment = base();
        let error = environment
            .extended(
                [],
                [],
                UnitTable::default(),
                TypeEnvironmentLimits::default(),
                &bounds,
                &storage,
            )
            .unwrap_err();
        assert!(matches!(error, EnvironmentError::Stopped(stop) if stop == stopped));
        assert_eq!(storage.live(), 0);
    }
}

#[trace("FR-137-AC-4")]
#[test]
fn extended_admits_what_bounded_admits_on_the_union() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let extended = base()
        .extended(
            [tuple(3, vec![])],
            [object(101, Some(100))],
            table(true),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .unwrap();
    let whole = TypeEnvironment::bounded(
        [record(1), union(2), tuple(3, vec![])],
        [object(100, None), object(101, Some(100))],
        TypeEnvironmentLimits::default(),
        &bounds,
        &storage,
    )
    .unwrap()
    .with_units(table(true));
    assert_eq!(extended, whole);
    assert!(extended
        .conforms(
            &common::effective(101),
            &common::effective(100),
            &bounds,
            &storage
        )
        .unwrap());
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-4")]
#[test]
fn extended_refuses_what_bounded_refuses_and_leaves_the_base_unchanged() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let environment = base();
    let error = environment
        .extended(
            [record(1)],
            [],
            UnitTable::default(),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))
            if matches!(refusal.cause, DeclarationCause::DuplicateKey)
    ));
    assert_eq!(environment, base());
}

/// The smallest storage bound under which `run` completes; every smaller
/// bound probed on the way is a workspace-limit stop that retains nothing.
fn admitting_bound<T>(run: impl Fn(&StorageBudget) -> Result<T, Stop>) -> u64 {
    let denied = |bound: u64| {
        let storage = common::storage_of(bound);
        let result = run(&storage);
        assert_eq!(storage.live(), 0, "bound {bound} retains no bytes");
        match result {
            Ok(_) => false,
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. })) => true,
            Err(other) => panic!("expected a workspace limit, got {other:?}"),
        }
    };
    let (mut low, mut high) = (0, 1_u64 << 24);
    assert!(!denied(high), "the operation fits 16 MiB");
    while low < high {
        let middle = low + (high - low) / 2;
        if denied(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// The kernel stop of a stopped admission; any other failure is a test failure.
fn stopped<T>(admission: Result<T, EnvironmentError>) -> Result<T, Stop> {
    admission.map_err(|error| match error {
        EnvironmentError::Stopped(stop) => stop,
        other => panic!("expected a stop, got {other:?}"),
    })
}

fn heavy_record(n: u64) -> CompositeDeclaration {
    CompositeDeclaration::new(
        common::node(n),
        "n".repeat(2000),
        CompositeShape::Record(vec![FieldDeclaration::new(
            "f",
            ValueType::Integer,
            Presence::Required,
        )]),
    )
}

#[trace("FR-137-AC-4")]
#[test]
fn extended_holds_every_copied_declaration_at_once() {
    const COUNT: u64 = 32;
    let (bounds, limits) = (common::bounds(), TypeEnvironmentLimits::default());
    let base = TypeEnvironment::bounded(
        (1..=COUNT).map(heavy_record),
        [],
        limits,
        &bounds,
        &common::storage(),
    )
    .unwrap();
    let single = heavy_record(1);
    let one = admitting_bound(|s| single.checked_copy(&bounds, s));
    let all = admitting_bound(|s| {
        stopped(base.extended([], [], UnitTable::default(), limits, &bounds, s))
    });
    assert!(
        all >= COUNT * 2000,
        "the bound {all} covers the {COUNT} copied names held together, not one copy's {one}"
    );
}

#[trace("FR-137-AC-4")]
#[test]
fn extended_reserves_the_units_it_merges() {
    let (bounds, limits) = (common::bounds(), TypeEnvironmentLimits::default());
    let base = base();
    let without = admitting_bound(|s| {
        stopped(base.extended([], [], UnitTable::default(), limits, &bounds, s))
    });
    let with = admitting_bound(|s| {
        stopped(base.extended([], [], scaled_table(true, 1000), limits, &bounds, s))
    });
    assert!(
        with > without,
        "merging a new unit left the bound at {without} instead of raising it ({with})"
    );
}

#[trace("FR-137-AC-4")]
#[test]
fn extended_keeps_an_equal_unit_and_refuses_a_differing_one() {
    let (bounds, storage, limits) = (
        common::bounds(),
        common::storage(),
        TypeEnvironmentLimits::default(),
    );
    let base = base().with_units(table(true));
    let same = base
        .extended([], [], table(true), limits, &bounds, &storage)
        .unwrap();
    assert_eq!(same, base);
    let error = base
        .extended([], [], scaled_table(true, 2000), limits, &bounds, &storage)
        .unwrap_err();
    assert!(matches!(
        error,
        EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))
            if matches!(refusal.cause, DeclarationCause::DuplicateKey)
                && refusal.declaration == "unit table"
    ));
    assert_eq!(storage.live(), 0);
}

fn identified_units() -> Vec<IdentifiedUnit> {
    let (bounds, storage) = (common::bounds(), common::storage());
    let units = table(true);
    units
        .ids()
        .map(|id| {
            let unit = units
                .get(id)
                .unwrap()
                .checked_copy(&bounds, &storage)
                .unwrap();
            IdentifiedUnit::new(unit, IDENTITY_LIMITS, &bounds, &storage)
                .unwrap()
                .expect("fixture unit identifies")
        })
        .collect()
}

#[trace("FR-137-AC-4")]
#[test]
fn an_identified_unit_copy_equals_its_source() {
    let (bounds, storage) = (common::bounds(), common::storage());
    for unit in identified_units() {
        let copy = unit.checked_copy(&bounds, &storage).unwrap();
        assert_eq!(copy, unit);
        assert_eq!(copy.id(), unit.id());
    }
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-4")]
#[test]
fn an_identified_unit_copy_denied_retains_no_bytes() {
    let bounds = common::bounds();
    for unit in identified_units() {
        denied_until_it_fits(|s| unit.checked_copy(&bounds, s), &unit);
    }
}

#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_identified_unit_copy_is_the_observed_cause() {
    let cancel = filament_exact::Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let bounds = common::bounds_with(&cancel);
    let storage = common::storage();
    for unit in identified_units() {
        assert_eq!(
            unit.checked_copy(&bounds, &storage).unwrap_err(),
            Stop::Cancelled {
                cause: CancelCause::Requested
            }
        );
    }
    assert_eq!(storage.live(), 0);
}

fn rich_environment() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [record(1), union(2), tuple(3, vec![common::node(1)])],
        [object(100, None), object(101, Some(100))],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("fixture environment")
    .with_units(table(true))
}

#[trace("FR-137-AC-4")]
#[test]
fn an_environment_copy_equals_its_source_and_answers_alike() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let source = rich_environment();
    let copy = source.checked_copy(&bounds, &storage).unwrap();
    assert_eq!(copy, source);
    assert!(copy
        .conforms(
            &common::effective(101),
            &common::effective(100),
            &bounds,
            &storage
        )
        .unwrap());
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-4")]
#[test]
fn an_environment_copy_denied_retains_no_bytes() {
    let bounds = common::bounds();
    let source = rich_environment();
    denied_until_it_fits(|s| source.checked_copy(&bounds, s), &source);
}

#[trace("FR-137-AC-4")]
#[test]
fn an_environment_copy_holds_every_declaration_at_once() {
    const COUNT: u64 = 32;
    let bounds = common::bounds();
    let source = TypeEnvironment::bounded(
        (1..=COUNT).map(heavy_record),
        [],
        TypeEnvironmentLimits::default(),
        &bounds,
        &common::storage(),
    )
    .unwrap();
    let all = admitting_bound(|s| source.checked_copy(&bounds, s));
    assert!(
        all >= COUNT * 2000,
        "the bound {all} covers the {COUNT} copied names held together"
    );
}

#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_environment_copy_is_the_observed_cause() {
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = filament_exact::Cancel::new();
        cancel.cancel(cause);
        let bounds = common::bounds_with(&cancel);
        let storage = common::storage();
        assert_eq!(
            rich_environment()
                .checked_copy(&bounds, &storage)
                .unwrap_err(),
            Stop::Cancelled { cause }
        );
        assert_eq!(storage.live(), 0);
    }
}

#[trace("FR-137-AC-4")]
#[test]
fn copying_all_units_holds_every_copy_at_once() {
    const COUNT: usize = 16;
    let bounds = common::bounds();
    let unit = identified_units().remove(0);
    let one = admitting_bound(|s| {
        IdentifiedUnit::checked_copy_all(std::slice::from_ref(&unit), &bounds, s)
    });
    let units: Vec<IdentifiedUnit> = (0..COUNT)
        .map(|_| unit.checked_copy(&bounds, &common::storage()).unwrap())
        .collect();
    let all = admitting_bound(|s| IdentifiedUnit::checked_copy_all(&units, &bounds, s));
    assert!(
        all >= COUNT as u64 * one,
        "the bound {all} for {COUNT} units covers {COUNT} single-unit bounds of {one}"
    );
    let storage = common::storage();
    assert_eq!(
        IdentifiedUnit::checked_copy_all(&units, &bounds, &storage).unwrap(),
        units
    );
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_copy_of_all_units_is_the_observed_cause() {
    let cancel = filament_exact::Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let bounds = common::bounds_with(&cancel);
    let storage = common::storage();
    let units = identified_units();
    assert_eq!(
        IdentifiedUnit::checked_copy_all(&units, &bounds, &storage).unwrap_err(),
        Stop::Cancelled {
            cause: CancelCause::Deadline
        }
    );
    assert_eq!(storage.live(), 0);
}
