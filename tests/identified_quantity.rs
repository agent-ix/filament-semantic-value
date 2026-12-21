// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Conversion::identified_quantity` through the public `quantity` API.
#![allow(
    clippy::disallowed_methods,
    reason = "the fixtures supply checked unit identities without minting them in production"
)]

mod common;
#[path = "common/quantity.rs"]
mod support;

use std::collections::BTreeMap;

use filament_exact::{
    InexactTarget, Integer, NodeKey, Outcome, Quantity, QuantityCarrier, Rational, Refusal,
    RoundingMode, SemanticStop, Stop, UnitDomain, UnitId,
};
use filament_semantic_value::quantity::{
    Conversion, ConvertedValue, HandoffRefusal, QuantityTarget, QuantityUnit, UnitScope, UnitTable,
};
use filament_semantic_value::semantic_node::IdentityRefusal;
use filament_semantic_value::unit::{
    CompoundUnit, DimensionNode, NominalDeclaration, UnitGraph, UnitNode,
};
use ix_trace_rs::trace;
use support::{convert_quantity, ConversionFixture, Fixture, TableFixture, UnitFixture};

fn refused(outcome: Outcome<Conversion>) -> Refusal {
    match outcome {
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(refusal))) => refusal,
        other => panic!("the conversion refuses: {other:?}"),
    }
}

fn int(n: i64) -> Integer {
    Integer::from(n)
}

fn rational(n: i64) -> Rational {
    support::rational_of(int(n), int(1)).unwrap()
}

fn key(n: u8) -> NodeKey {
    common::node(u64::from(n))
}

fn dimension(terms: &[(u8, i64)]) -> DimensionNode {
    let terms = terms
        .iter()
        .map(|(base, e)| (key(*base), int(*e)))
        .collect();
    DimensionNode::checked(terms, NominalDeclaration::default()).unwrap()
}

fn unit(dimension: u8, target: Option<u8>, scale: Rational) -> UnitNode {
    UnitNode::checked(
        key(dimension),
        target.map(key),
        scale,
        rational(0),
        NominalDeclaration::default(),
    )
    .unwrap()
}

const MASS: u8 = 1;
const LENGTH: u8 = 2;
const TIME: u8 = 3;
const ENERGY: u8 = 4;
const KILOGRAM: u8 = 11;
const METRE: u8 = 12;
const SECOND: u8 = 13;
const JOULE: u8 = 14;
const MILLIJOULE: u8 = 15;

/// The compound unit kg m^2 s^-2 as `graph` builds it.
fn si_energy(graph: &UnitGraph) -> CompoundUnit {
    graph
        .compound(&[
            (key(KILOGRAM), int(1)),
            (key(METRE), int(2)),
            (key(SECOND), int(-2)),
        ])
        .unwrap()
}

/// QSpec TC-187 U25's units: joule (root of energy = M L^2 T^-2), the
/// millijoule, and, when `twin` is given, a declared unit of energy under the
/// joule whose key bytes are `twin`.
fn energy_graph() -> UnitGraph {
    let dimensions = BTreeMap::from([
        (key(MASS), dimension(&[])),
        (key(LENGTH), dimension(&[])),
        (key(TIME), dimension(&[])),
        (
            key(ENERGY),
            dimension(&[(MASS, 1), (LENGTH, 2), (TIME, -2)]),
        ),
    ]);
    let units = BTreeMap::from([
        (key(KILOGRAM), unit(MASS, None, rational(1))),
        (key(METRE), unit(LENGTH, None, rational(1))),
        (key(SECOND), unit(TIME, None, rational(1))),
        (key(JOULE), unit(ENERGY, None, rational(1))),
        (
            key(MILLIJOULE),
            unit(
                ENERGY,
                Some(JOULE),
                support::rational_of(int(1), int(1000)).unwrap(),
            ),
        ),
    ]);
    support::graph_from(&dimensions, &units).unwrap()
}

fn declared(table: &UnitTable, node: u8) -> &QuantityUnit {
    table.get(UnitId::Declared(key(node))).unwrap()
}

fn exact(table: &UnitTable, quantity: &Quantity, unit: &QuantityUnit) -> Conversion {
    let Outcome::Completed(conversion) = convert_quantity(
        table.resolve(quantity).unwrap(),
        unit,
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("the conversion completes");
    };
    conversion
}

/// Trace: FR-124-AC-1
#[trace("TC-923", "FR-124-AC-1")]
#[test]
fn an_exact_conversion_hands_over_its_quantity_and_identified_unit() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let joule = Quantity::new(rational(1), UnitId::Declared(key(JOULE)));
    let compound_unit = QuantityUnit::Compound(si_energy(&graph));
    let milli = declared(&table, MILLIJOULE);
    for (target, expected) in [(&compound_unit, 1), (milli, 1000)] {
        let conversion = exact(&table, &joule, target);
        let (quantity, identified) = conversion.handoff().unwrap();
        assert_eq!(quantity.magnitude(), &rational(expected));
        assert_eq!(quantity.unit(), &identified.id());
        assert_eq!(identified.id(), target.unit_id());
        assert_eq!(identified.unit(), conversion.unit());
    }
}

/// Trace: FR-124-AC-2
#[trace("TC-923", "FR-124-AC-2", "FR-128-AC-3")]
#[test]
fn the_handed_over_quantity_resolves_and_converts_on_to_joules() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let joule_id = UnitId::Declared(key(JOULE));
    let start = Quantity::new(rational(1), joule_id.clone());
    let compound = QuantityUnit::Compound(si_energy(&graph));

    let conversion = exact(&table, &start, &compound);
    let (quantity, identified) = conversion.handoff().unwrap();

    let mut scope = UnitScope::new(&table);
    assert_eq!(
        support::form(&mut scope, identified),
        quantity.unit().clone()
    );
    let resolved = scope.resolve(&quantity).unwrap();
    assert_eq!(resolved.unit(), conversion.unit());

    let Outcome::Completed(back) =
        convert_quantity(resolved, declared(&table, JOULE), &QuantityTarget::Exact).unwrap()
    else {
        panic!("the conversion to joules completes");
    };
    let (joules, _) = back.handoff().unwrap();
    assert_eq!(joules.magnitude(), &rational(1));
    assert_eq!(joules.unit(), &joule_id);
}

/// Trace: FR-124-AC-3
#[trace("TC-923", "FR-124-AC-3")]
#[test]
fn a_decimal_or_integer_conversion_is_not_a_quantity() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let joule = Quantity::new(rational(1), UnitId::Declared(key(JOULE)));
    let target = declared(&table, MILLIJOULE);
    let source = table.resolve(&joule).unwrap();
    let decimal = support::decimal(int(0), int(10_000), 0, 0, RoundingMode::Exact);
    for representation in [
        QuantityTarget::Decimal(decimal),
        QuantityTarget::Integer {
            domain: support::interval(int(0), int(10_000)),
            rounding: RoundingMode::Exact,
        },
    ] {
        let Outcome::Completed(conversion) =
            convert_quantity(source, target, &representation).unwrap()
        else {
            panic!("the conversion completes");
        };
        assert_eq!(conversion.handoff(), Err(HandoffRefusal::NotExact));
    }
}

/// A carried target has a distinct exact-placement refusal from an ordinary
/// decimal or integer conversion, and non-exact modes retain loss records.
#[trace("TC-1287", "FR-497-AC-4", "FR-497-AC-5", "FR-497-AC-6")]
#[test]
fn carried_quantity_targets_map_exact_refusals_and_preserve_rounding() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let source_quantity = Quantity::new(rational(1), UnitId::Declared(key(MILLIJOULE)));
    let source = table.resolve(&source_quantity).unwrap();
    let target_unit = declared(&table, JOULE);

    let exact_decimal = support::decimal(int(1), int(2), 2, 2, RoundingMode::Exact);
    let carried_decimal =
        QuantityCarrier::Decimal(support::decimal(int(1), int(2), 2, 2, RoundingMode::Exact));
    let refusal = refused(
        convert_quantity(
            source,
            target_unit,
            &QuantityTarget::Carried(carried_decimal),
        )
        .unwrap(),
    );
    assert!(matches!(
        &refusal,
        Refusal::InexactConversion { target: InexactTarget::Decimal(t) } if **t == exact_decimal
    ));
    assert_eq!(refusal.code(), Some("inexact_conversion"));
    assert_eq!(refusal.cause(), Some("inexact-conversion"));
    let carried_integer = QuantityCarrier::Integer {
        domain: support::interval(int(1), int(2)),
        rounding: RoundingMode::Exact,
    };
    let refusal = refused(
        convert_quantity(
            source,
            target_unit,
            &QuantityTarget::Carried(carried_integer),
        )
        .unwrap(),
    );
    assert!(matches!(
        &refusal,
        Refusal::InexactConversion {
            target: InexactTarget::Integer(t),
        } if **t == support::interval(int(1), int(2))
    ));
    assert_eq!(refusal.code(), Some("inexact_conversion"));
    assert_eq!(refusal.cause(), Some("inexact-conversion"));

    let rounded_decimal = support::decimal(int(-1), int(1), 2, 2, RoundingMode::NearestEven);
    let Outcome::Completed(conversion) = convert_quantity(
        source,
        target_unit,
        &QuantityTarget::Carried(QuantityCarrier::Decimal(rounded_decimal)),
    )
    .unwrap() else {
        panic!("nearest-even carried Decimal placement completes");
    };
    let ConvertedValue::Decimal(result) = conversion.value() else {
        panic!("carried Decimal placement retains a Decimal result");
    };
    assert!(result.loss().is_some());
    assert_eq!(
        result.value().representation().coefficient(),
        &Integer::zero()
    );

    let rounded_integer = support::interval(int(-1), int(1));
    let Outcome::Completed(conversion) = convert_quantity(
        source,
        target_unit,
        &QuantityTarget::Carried(QuantityCarrier::Integer {
            domain: rounded_integer,
            rounding: RoundingMode::NearestEven,
        }),
    )
    .unwrap() else {
        panic!("nearest-even carried Int placement completes");
    };
    let ConvertedValue::Integer { value, placed } = conversion.value() else {
        panic!("carried Int placement retains an Integer result");
    };
    assert!(placed.loss().is_some());
    assert_eq!(value, &Integer::zero());
}

/// Ordinary conversion targets keep their old refusal identity, while carried
/// targets preserve exact-before-membership and rounded-membership ordering.
#[trace("TC-1287", "FR-497-AC-4", "FR-497-AC-5")]
#[test]
fn carried_refusals_precede_membership_without_changing_legacy_targets() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let source_quantity = Quantity::new(rational(1), UnitId::Declared(key(MILLIJOULE)));
    let source = table.resolve(&source_quantity).unwrap();
    let target_unit = declared(&table, JOULE);

    let legacy_decimal = support::decimal(int(1), int(2), 2, 2, RoundingMode::Exact);
    let refusal = refused(
        convert_quantity(
            source,
            target_unit,
            &QuantityTarget::Decimal(support::decimal(int(1), int(2), 2, 2, RoundingMode::Exact)),
        )
        .unwrap(),
    );
    assert!(matches!(
        &refusal,
        Refusal::InexactDecimal { target: InexactTarget::Decimal(t) } if **t == legacy_decimal
    ));
    assert_eq!(refusal.code(), Some("inexact_decimal"));
    let refusal = refused(
        convert_quantity(
            source,
            target_unit,
            &QuantityTarget::Integer {
                domain: support::interval(int(1), int(2)),
                rounding: RoundingMode::Exact,
            },
        )
        .unwrap(),
    );
    assert!(matches!(
        &refusal,
        Refusal::InexactDecimal {
            target: InexactTarget::Integer(t),
        } if **t == support::interval(int(1), int(2))
    ));
    assert_eq!(refusal.code(), Some("inexact_decimal"));

    let exact_outside = support::decimal(int(1), int(2), 2, 2, RoundingMode::Exact);
    assert!(matches!(
        refused(
            convert_quantity(
                source,
                target_unit,
                &QuantityTarget::Carried(QuantityCarrier::Decimal(exact_outside)),
            )
            .unwrap()
        ),
        Refusal::InexactConversion { .. }
    ));

    let rounded_outside = support::decimal(int(1), int(2), 2, 2, RoundingMode::NearestEven);
    assert!(matches!(
        refused(
            convert_quantity(
                source,
                target_unit,
                &QuantityTarget::Carried(QuantityCarrier::Decimal(rounded_outside)),
            )
            .unwrap()
        ),
        Refusal::DecimalOutOfDomain { .. }
    ));

    let rounded_integer_outside = support::interval(int(1), int(2));
    assert!(matches!(
        refused(
            convert_quantity(
                source,
                target_unit,
                &QuantityTarget::Carried(QuantityCarrier::Integer {
                    domain: rounded_integer_outside,
                    rounding: RoundingMode::NearestEven,
                }),
            )
            .unwrap()
        ),
        Refusal::IntegerOutOfDomain { .. }
    ));
}

/// Roots in the cancelling target: enough that its structural encoding exceeds
/// `INPUT_BYTES`.
const ROOTS: u32 = 200;
const INPUT_BYTES: u64 = 4096;

fn small_limits() -> filament_canonical::Limits {
    filament_canonical::Limits::new(INPUT_BYTES)
}

/// A source unit with no terms, and a target of `roots` dimension-cancelling
/// roots: the first half with exponent +1, the second with -1, over distinct dimension
/// nodes that share one base map.
fn cancelling(roots: u32) -> (UnitGraph, CompoundUnit) {
    let base = common::node(3_000_000);
    let id = |tag: u8, n: u32| common::node(u64::from(tag) * 1_000_000 + u64::from(n));
    let mut dimensions = BTreeMap::from([(
        base.clone(),
        DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
    )]);
    let mut units = BTreeMap::new();
    let mut terms = Vec::new();
    for n in 0..roots {
        dimensions.insert(
            id(1, n),
            DimensionNode::checked(vec![(base.clone(), int(1))], NominalDeclaration::default())
                .unwrap(),
        );
        units.insert(
            id(2, n),
            UnitNode::checked(
                id(1, n),
                None,
                rational(1),
                rational(0),
                NominalDeclaration::default(),
            )
            .unwrap(),
        );
        terms.push((id(2, n), int(if n < roots / 2 { 1 } else { -1 })));
    }
    let graph = support::graph_from(&dimensions, &units).unwrap();
    let target = graph.compound(&terms).unwrap();
    (graph, target)
}

/// Trace: FR-124-AC-4
#[trace("TC-923", "FR-124-AC-4", "FR-128-AC-3")]
#[test]
fn an_unidentifiable_target_is_refused_with_the_identity_refusal() {
    let (graph, target) = cancelling(ROOTS);
    let target = QuantityUnit::Compound(target);
    let source_unit = QuantityUnit::Compound(graph.compound(&[]).unwrap());
    assert!(target.has_dimension_of(&source_unit));

    let mut table = support::table_of(&graph);
    let source_id = table.admit(QuantityUnit::Compound(graph.compound(&[]).unwrap()));
    let scope = UnitScope::new(&table);
    let source = Quantity::new(rational(1), source_id);
    let conversion = exact(&table, &source, &target);

    let Ok(Err(refusal @ IdentityRefusal::InputBytes { bound, required })) =
        target.id(small_limits(), &support::bounds(), &support::storage())
    else {
        panic!("the structural term encoding exceeds its input bound");
    };
    assert_eq!(bound, INPUT_BYTES);
    assert!(required > bound);
    assert_eq!(
        target.id(small_limits(), &support::bounds(), &support::storage()),
        Ok(Err(refusal))
    );
    assert_eq!(
        conversion
            .identified_quantity(small_limits(), &support::bounds(), &support::storage())
            .unwrap(),
        Err(HandoffRefusal::Identity(refusal))
    );
    // `identified_quantity` takes `&self` and no scope, so it cannot form a
    // unit; the scope still resolves only what the caller inserted.
    assert_eq!(scope.resolve(&source).unwrap().unit(), &source_unit);
}

/// Trace: FR-124-AC-5
#[trace("TC-923", "FR-124-AC-5", "FR-128-AC-3")]
#[test]
fn a_declared_root_and_a_single_root_compound_keep_distinct_ids() {
    let graph = energy_graph();
    let table = support::table_of(&graph);
    let joule = Quantity::new(rational(1), UnitId::Declared(key(JOULE)));
    let compound = QuantityUnit::Compound(graph.compound(&[(key(JOULE), int(1))]).unwrap());
    let twin = declared(&table, JOULE);

    let (declared_quantity, declared_unit) = exact(&table, &joule, twin).handoff().unwrap();
    let (compound_quantity, compound_unit) = exact(&table, &joule, &compound).handoff().unwrap();
    assert_eq!(declared_unit.id().declared_key(), Some(&key(JOULE)));
    assert_eq!(
        compound_unit.id().compound_terms(),
        Some(&[(key(JOULE), int(1))][..])
    );
    assert_eq!(declared_unit.id().domain(), UnitDomain::Declared);
    assert_eq!(compound_unit.id().domain(), UnitDomain::Compound);
    assert_ne!(declared_unit.id(), compound_unit.id());

    let mut scope = UnitScope::new(&table);
    support::form(&mut scope, compound_unit);
    assert_eq!(scope.resolve(&compound_quantity).unwrap().unit(), &compound);
    assert_ne!(scope.resolve(&compound_quantity).unwrap().unit(), twin);
    assert_eq!(declared_quantity.unit(), &declared_unit.id());
}

/// Trace: FR-124-AC-3
#[trace("TC-923", "FR-124-AC-3")]
#[test]
fn a_non_exact_conversion_into_an_unidentifiable_target_is_not_exact() {
    let (graph, target) = cancelling(ROOTS);
    let target = QuantityUnit::Compound(target);
    let source_unit = QuantityUnit::Compound(graph.compound(&[]).unwrap());
    let mut table = support::table_of(&graph);
    let source_id = table.admit(source_unit);
    let source = Quantity::new(rational(1), source_id);
    let decimal = support::decimal(int(0), int(10), 0, 0, RoundingMode::Exact);
    let Outcome::Completed(conversion) = convert_quantity(
        table.resolve(&source).unwrap(),
        &target,
        &QuantityTarget::Decimal(decimal),
    )
    .unwrap() else {
        panic!("the conversion completes");
    };
    assert!(matches!(
        target.id(small_limits(), &support::bounds(), &support::storage()),
        Ok(Err(_))
    ));
    assert_eq!(
        conversion
            .identified_quantity(small_limits(), &support::bounds(), &support::storage())
            .unwrap(),
        Err(HandoffRefusal::NotExact)
    );
}

fn metre_graph_table() -> UnitTable {
    support::table_of(&energy_graph())
}

fn into_integer(bounds: &filament_exact::Bounds) -> Outcome<Conversion> {
    let table = metre_graph_table();
    let quantity = Quantity::new(rational(2), UnitId::Declared(key(METRE)));
    filament_semantic_value::quantity::convert_quantity(
        table.resolve(&quantity).unwrap(),
        declared(&table, METRE),
        &QuantityTarget::Integer {
            domain: support::interval(int(-2), int(2)),
            rounding: RoundingMode::Exact,
        },
        bounds,
        &support::storage(),
    )
    .unwrap()
}

/// Exact `2 m` into `Int[-2, 2]` completes as the integer `2` with no loss; an
/// occurrence limit of 0 stops with `ValueOccurrences` and returns nothing; a
/// cancelled handle stops with the recorded cause.
#[trace("TC-923", "FR-124-AC-7")]
#[test]
fn an_exact_integer_placement_completes_and_stops_on_a_limit_or_cancellation() {
    let Outcome::Completed(conversion) = into_integer(&support::bounds()) else {
        panic!("the conversion completes");
    };
    assert!(matches!(
        conversion.value(),
        ConvertedValue::Integer { value, .. } if value == &int(2)
    ));
    assert!(conversion.value().loss().is_none());

    let mut limits = support::limits();
    limits.value_occurrences = 0;
    assert!(matches!(
        into_integer(&support::bounds_with(limits)),
        Outcome::Stopped(Stop::ValueLimit {
            limit: filament_exact::LimitKind::ValueOccurrences,
            ..
        })
    ));

    for cause in [
        filament_exact::CancelCause::Requested,
        filament_exact::CancelCause::Deadline,
    ] {
        let cancel = filament_exact::Cancel::new();
        cancel.cancel(cause);
        let mut limits = support::limits();
        limits.value_occurrences = u64::MAX;
        assert!(matches!(
            into_integer(&filament_exact::Bounds::new(limits, cancel)),
            Outcome::Stopped(Stop::Cancelled { cause: seen }) if seen == cause
        ));
    }
}
