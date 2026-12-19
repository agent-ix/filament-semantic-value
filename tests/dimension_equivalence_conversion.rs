// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-134 / TC-931 public graph projection and bounded quantity evaluation.
mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    ComparisonOperator, IllTypedCause, Integer, LimitKind, Needed, NodeKey, Outcome, Quantity,
    Rational, Stop, UnitId,
};
use filament_semantic_value::quantity::{
    self, Conversion, QuantityOperation, QuantityTarget, QuantityUnit, UnitOperation, UnitScope,
    UnitTable,
};
use filament_semantic_value::unit::{
    DimensionEquivalenceCause as Cause, DimensionNode, NominalDeclaration, UnitGraph, UnitNode,
};
use ix_trace_rs::trace;
use std::collections::BTreeMap;
use support::{
    compare_quantity, convert_quantity, evaluate_quantity_unit, result_unit, ConversionFixture,
    Fixture, UnitFixture,
};

fn key(n: u64) -> NodeKey {
    common::node(n)
}
fn rat(n: i64, d: i64) -> Rational {
    support::rational_of(Integer::from(n), Integer::from(d)).unwrap()
}
fn unit(d: u64, target: Option<u64>, n: i64, denominator: i64, offset: i64) -> UnitNode {
    UnitNode::checked(
        key(d),
        target.map(key),
        rat(n, denominator),
        rat(offset, 1),
        NominalDeclaration::default(),
    )
    .unwrap()
}
fn graph() -> UnitGraph {
    support::graph_from(
        &BTreeMap::from([
            (
                key(1),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                key(2),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                key(3),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                key(4),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
        ]),
        &BTreeMap::from([
            (key(11), unit(1, None, 1, 1, 0)),
            (key(12), unit(1, Some(11), 1, 1000, 0)),
            (key(21), unit(2, None, 1, 1, 0)),
            (key(22), unit(2, Some(21), 4, 1, 0)),
            (key(23), unit(2, Some(21), 1, 1, 2)),
            (key(31), unit(3, None, 1, 1, 0)),
            (key(41), unit(4, None, 1, 1, 0)),
        ]),
    )
    .unwrap()
}
fn rows() -> Vec<(NodeKey, NodeKey, Rational)> {
    vec![
        (key(1), key(1), rat(1, 1)),
        (key(2), key(1), rat(1, 4)),
        (key(3), key(1), rat(1, 2)),
    ]
}
fn projected() -> UnitGraph {
    graph().project(&rows()).unwrap()
}
fn q(table: &UnitTable, n: i64, d: i64, id: u64) -> Quantity {
    let id = UnitId::Declared(key(id));
    assert!(table.get(id.clone()).is_some());
    Quantity::new(rat(n, d), id)
}
fn declared(table: &UnitTable, id: u64) -> &QuantityUnit {
    table.get(UnitId::Declared(key(id))).unwrap()
}
fn convert(table: &UnitTable, source: &Quantity, target: u64) -> Outcome<Conversion> {
    convert_quantity(
        table.resolve(source).unwrap(),
        declared(table, target),
        &QuantityTarget::Exact,
    )
    .unwrap()
}
fn exact(outcome: Outcome<Conversion>) -> Conversion {
    let Outcome::Completed(value) = outcome else {
        panic!("conversion completes: {outcome:?}")
    };
    value
}

#[trace("TC-931", "FR-134-AC-1")]
#[test]
fn dimension_equivalence_conversion_validates_rows_in_order_without_mutating_the_graph() {
    let original = graph();
    let snapshot = graph();
    let cases = vec![
        (
            vec![(key(99), key(1), rat(0, 1))],
            key(99),
            Cause::UnknownDimension,
        ),
        (
            vec![(key(1), key(99), rat(1, 1))],
            key(99),
            Cause::UnknownDimension,
        ),
        (
            vec![(key(1), key(1), rat(1, 1)), (key(1), key(1), rat(0, 1))],
            key(1),
            Cause::DuplicateDimension,
        ),
        (
            vec![(key(2), key(1), rat(1, 1))],
            key(1),
            Cause::MissingRepresentative,
        ),
        (
            vec![(key(2), key(2), rat(1, 1)), (key(1), key(2), rat(1, 1))],
            key(2),
            Cause::NonCanonicalRepresentative,
        ),
        (
            vec![(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(0, 1))],
            key(2),
            Cause::NonPositiveScale,
        ),
        (
            vec![(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(-1, 1))],
            key(2),
            Cause::NonPositiveScale,
        ),
        (
            vec![(key(1), key(1), rat(2, 1))],
            key(1),
            Cause::NonIdentityRepresentative,
        ),
    ];
    for (rows, dimension, cause) in cases {
        let failed = original.project(&rows).unwrap_err();
        assert_eq!((failed.dimension, failed.cause), (dimension, cause));
        assert_eq!(original, snapshot);
    }
    assert_eq!(original.project(&[]).unwrap(), original);
    let empty = support::graph_from(
        &BTreeMap::from([(
            key(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]),
        &BTreeMap::new(),
    )
    .unwrap();
    let missing = empty.project(&[(key(1), key(1), rat(1, 1))]).unwrap_err();
    assert_eq!(
        (missing.dimension, missing.cause),
        (key(1), Cause::MissingRoot)
    );
}

#[trace("TC-931", "FR-134-AC-2", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_preserves_exact_scalars_and_nominal_preimages() {
    let original = graph();
    let projected = projected();
    let before = support::table_of(&original);
    let table = support::table_of(&projected);
    for (source, n, d, target, expected) in [
        (21, 1, 1, 11, rat(1, 4)),
        (11, 3, 1, 21, rat(12, 1)),
        (22, 1, 1, 12, rat(1000, 1)),
        (23, 1, 1, 11, rat(3, 4)),
    ] {
        let converted = exact(convert(&table, &q(&table, n, d, source), target));
        let (quantity, identified) = converted.handoff().unwrap();
        assert_eq!(quantity.magnitude(), &expected);
        assert_eq!(quantity.unit(), &UnitId::Declared(key(target)));
        assert_eq!(quantity.unit(), &identified.id());
    }
    for id in [1, 2, 3, 4, 11, 12, 21, 22, 23, 31, 41] {
        assert_eq!(table.nominal_node(&key(id)), before.nominal_node(&key(id)));
    }
    for (unit, old) in projected.units().zip(original.units()) {
        assert_eq!(unit.id(), old.id());
        assert_eq!(unit.dimension_node(), old.dimension_node());
    }
    let same = original
        .project(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap();
    let table = support::table_of(&same);
    assert_eq!(
        exact(convert(&table, &q(&table, 1, 1, 21), 11))
            .handoff()
            .unwrap()
            .0
            .magnitude(),
        &rat(1, 1)
    );
    assert_eq!(projected.project(&rows()).unwrap(), projected);
    assert_eq!(projected.project(&[]).unwrap(), projected);
}

#[trace("TC-931", "FR-134-AC-4", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_compound_products_and_quotients_use_class_roots() {
    let graph = projected();
    let table = support::table_of(&graph);
    let seconds = q(&table, 6, 1, 11);
    let beats = q(&table, 3, 1, 21);
    let equivalent = q(&table, 3, 4, 11);
    let run = |right: &Quantity| {
        evaluate_quantity_unit(QuantityOperation::Divide(
            table.resolve(&seconds).unwrap(),
            table.resolve(right).unwrap(),
        ))
        .unwrap()
    };
    let (Outcome::Completed(actual), unit) = run(&beats) else {
        panic!("quotient completes")
    };
    let (Outcome::Completed(expected), other) = run(&equivalent) else {
        panic!("quotient completes")
    };
    assert_eq!(actual, expected);
    assert_eq!(unit, other);
    assert_eq!(actual.magnitude(), &rat(8, 1));
    assert_eq!(
        unit.unit(),
        &QuantityUnit::Compound(graph.compound(&[]).unwrap())
    );
    let second = declared(&table, 11);
    let beat = declared(&table, 21);
    assert_eq!(
        result_unit(UnitOperation::Multiply, second, beat).unwrap(),
        result_unit(UnitOperation::Multiply, second, second).unwrap()
    );
    let a = q(&table, 2, 1, 11);
    let b = q(&table, 8, 1, 21);
    let power = Integer::from(2_i64);
    assert_eq!(
        evaluate_quantity_unit(QuantityOperation::Power(table.resolve(&a).unwrap(), &power),)
            .unwrap(),
        evaluate_quantity_unit(QuantityOperation::Power(table.resolve(&b).unwrap(), &power),)
            .unwrap()
    );
    let compound = QuantityUnit::Compound(graph.compound(&[(key(11), Integer::one())]).unwrap());
    let source = q(&table, 1, 1, 21);
    let Outcome::Completed(converted) = convert_quantity(
        table.resolve(&source).unwrap(),
        &compound,
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("compound conversion completes")
    };
    let (formed, identified) = converted.handoff().unwrap();
    let mut scope = UnitScope::new(&table);
    support::form(&mut scope, identified);
    let Outcome::Completed(back) = convert_quantity(
        scope.resolve(&formed).unwrap(),
        second,
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("declared conversion completes")
    };
    assert_eq!(back.handoff().unwrap().0.magnitude(), &rat(1, 4));
    assert_ne!(compound.unit_id(), second.unit_id());
}

#[trace("TC-931", "FR-134-AC-5")]
#[test]
fn dimension_equivalence_conversion_preserves_uncharged_typing_refusals() {
    let table = support::table_of(&projected());
    let a = q(&table, 1, 1, 11);
    let b = q(&table, 1, 1, 21);
    let affine = q(&table, 1, 1, 23);
    let unrelated = q(&table, 1, 1, 41);
    for operation in [
        QuantityOperation::Add(table.resolve(&a).unwrap(), table.resolve(&b).unwrap()),
        QuantityOperation::Subtract(table.resolve(&a).unwrap(), table.resolve(&b).unwrap()),
    ] {
        assert_eq!(
            evaluate_quantity_unit(operation).unwrap_err(),
            filament_semantic_value::quantity::QuantityRefusal::IllTyped(
                filament_exact::IllTyped {
                    cause: IllTypedCause::DistinctUnits
                }
            )
        );
    }
    for operator in ComparisonOperator::ALL {
        assert_eq!(
            compare_quantity(
                operator,
                table.resolve(&a).unwrap(),
                table.resolve(&b).unwrap(),
            )
            .unwrap_err()
            .cause,
            IllTypedCause::DistinctUnits
        );
    }
    assert_eq!(
        convert_quantity(
            table.resolve(&unrelated).unwrap(),
            declared(&table, 11),
            &QuantityTarget::Exact,
        )
        .unwrap_err()
        .cause,
        IllTypedCause::IncompatibleDimensions
    );
    assert_eq!(
        evaluate_quantity_unit(QuantityOperation::Multiply(
            table.resolve(&affine).unwrap(),
            table.resolve(&a).unwrap()
        ),)
        .unwrap_err(),
        filament_semantic_value::quantity::QuantityRefusal::IllTyped(filament_exact::IllTyped {
            cause: IllTypedCause::AffineUnitArithmetic
        })
    );
}

fn mixed_graph(base_first: bool, exponent: i64) -> (UnitGraph, u64, u64) {
    let (base, derived) = if base_first { (1, 2) } else { (2, 1) };
    (
        support::graph_from(
            &BTreeMap::from([
                (
                    key(base),
                    DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
                ),
                (
                    key(derived),
                    DimensionNode::checked_derived(
                        vec![(key(base), Integer::from(exponent))],
                        NominalDeclaration::default(),
                    )
                    .unwrap(),
                ),
            ]),
            &BTreeMap::from([
                (key(11), unit(base, None, 1, 1, 0)),
                (key(21), unit(derived, None, 1, 1, 0)),
            ]),
        )
        .unwrap(),
        base,
        derived,
    )
}

#[trace("TC-931", "FR-134-AC-1", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_mixed_classes_preserve_base_maps_and_nominal_admission() {
    for base_first in [true, false] {
        let (graph, base, derived) = mixed_graph(base_first, 1);
        let rows = vec![(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))];
        let before = support::table_of(&graph);
        assert!(!declared(&before, 11)
            .converts_to(
                declared(&before, 21),
                &support::bounds(),
                &support::storage()
            )
            .unwrap());
        let projected = graph.project(&rows).unwrap();
        let table = support::table_of(&projected);
        assert_eq!(
            exact(convert(&table, &q(&table, 3, 1, 11), 21))
                .handoff()
                .unwrap()
                .0
                .magnitude(),
            &rat(3, 1)
        );
        assert_eq!(
            projected
                .dimension(key(derived))
                .unwrap()
                .exponents()
                .collect::<Vec<_>>(),
            vec![(key(base), &Integer::one())]
        );
    }
    let (graph, _, _) = mixed_graph(true, 2);
    let (before, _, _) = mixed_graph(true, 2);
    let failure = graph
        .project(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap_err();
    assert_eq!(failure.cause, Cause::IncompatibleClass);
    assert_eq!(graph, before);
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_equal_map_derived_nodes_require_explicit_membership() {
    let base = DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap();
    let derived = || {
        DimensionNode::checked_derived(
            vec![(key(1), Integer::from(2_i64))],
            NominalDeclaration::default(),
        )
        .unwrap()
    };
    let graph = support::graph_from(
        &BTreeMap::from([(key(1), base), (key(2), derived()), (key(3), derived())]),
        &BTreeMap::from([
            (key(21), unit(2, None, 1, 1, 0)),
            (key(31), unit(3, None, 1, 1, 0)),
        ]),
    )
    .unwrap();
    let table = support::table_of(&graph);
    assert_eq!(
        declared(&table, 21).dimension(),
        declared(&table, 31).dimension()
    );
    let quantity = q(&table, 7, 1, 31);
    assert_eq!(
        convert_quantity(
            table.resolve(&quantity).unwrap(),
            declared(&table, 21),
            &QuantityTarget::Exact,
        )
        .unwrap_err()
        .cause,
        IllTypedCause::IncompatibleDimensions
    );
    let graph = graph
        .project(&[(key(2), key(2), rat(1, 1)), (key(3), key(2), rat(1, 1))])
        .unwrap();
    let table = support::table_of(&graph);
    let (converted, identified) = exact(convert(&table, &quantity, 21)).handoff().unwrap();
    assert_eq!(converted.magnitude(), &rat(7, 1));
    assert_eq!(converted.unit(), &UnitId::Declared(key(21)));
    assert_eq!(converted.unit(), &identified.id());
}

fn derived(terms: Vec<(u64, i64)>) -> DimensionNode {
    DimensionNode::checked_derived(
        terms
            .into_iter()
            .map(|(base, exponent)| (key(base), Integer::from(exponent)))
            .collect(),
        NominalDeclaration::default(),
    )
    .unwrap()
}
fn base_dimension() -> DimensionNode {
    DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap()
}
fn graph_of(dimensions: Vec<(u64, DimensionNode)>, units: Vec<u64>) -> UnitGraph {
    support::graph_from(
        &dimensions.into_iter().map(|(k, d)| (key(k), d)).collect(),
        &units
            .into_iter()
            .map(|d| (key(d * 10 + 1), unit(d, None, 1, 1, 0)))
            .collect(),
    )
    .unwrap()
}

/// Beat 1, Time 2 (1 s = 4 beat), Length 7, Foot 8; unlisted derived Time^2
/// (3), Time^-1 (4), Time * Foot^-1 (5), Beat^2 (9), Beat^-1 (10) and
/// Beat * Length^-1 (12).
fn derived_graph() -> UnitGraph {
    graph_of(
        vec![
            (1, base_dimension()),
            (2, base_dimension()),
            (3, derived(vec![(2, 2)])),
            (4, derived(vec![(2, -1)])),
            (5, derived(vec![(2, 1), (8, -1)])),
            (7, base_dimension()),
            (8, base_dimension()),
            (9, derived(vec![(1, 2)])),
            (10, derived(vec![(1, -1)])),
            (12, derived(vec![(1, 1), (7, -1)])),
        ],
        vec![1, 2, 3, 4, 5, 7, 8, 9, 10, 12],
    )
}
fn base_rows() -> Vec<(NodeKey, NodeKey, Rational)> {
    vec![
        (key(1), key(1), rat(1, 1)),
        (key(2), key(1), rat(4, 1)),
        (key(7), key(7), rat(1, 1)),
        (key(8), key(7), rat(3, 2)),
    ]
}
fn copied(value: &Rational) -> Rational {
    value
        .checked_copy(&support::bounds(), &support::storage())
        .unwrap()
}
fn ratio(left: &Rational, right: &Rational) -> Rational {
    match filament_exact::evaluate_rational_arithmetic(
        filament_exact::RationalArithmetic::Divide(left, right),
        None,
        &support::bounds(),
        &support::storage(),
    ) {
        Outcome::Completed(value) => value,
        other => panic!("the ratio completes: {other:?}"),
    }
}
fn coherence(graph: &UnitGraph, unit: u64) -> Rational {
    copied(graph.unit(key(unit)).unwrap().coherence())
}
fn canonical_scale(graph: &UnitGraph, unit: u64) -> Rational {
    copied(graph.unit(key(unit)).unwrap().canonical().scale())
}

/// Convert 1 of declared unit `from` to the compound of `terms`, then to the
/// declared unit `to`; returns the magnitudes of both steps and the edges
fn pivot(graph: &UnitGraph, from: u64, terms: &[(u64, i64)], to: u64) -> (Rational, Rational, u64) {
    let table = support::table_of(graph);
    let terms: Vec<_> = terms
        .iter()
        .map(|(unit, exponent)| (key(*unit), Integer::from(*exponent)))
        .collect();
    let compound = QuantityUnit::Compound(graph.compound(&terms).unwrap());
    let source = q(&table, 1, 1, from);
    let Outcome::Completed(first) = convert_quantity(
        table.resolve(&source).unwrap(),
        &compound,
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("compound conversion completes")
    };
    let (formed, identified) = first.handoff().unwrap();
    let mut scope = UnitScope::new(&table);
    support::form(&mut scope, identified);
    let Outcome::Completed(second) = convert_quantity(
        scope.resolve(&formed).unwrap(),
        declared(&table, to),
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("declared conversion completes")
    };
    (
        copied(formed.magnitude()),
        copied(second.handoff().unwrap().0.magnitude()),
        u64::try_from(
            graph.unit(key(from)).unwrap().path().len() + graph.unit(key(to)).unwrap().path().len(),
        )
        .unwrap(),
    )
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_derived_root_factor_is_the_product_of_base_class_scales() {
    let projected = derived_graph().project(&base_rows()).unwrap();
    // 1 s = 4 beat, so 1 s2 = 16 beat2 though Time^2 has no membership row.
    assert_eq!(coherence(&projected, 31), rat(16, 1));
    assert_eq!(coherence(&projected, 41), rat(1, 4));
    // Two classes, rational class scale: 4 * (3/2)^-1.
    assert_eq!(coherence(&projected, 51), rat(8, 3));
    for unit in [11, 21, 71, 81, 91, 101, 121] {
        assert_eq!(coherence(&projected, unit), rat(1, 1), "unit {unit}");
    }
    // The factor is not a path edge: derived unit paths are as before.
    let nominal = derived_graph();
    for unit in [31, 41, 51, 91] {
        assert_eq!(
            projected.unit(key(unit)).unwrap().path(),
            nominal.unit(key(unit)).unwrap().path()
        );
    }
    assert_eq!(coherence(&nominal, 31), rat(1, 1));
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_derived_root_factor_applies_at_the_compound_pivot() {
    let graph = derived_graph().project(&base_rows()).unwrap();
    // s2 -> beat2 is 16; per-second -> per-beat is 1/4; s / foot -> beat /
    // length is 8/3; no step charges an edge.
    assert_eq!(
        pivot(&graph, 31, &[(11, 2)], 91),
        (rat(16, 1), rat(16, 1), 0)
    );
    assert_eq!(
        pivot(&graph, 41, &[(11, -1)], 101),
        (rat(1, 4), rat(1, 4), 0)
    );
    assert_eq!(
        pivot(&graph, 51, &[(11, 1), (71, -1)], 121),
        (rat(8, 3), rat(8, 3), 0)
    );
    // The way back divides by the same factor.
    assert_eq!(
        pivot(&graph, 91, &[(11, 2)], 31),
        (rat(1, 1), rat(1, 16), 0)
    );
    // A product of base-rooted operands reaches the derived root: 1 s * 1 s
    // is exactly 1 s2.
    let table = support::table_of(&graph);
    let seconds = q(&table, 1, 1, 21);
    let (Outcome::Completed(product), unit) = evaluate_quantity_unit(QuantityOperation::Multiply(
        table.resolve(&seconds).unwrap(),
        table.resolve(&seconds).unwrap(),
    ))
    .unwrap() else {
        panic!("product completes")
    };
    assert_eq!(product.magnitude(), &rat(16, 1));
    let mut scope = UnitScope::new(&table);
    support::form(&mut scope, unit);
    let Outcome::Completed(back) = convert_quantity(
        scope.resolve(&product).unwrap(),
        declared(&table, 31),
        &QuantityTarget::Exact,
    )
    .unwrap() else {
        panic!("conversion completes")
    };
    assert_eq!(back.handoff().unwrap().0.magnitude(), &rat(1, 1));
    // A squared operand and a derived operand multiply by the factor too.
    let squared = Integer::from(2_i64);
    let (Outcome::Completed(power), _) = evaluate_quantity_unit(QuantityOperation::Power(
        table.resolve(&seconds).unwrap(),
        &squared,
    ))
    .unwrap() else {
        panic!("power completes")
    };
    assert_eq!(power.magnitude(), &rat(16, 1));
    let square = q(&table, 1, 1, 31);
    let (Outcome::Completed(times), _) = evaluate_quantity_unit(QuantityOperation::Multiply(
        table.resolve(&square).unwrap(),
        table.resolve(&q(&table, 1, 1, 91)).unwrap(),
    ))
    .unwrap() else {
        panic!("product completes")
    };
    assert_eq!(times.magnitude(), &rat(16, 1));
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_listed_derived_root_must_agree_with_its_base_roots() {
    // Beat^2 (3) and Time^2 (4) listed as one class: no base member, so the
    // member's scale is its coherent scale over the representative's.
    let graph = graph_of(
        vec![
            (1, base_dimension()),
            (2, base_dimension()),
            (3, derived(vec![(1, 2)])),
            (4, derived(vec![(2, 2)])),
        ],
        vec![1, 2, 3, 4],
    );
    let rows = |scale: i64| {
        vec![
            (key(1), key(1), rat(1, 1)),
            (key(2), key(1), rat(4, 1)),
            (key(3), key(3), rat(1, 1)),
            (key(4), key(3), rat(scale, 1)),
        ]
    };
    let admitted = graph.project(&rows(16)).unwrap();
    assert_eq!(canonical_scale(&admitted, 41), rat(16, 1));
    assert_eq!(coherence(&admitted, 41), rat(1, 1));
    let refusal = graph.project(&rows(4)).unwrap_err();
    assert_eq!(refusal.dimension, key(4));
    assert_eq!(refusal.cause, Cause::IncompatibleClass);
    // A malformed base row after the derived rows is still reported first.
    let mut malformed = rows(4);
    let (dimension, representative, _) = malformed.remove(1);
    malformed.push((dimension, representative, rat(0, 1)));
    assert_eq!(
        graph.project(&malformed).unwrap_err().cause,
        Cause::NonPositiveScale
    );
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_derived_representative_must_agree_with_its_base_members() {
    // Dur = R::Time, F::Time and R::Time in one class, 1 R::s = 1000 F::ms,
    // in both key orders of the derived member against the base members.
    for (d, f, r) in [(1_u64, 2_u64, 3_u64), (2, 1, 3)] {
        let graph = graph_of(
            vec![
                (d, derived(vec![(r, 1)])),
                (f, base_dimension()),
                (r, base_dimension()),
            ],
            vec![d, f, r],
        );
        let rep = d.min(f);
        let rows = |dur: i64, ms: (i64, i64), sec: i64| {
            let mut rows = vec![(key(r), key(rep), rat(sec, 1))];
            rows.push((key(rep), key(rep), rat(1, 1)));
            for (dimension, scale) in [(d, rat(dur, 1)), (f, rat(ms.0, ms.1))] {
                if dimension != rep {
                    rows.push((key(dimension), key(rep), scale));
                }
            }
            rows
        };
        // Coherent: 1 dsec = 1 R::s = 1000 F::ms.
        let coherent = if rep == d {
            rows(1, (1, 1000), 1)
        } else {
            rows(1000, (1, 1), 1000)
        };
        let projected = graph.project(&coherent).unwrap();
        let scale = |dimension: u64| canonical_scale(&projected, dimension * 10 + 1);
        assert_eq!(ratio(&scale(d), &scale(r)), rat(1, 1));
        assert_eq!(ratio(&scale(f), &scale(d)), rat(1, 1000));
        // Incoherent: 1 dsec = 1 F::ms while 1 R::s = 1000 F::ms.
        let incoherent = rows(1, (1, 1), 1000);
        let refusal = graph.project(&incoherent).unwrap_err();
        assert_eq!(refusal.dimension, key(d), "order {d}{f}{r}");
        assert_eq!(refusal.cause, Cause::IncompatibleClass);
    }
}

fn edge_conversion(
    table: &UnitTable,
    source: &Quantity,
    target: u64,
    edge_limit: u64,
) -> Outcome<Conversion> {
    let mut limits = support::limits();
    limits.unit_edges = edge_limit;
    quantity::convert_quantity(
        table.resolve(source).unwrap(),
        declared(table, target),
        &QuantityTarget::Exact,
        &support::bounds_with(limits),
        &support::storage(),
    )
    .unwrap()
}

/// The fewest unit edges under which the conversion completes; the stop one
/// below it names the exact count the traversal needed.
fn edges_traversed(table: &UnitTable, source: &Quantity, target: u64) -> u64 {
    let least = (0..16)
        .find(|limit| {
            matches!(
                edge_conversion(table, source, target, *limit),
                Outcome::Completed(_)
            )
        })
        .expect("the conversion completes within sixteen edges");
    if least > 0 {
        let Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            bound,
            needed,
        }) = edge_conversion(table, source, target, least - 1)
        else {
            panic!("one edge fewer stops on the unit-edge bound");
        };
        assert_eq!((bound, needed), (least - 1, Needed::Exact(least)));
    }
    least
}

/// A root-to-representative conversion traverses one identification edge, two
/// nonrepresentative roots traverse two, and an ordinary-edge chain adds its
/// own edges to the identification edge, even when the factor is one.
#[trace("TC-931", "FR-134-AC-3")]
#[test]
fn identification_edges_are_counted_with_the_ordinary_edges() {
    let table = support::table_of(&projected());
    assert_eq!(edges_traversed(&table, &q(&table, 1, 1, 21), 11), 1);
    assert_eq!(edges_traversed(&table, &q(&table, 1, 1, 11), 21), 1);
    assert_eq!(edges_traversed(&table, &q(&table, 1, 1, 21), 31), 2);
    assert_eq!(edges_traversed(&table, &q(&table, 1, 1, 22), 12), 3);

    let unit_factor = graph()
        .project(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap();
    let same = support::table_of(&unit_factor);
    assert_eq!(
        edges_traversed(&same, &q(&same, 1, 1, 21), 11),
        1,
        "a factor of one still traverses the identification edge"
    );
    assert!(matches!(
        edge_conversion(&same, &q(&same, 1, 1, 21), 11, 0),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            ..
        })
    ));
}

/// Tight unit-edge, integer-bit and occurrence limits and a cancelled handle
/// stop with the kernel `Stop`; an ordinary conversion under an empty overlay
/// keeps its value.
#[trace("TC-931", "FR-134-AC-6")]
#[test]
fn tight_limits_and_cancellation_stop_an_equivalence_conversion() {
    let table = support::table_of(&projected());
    let start = q(&table, 3, 1, 22);
    let with = |limits: filament_exact::ValueLimits| {
        quantity::convert_quantity(
            table.resolve(&start).unwrap(),
            declared(&table, 12),
            &QuantityTarget::Exact,
            &support::bounds_with(limits),
            &support::storage(),
        )
        .unwrap()
    };
    let stop_kind = |outcome: Outcome<Conversion>| match outcome {
        Outcome::Stopped(Stop::ValueLimit { limit, .. }) => limit,
        other => panic!("a tight limit stops the conversion: {other:?}"),
    };
    let mut edges = support::limits();
    edges.unit_edges = 0;
    assert_eq!(stop_kind(with(edges)), LimitKind::UnitEdges);
    let mut bits = support::limits();
    bits.integer_bits = 1;
    assert_eq!(stop_kind(with(bits)), LimitKind::IntegerBits);
    let mut occurrences = support::limits();
    occurrences.value_occurrences = 0;
    assert_eq!(stop_kind(with(occurrences)), LimitKind::ValueOccurrences);

    let cancel = filament_exact::Cancel::new();
    cancel.cancel(filament_exact::CancelCause::Requested);
    let cancelled = quantity::convert_quantity(
        table.resolve(&start).unwrap(),
        declared(&table, 12),
        &QuantityTarget::Exact,
        &filament_exact::Bounds::new(support::limits(), cancel),
        &support::storage(),
    )
    .unwrap();
    assert!(matches!(
        cancelled,
        Outcome::Stopped(Stop::Cancelled {
            cause: filament_exact::CancelCause::Requested
        })
    ));

    let plain = support::table_of(&graph());
    assert_eq!(
        exact(convert(&plain, &q(&plain, 1, 1, 12), 11))
            .handoff()
            .unwrap()
            .0
            .magnitude(),
        &rat(1, 1000)
    );
}
