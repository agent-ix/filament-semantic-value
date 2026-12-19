// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-134 / TC-931 public graph projection and Cursor quantity evaluation.
mod common;

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, DenialRecord, EventKind, PreflightStop, SelectedAccount,
};
use filament_exact::{
    copy_rational_v2_schedule, rational_arithmetic_unretained_v2_grants,
    rational_to_decimal_unretained_v2_with_funding, rational_to_integer_v2_with_funding,
    ComparisonOperator, DecimalType, DecimalV2Error, IllTyped, IllTypedCause, Integer,
    IntegerInterval, LimitKind, NodeKey, Outcome, Quantity, Rational, RationalArithmetic,
    RationalArithmeticV2Error, RationalV2Error, RoundingMode, ScalarLimits, UnitId,
    ValueFundingRequest,
};
use filament_semantic_value::quantity::{
    compare_quantity, convert_quantity, evaluate_quantity_unit, result_unit, Conversion,
    IdentifiedUnit, QuantityOperation, QuantityRefusal, QuantityTarget, QuantityUnit,
    UnitOperation, UnitQuantity, UnitScope, UnitTable,
};
use filament_semantic_value::unit::{
    DimensionEquivalenceCause as Cause, DimensionNode, NominalDeclaration, UnitGraph, UnitNode,
};
use filament_semantic_value::{
    accounting::GrantStop,
    declaration::{CheckedExactError, CheckedValueError},
};
use ix_trace_rs::trace;
use std::collections::BTreeMap;

fn key(n: u64) -> NodeKey {
    common::node(n)
}
fn rat(n: i64, d: i64) -> Rational {
    Rational::new(Integer::from(n), Integer::from(d)).unwrap()
}
fn limits() -> ScalarLimits {
    ScalarLimits {
        integer_bits: 1024,
        decimal_digits: 1024,
        scale_expansion: 1024,
        text_input_bytes: 1024,
        text_scalars: 1024,
        normalized_scalars: 1024,
        unit_edges: 1024,
        value_occurrences: 1024,
        work_units: 1_000_000,
        result_units: 1024,
        projection_bytes: 0,
    }
}
fn account() -> SelectedAccount {
    account_with_limits(limits())
}

fn account_with_limits(limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, common::construction_event(0)).unwrap()
}

fn convert_value(
    source: UnitQuantity<'_>,
    target: &QuantityUnit,
    representation: &QuantityTarget,
    account: &mut SelectedAccount,
) -> Result<Outcome<Conversion>, IllTyped> {
    convert_quantity(
        source,
        target,
        representation,
        &mut account.cursor(),
        &common::construction_event,
    )
    .unwrap()
}

fn evaluate_unit(
    operation: QuantityOperation<'_>,
    account: &mut SelectedAccount,
) -> Result<(Outcome<Quantity>, IdentifiedUnit), QuantityRefusal> {
    evaluate_quantity_unit(
        operation,
        &mut account.cursor(),
        &common::construction_event,
    )
    .unwrap()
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
    UnitGraph::from_checked_nodes(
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
    graph().with_dimension_equivalences(&rows()).unwrap()
}
fn q(table: &UnitTable, n: i64, d: i64, id: u64) -> Quantity {
    let id = UnitId::declared(key(id));
    assert!(table.get(id.clone()).is_some());
    Quantity::new(rat(n, d), id)
}
fn declared(table: &UnitTable, id: u64) -> &QuantityUnit {
    table.get(UnitId::declared(key(id))).unwrap()
}
fn convert(
    table: &UnitTable,
    source: &Quantity,
    target: u64,
    account: &mut SelectedAccount,
) -> Outcome<Conversion> {
    convert_value(
        table.resolve(source).unwrap(),
        declared(table, target),
        &QuantityTarget::Exact,
        account,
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
    let snapshot = original.clone();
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
        let failed = original.with_dimension_equivalences(&rows).unwrap_err();
        assert_eq!((failed.dimension, failed.cause), (dimension, cause));
        assert_eq!(original, snapshot);
    }
    assert_eq!(original.with_dimension_equivalences(&[]).unwrap(), original);
    let empty = UnitGraph::from_checked_nodes(
        &BTreeMap::from([(
            key(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]),
        &BTreeMap::new(),
    )
    .unwrap();
    let missing = empty
        .with_dimension_equivalences(&[(key(1), key(1), rat(1, 1))])
        .unwrap_err();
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
    let before = UnitTable::declared(&original);
    let table = UnitTable::declared(&projected);
    for (source, n, d, target, expected) in [
        (21, 1, 1, 11, rat(1, 4)),
        (11, 3, 1, 21, rat(12, 1)),
        (22, 1, 1, 12, rat(1000, 1)),
        (23, 1, 1, 11, rat(3, 4)),
    ] {
        let converted = exact(convert(
            &table,
            &q(&table, n, d, source),
            target,
            &mut account(),
        ));
        let (quantity, identified) = converted.identified_quantity().unwrap();
        assert_eq!(quantity.magnitude(), &expected);
        assert_eq!(quantity.unit(), &UnitId::declared(key(target)));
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
        .with_dimension_equivalences(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap();
    let table = UnitTable::declared(&same);
    assert_eq!(
        exact(convert(&table, &q(&table, 1, 1, 21), 11, &mut account()))
            .identified_quantity()
            .unwrap()
            .0
            .magnitude(),
        &rat(1, 1)
    );
    assert_eq!(
        projected.with_dimension_equivalences(&rows()).unwrap(),
        projected
    );
    assert_eq!(
        projected.with_dimension_equivalences(&[]).unwrap(),
        projected
    );
}

#[trace("TC-931", "FR-134-AC-3", "FR-134-AC-6")]
#[test]
fn dimension_equivalence_conversion_admits_path_edges_before_arithmetic() {
    let table = UnitTable::declared(&projected());
    for (source, target, edges) in [(21, 11, 1), (21, 31, 2), (22, 12, 3), (12, 22, 3)] {
        let quantity = q(&table, 1, 1, source);
        let mut observed = account();
        assert!(matches!(
            convert(&table, &quantity, target, &mut observed),
            Outcome::Completed(_)
        ));
        assert_eq!(
            observed.cursor().snapshot().consumed(LimitKind::UnitEdges),
            Some(edges)
        );
        for bound in 0..edges {
            let mut limits = limits();
            limits.unit_edges = bound;
            let mut denied = account_with_limits(limits);
            let mut cursor = denied.cursor();
            let result = convert_quantity(
                table.resolve(&quantity).unwrap(),
                declared(&table, target),
                &QuantityTarget::Exact,
                &mut cursor,
                &common::construction_event,
            );
            let Err(CheckedValueError::Accounting(GrantStop::Preflight {
                stop: PreflightStop::Denied(record),
                pending,
                paid,
            })) = result
            else {
                panic!("unit edge {bound} must deny: {result:?}");
            };
            assert_eq!(record.event.kind, EventKind::UnitPathEdge);
            assert_eq!(record.denied.counter, Counter::Size(LimitKind::UnitEdges));
            assert_eq!(record.denied.next, bound + 1);
            assert_eq!(&pending, cursor.pending());
            assert_eq!(paid, cursor.snapshot());
            assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(bound));
            assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(0));
        }
    }
}

#[trace("TC-931", "FR-134-AC-3")]
#[test]
fn dimension_equivalence_conversion_forward_and_reverse_preserve_arithmetic_order() {
    let table = UnitTable::declared(&projected());
    for (source, target, expected) in [(21, 11, rat(1, 4)), (11, 21, rat(4, 1))] {
        let mut account = account();
        let result = exact(convert(
            &table,
            &q(&table, 1, 1, source),
            target,
            &mut account,
        ));
        assert_eq!(
            result.identified_quantity().unwrap().0.magnitude(),
            &expected
        );
        assert_eq!(
            account.cursor().snapshot().consumed(LimitKind::UnitEdges),
            Some(1)
        );
    }
}

#[trace("TC-931", "FR-134-AC-3")]
#[test]
fn dimension_equivalence_conversion_scale_one_still_traverses_identification_events() {
    let graph = graph()
        .with_dimension_equivalences(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap();
    let table = UnitTable::declared(&graph);
    let source = q(&table, 5, 1, 21);
    let mut selected = account();
    let converted = exact(convert(&table, &source, 11, &mut selected));
    assert_eq!(
        converted.identified_quantity().unwrap().0.magnitude(),
        &rat(5, 1)
    );
    assert_eq!(
        selected
            .cursor()
            .snapshot()
            .consumed(LimitKind::UnitEdges)
            .unwrap(),
        1
    );
    assert_eq!(
        selected
            .cursor()
            .snapshot()
            .consumed(LimitKind::ResultUnits),
        Some(1)
    );
}

#[trace("TC-931", "FR-134-AC-4", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_compound_products_and_quotients_use_class_roots() {
    let graph = projected();
    let table = UnitTable::declared(&graph);
    let seconds = q(&table, 6, 1, 11);
    let beats = q(&table, 3, 1, 21);
    let equivalent = q(&table, 3, 4, 11);
    let run = |right: &Quantity| {
        evaluate_unit(
            QuantityOperation::Divide(
                table.resolve(&seconds).unwrap(),
                table.resolve(right).unwrap(),
            ),
            &mut account(),
        )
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
        &QuantityUnit::Compound(graph.compound_unit(&[]).unwrap())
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
        evaluate_unit(
            QuantityOperation::Power(table.resolve(&a).unwrap(), &power),
            &mut account()
        )
        .unwrap(),
        evaluate_unit(
            QuantityOperation::Power(table.resolve(&b).unwrap(), &power),
            &mut account()
        )
        .unwrap()
    );
    let compound =
        QuantityUnit::Compound(graph.compound_unit(&[(key(11), Integer::one())]).unwrap());
    let source = q(&table, 1, 1, 21);
    let Outcome::Completed(converted) = convert_value(
        table.resolve(&source).unwrap(),
        &compound,
        &QuantityTarget::Exact,
        &mut account(),
    )
    .unwrap() else {
        panic!("compound conversion completes")
    };
    let (formed, identified) = converted.identified_quantity().unwrap();
    let mut scope = UnitScope::new(&table);
    scope.form(identified);
    let Outcome::Completed(back) = convert_value(
        scope.resolve(&formed).unwrap(),
        second,
        &QuantityTarget::Exact,
        &mut account(),
    )
    .unwrap() else {
        panic!("declared conversion completes")
    };
    assert_eq!(
        back.identified_quantity().unwrap().0.magnitude(),
        &rat(1, 4)
    );
    assert_ne!(compound.id().unwrap(), second.id().unwrap());
}

#[trace("TC-931", "FR-134-AC-5")]
#[test]
fn dimension_equivalence_conversion_preserves_uncharged_typing_refusals() {
    let table = UnitTable::declared(&projected());
    let a = q(&table, 1, 1, 11);
    let b = q(&table, 1, 1, 21);
    let affine = q(&table, 1, 1, 23);
    let unrelated = q(&table, 1, 1, 41);
    for operation in [
        QuantityOperation::Add(table.resolve(&a).unwrap(), table.resolve(&b).unwrap()),
        QuantityOperation::Subtract(table.resolve(&a).unwrap(), table.resolve(&b).unwrap()),
    ] {
        let mut selected = account();
        let before = selected.cursor().snapshot();
        assert_eq!(
            evaluate_unit(operation, &mut selected).unwrap_err(),
            filament_semantic_value::quantity::QuantityRefusal::IllTyped(
                filament_exact::IllTyped {
                    cause: IllTypedCause::DistinctUnits
                }
            )
        );
        assert_eq!(selected.cursor().snapshot(), before);
    }
    for operator in ComparisonOperator::ALL {
        let mut account = common::construction_account(1000, 1000);
        let mut cursor = account.cursor();
        let before = cursor.snapshot();
        assert_eq!(
            compare_quantity(
                operator,
                table.resolve(&a).unwrap(),
                table.resolve(&b).unwrap(),
                &mut cursor,
                &common::construction_event,
            )
            .unwrap()
            .unwrap_err()
            .cause,
            IllTypedCause::DistinctUnits
        );
        assert_eq!(cursor.snapshot(), before);
    }
    let mut selected = account();
    let before = selected.cursor().snapshot();
    assert_eq!(
        convert_value(
            table.resolve(&unrelated).unwrap(),
            declared(&table, 11),
            &QuantityTarget::Exact,
            &mut selected
        )
        .unwrap_err()
        .cause,
        IllTypedCause::IncompatibleDimensions
    );
    assert_eq!(selected.cursor().snapshot(), before);
    let mut selected = account_with_limits(limits());
    let before = selected.cursor().snapshot();
    assert_eq!(
        evaluate_unit(
            QuantityOperation::Multiply(
                table.resolve(&affine).unwrap(),
                table.resolve(&a).unwrap()
            ),
            &mut selected
        )
        .unwrap_err(),
        filament_semantic_value::quantity::QuantityRefusal::IllTyped(filament_exact::IllTyped {
            cause: IllTypedCause::AffineUnitArithmetic
        })
    );
    assert_eq!(selected.cursor().snapshot(), before);
}

fn mixed_graph(base_first: bool, exponent: i64) -> (UnitGraph, u64, u64) {
    let (base, derived) = if base_first { (1, 2) } else { (2, 1) };
    (
        UnitGraph::from_checked_nodes(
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
        let before = UnitTable::declared(&graph);
        assert!(!declared(&before, 11).converts_to(declared(&before, 21)));
        let projected = graph.with_dimension_equivalences(&rows).unwrap();
        let table = UnitTable::declared(&projected);
        assert_eq!(
            exact(convert(&table, &q(&table, 3, 1, 11), 21, &mut account()))
                .identified_quantity()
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
    let before = graph.clone();
    let failure = graph
        .with_dimension_equivalences(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(1, 1))])
        .unwrap_err();
    assert_eq!(failure.cause, Cause::IncompatibleClass);
    assert_eq!(graph, before);
}

#[trace("TC-931", "FR-134-AC-6")]
#[test]
fn dimension_equivalence_conversion_empty_overlay_preserves_paid_prefix_and_tight_limits_stop() {
    let graph = graph();
    let original = UnitTable::declared(&graph);
    let empty = UnitTable::declared(&graph.with_dimension_equivalences(&[]).unwrap());
    let quantity = q(&original, 2, 1, 12);
    let mut before = account();
    let mut after = account();
    assert_eq!(
        convert(&original, &quantity, 11, &mut before),
        convert(&empty, &quantity, 11, &mut after)
    );
    assert_eq!(before.cursor().snapshot(), after.cursor().snapshot());
}

fn grant_denial(result: AdmissionResult) -> Option<DenialRecord> {
    match result {
        AdmissionResult::Denied(record) => Some(record),
        _ => None,
    }
}

fn preflight_denial(stop: PreflightStop) -> Option<DenialRecord> {
    match stop {
        PreflightStop::Denied(record) => Some(record),
        _ => None,
    }
}

fn rational_denial(error: RationalV2Error) -> Option<DenialRecord> {
    match error {
        RationalV2Error::Admission(result) => grant_denial(result),
        RationalV2Error::Preflight(stop) => preflight_denial(stop),
        _ => None,
    }
}

/// The record of the denial that stopped a conversion, whether the semantic
/// owner or an Exact entry on the same Cursor was denied.
fn denial<T: std::fmt::Debug, E: std::fmt::Debug>(
    result: Result<T, CheckedValueError<E>>,
) -> DenialRecord {
    let record = match &result {
        Err(CheckedValueError::Accounting(GrantStop::Preflight { stop, .. })) => {
            preflight_denial(stop.clone())
        }
        Err(CheckedValueError::Accounting(GrantStop::Commit { result, .. })) => {
            grant_denial(result.clone())
        }
        Err(CheckedValueError::Exact { error, .. }) => match error {
            CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Normalization(
                error,
            )) => rational_denial(error.clone()),
            CheckedExactError::Decimal(DecimalV2Error::Preflight(stop)) => {
                preflight_denial(stop.clone())
            }
            CheckedExactError::Decimal(DecimalV2Error::Admission(result)) => {
                grant_denial(result.clone())
            }
            CheckedExactError::Decimal(DecimalV2Error::RationalNormalization(error)) => {
                rational_denial(error.clone())
            }
            _ => None,
        },
        _ => None,
    };
    record.unwrap_or_else(|| panic!("the conversion must deny: {result:?}"))
}

/// The events and work Exact's own entry grants to place `value` at an
/// integer or decimal target, measured on a scratch account: the placement
/// schedule belongs to the kernel, so the route takes its count from it.
fn placed(target: &QuantityTarget, value: &Rational) -> (u64, u64) {
    let mut scratch = account();
    let mut cursor = scratch.cursor();
    let mut before = |_: ValueFundingRequest| Ok::<(), std::convert::Infallible>(());
    match target {
        QuantityTarget::Decimal(decimal) => {
            let outcome = rational_to_decimal_unretained_v2_with_funding(
                decimal,
                value,
                &mut cursor,
                common::construction_event,
                &mut before,
            )
            .unwrap();
            assert!(matches!(outcome, Outcome::Completed(_)));
        }
        QuantityTarget::Integer { domain, rounding } => {
            let placement = DecimalType::new(
                domain.lower().clone(),
                domain.upper().clone(),
                0,
                0,
                *rounding,
            )
            .unwrap();
            let outcome = rational_to_integer_v2_with_funding(
                &placement,
                value,
                &mut cursor,
                common::construction_event,
                &mut before,
            )
            .unwrap();
            assert!(matches!(outcome, Outcome::Completed(_)));
        }
        _ => unreachable!("only placement targets are measured"),
    }
    (
        cursor.pending().stream_ordinal,
        cursor.snapshot().consumed(LimitKind::WorkUnits).unwrap(),
    )
}

/// `3 bar -> ms` walks three edges (bar to beat, the Beat identification edge,
/// ms to second). Its events, by ordinal: 0 the identity read (W 0); 1 to 3
/// the edge events (W 1 each); then the unretained Exact events of
/// `3*4+0`, `12*(1/4)+0`, `3-0` and `3/(1/1000)` (one W per grant, the counts
/// from Exact's schedule); then the target placement; then the copy of the
/// source value; last the retention (W 0, R 1). Every limit below is derived
/// from that list, never from a run of the route.
#[trace("TC-931", "FR-134-AC-6")]
#[test]
fn dimension_equivalence_conversion_tight_limits_deny_at_each_conversion_event() {
    let table = UnitTable::declared(&projected());
    let quantity = q(&table, 3, 1, 22);
    let grants = |operation| rational_arithmetic_unretained_v2_grants(operation).unwrap();
    let (three, twelve, quarter) = (rat(3, 1), rat(12, 1), rat(1, 4));
    let (zero, thousandth) = (rat(0, 1), rat(1, 1000));
    let arithmetic = grants(RationalArithmetic::Multiply(&three, &rat(4, 1)))
        + grants(RationalArithmetic::Add(&twelve, &zero))
        + grants(RationalArithmetic::Multiply(&twelve, &quarter))
        + grants(RationalArithmetic::Add(&three, &zero))
        + grants(RationalArithmetic::Subtract(&three, &zero))
        + grants(RationalArithmetic::Divide(&three, &thousandth));
    let source_copy = copy_rational_v2_schedule(&three).unwrap();
    let (copy_events, copy_work) = (source_copy.grants(), source_copy.work_grants());
    let decimal = DecimalType::new(
        Integer::from(0_i64),
        Integer::from(10_000_i64),
        0,
        0,
        RoundingMode::Exact,
    )
    .unwrap();
    let integer = QuantityTarget::Integer {
        domain: IntegerInterval::spanning(Integer::from(0_i64), Integer::from(10_000_i64)),
        rounding: RoundingMode::Exact,
    };
    let thousands = rat(3000, 1);

    for target in [
        QuantityTarget::Exact,
        QuantityTarget::Decimal(decimal),
        integer,
    ] {
        let (place_events, place_work) = match &target {
            QuantityTarget::Exact => (0, 0),
            placement => placed(placement, &thousands),
        };
        let first_rational = 4;
        let first_placement = first_rational + arithmetic;
        let retention = first_placement + place_events + copy_events;
        let work = 3 + arithmetic + place_work + copy_work;
        let run = |limits: ScalarLimits| {
            let mut denied = account_with_limits(limits);
            let mut cursor = denied.cursor();
            let result = convert_quantity(
                table.resolve(&quantity).unwrap(),
                declared(&table, 12),
                &target,
                &mut cursor,
                &common::construction_event,
            );
            (result, cursor.snapshot())
        };

        // The completed run fits exactly the hand-derived work, edge and
        // result limits (the occurrence high-water of Exact's events is
        // Exact's own).
        let (result, paid) = run(ScalarLimits {
            work_units: work,
            unit_edges: 3,
            result_units: 1,
            ..limits()
        });
        assert!(
            matches!(result, Ok(Ok(Outcome::Completed(_)))),
            "{target:?}: {result:?}"
        );
        assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(3));
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));

        // Identity read: no occurrence at all, and an integer part wider than
        // the limit (3 is two bits).
        for (limits, size) in [
            (
                ScalarLimits {
                    value_occurrences: 0,
                    ..limits()
                },
                LimitKind::ValueOccurrences,
            ),
            (
                ScalarLimits {
                    integer_bits: 1,
                    ..limits()
                },
                LimitKind::IntegerBits,
            ),
        ] {
            let (result, paid) = run(limits);
            let record = denial(result);
            assert_eq!(record.event.kind, EventKind::ScalarSize, "{target:?}");
            assert_eq!(record.event.stream_ordinal, 0);
            assert_eq!(record.denied.counter, Counter::Size(size));
            assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(0));
        }

        // Edge events: the unit-edge limit and the work limit, at the first
        // and at the last edge.
        for (limits, counter, ordinal, edges_paid) in [
            (
                ScalarLimits {
                    unit_edges: 0,
                    ..limits()
                },
                Counter::Size(LimitKind::UnitEdges),
                1,
                0,
            ),
            (
                ScalarLimits {
                    unit_edges: 2,
                    ..limits()
                },
                Counter::Size(LimitKind::UnitEdges),
                3,
                2,
            ),
            (
                ScalarLimits {
                    work_units: 0,
                    ..limits()
                },
                Counter::Work,
                1,
                0,
            ),
            (
                ScalarLimits {
                    work_units: 2,
                    ..limits()
                },
                Counter::Work,
                3,
                2,
            ),
        ] {
            let (result, paid) = run(limits);
            let record = denial(result);
            assert_eq!(record.event.kind, EventKind::UnitPathEdge, "{target:?}");
            assert_eq!(record.event.stream_ordinal, ordinal);
            assert_eq!(record.denied.counter, counter);
            assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(edges_paid));
        }

        // Rational arithmetic: the work limit of the three edges denies the
        // first Exact event, one W short of the arithmetic denies its last.
        let (result, paid) = run(ScalarLimits {
            work_units: 3,
            ..limits()
        });
        let record = denial(result);
        assert_eq!(record.denied.counter, Counter::Work);
        assert_eq!(record.event.stream_ordinal, first_rational);
        assert_ne!(record.event.kind, EventKind::UnitPathEdge);
        assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(3));
        let (result, paid) = run(ScalarLimits {
            work_units: 3 + arithmetic - 1,
            ..limits()
        });
        let record = denial(result);
        assert_eq!(record.denied.counter, Counter::Work);
        assert_eq!(record.event.stream_ordinal, first_placement - 1);
        assert_eq!(
            paid.consumed(LimitKind::WorkUnits),
            Some(3 + arithmetic - 1)
        );

        // Placement: one W short of the arithmetic plus the placement denies
        // an event inside the placement's own span.
        if place_work > 0 {
            let (result, paid) = run(ScalarLimits {
                work_units: 3 + arithmetic + place_work - 1,
                ..limits()
            });
            let record = denial(result);
            assert_eq!(record.denied.counter, Counter::Work, "{target:?}");
            assert!(
                (first_placement..first_placement + place_events)
                    .contains(&record.event.stream_ordinal),
                "{target:?}: {record:?}"
            );
            assert_ne!(record.event.kind, EventKind::ResultRetention);
            assert_eq!(
                paid.consumed(LimitKind::WorkUnits),
                Some(3 + arithmetic + place_work - 1)
            );
        }

        // Retention: the result limit denies the last event, with every
        // earlier grant paid.
        let (result, paid) = run(ScalarLimits {
            result_units: 0,
            ..limits()
        });
        let record = denial(result);
        assert_eq!(record.event.kind, EventKind::ResultRetention, "{target:?}");
        assert_eq!(record.event.stream_ordinal, retention);
        assert_eq!(record.denied.counter, Counter::Results);
        assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(0));
    }
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_conversion_equal_map_derived_nodes_require_explicit_membership() {
    let base = DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap();
    let derived = DimensionNode::checked_derived(
        vec![(key(1), Integer::from(2_i64))],
        NominalDeclaration::default(),
    )
    .unwrap();
    let graph = UnitGraph::from_checked_nodes(
        &BTreeMap::from([(key(1), base), (key(2), derived.clone()), (key(3), derived)]),
        &BTreeMap::from([
            (key(21), unit(2, None, 1, 1, 0)),
            (key(31), unit(3, None, 1, 1, 0)),
        ]),
    )
    .unwrap();
    let table = UnitTable::declared(&graph);
    assert_eq!(
        declared(&table, 21).dimension(),
        declared(&table, 31).dimension()
    );
    let quantity = q(&table, 7, 1, 31);
    let mut untouched = account();
    let snapshot = untouched.cursor().snapshot();
    assert_eq!(
        convert_value(
            table.resolve(&quantity).unwrap(),
            declared(&table, 21),
            &QuantityTarget::Exact,
            &mut untouched
        )
        .unwrap_err()
        .cause,
        IllTypedCause::IncompatibleDimensions
    );
    assert_eq!(untouched.cursor().snapshot(), snapshot);
    let graph = graph
        .with_dimension_equivalences(&[(key(2), key(2), rat(1, 1)), (key(3), key(2), rat(1, 1))])
        .unwrap();
    let table = UnitTable::declared(&graph);
    let mut charged = account();
    let (converted, identified) = exact(convert(&table, &quantity, 21, &mut charged))
        .identified_quantity()
        .unwrap();
    assert_eq!(converted.magnitude(), &rat(7, 1));
    assert_eq!(converted.unit(), &UnitId::declared(key(21)));
    assert_eq!(converted.unit(), &identified.id());
    assert_eq!(
        charged
            .cursor()
            .snapshot()
            .consumed(LimitKind::UnitEdges)
            .unwrap(),
        1
    );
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
    UnitGraph::from_checked_nodes(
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
fn coherence(graph: &UnitGraph, unit: u64) -> Rational {
    graph.unit(key(unit)).unwrap().coherence().clone()
}
fn canonical_scale(graph: &UnitGraph, unit: u64) -> Rational {
    graph.unit(key(unit)).unwrap().canonical().scale().clone()
}

/// Convert 1 of declared unit `from` to the compound of `terms`, then to the
/// declared unit `to`; returns the magnitudes of both steps and the edges
/// charged.
fn pivot(graph: &UnitGraph, from: u64, terms: &[(u64, i64)], to: u64) -> (Rational, Rational, u64) {
    let table = UnitTable::declared(graph);
    let terms: Vec<_> = terms
        .iter()
        .map(|(unit, exponent)| (key(*unit), Integer::from(*exponent)))
        .collect();
    let compound = QuantityUnit::Compound(graph.compound_unit(&terms).unwrap());
    let source = q(&table, 1, 1, from);
    let mut charged = account();
    let Outcome::Completed(first) = convert_value(
        table.resolve(&source).unwrap(),
        &compound,
        &QuantityTarget::Exact,
        &mut charged,
    )
    .unwrap() else {
        panic!("compound conversion completes")
    };
    let (formed, identified) = first.identified_quantity().unwrap();
    let mut scope = UnitScope::new(&table);
    scope.form(identified);
    let Outcome::Completed(second) = convert_value(
        scope.resolve(&formed).unwrap(),
        declared(&table, to),
        &QuantityTarget::Exact,
        &mut charged,
    )
    .unwrap() else {
        panic!("declared conversion completes")
    };
    (
        formed.magnitude().clone(),
        second.identified_quantity().unwrap().0.magnitude().clone(),
        charged
            .cursor()
            .snapshot()
            .consumed(LimitKind::UnitEdges)
            .unwrap(),
    )
}

#[trace("TC-931", "FR-134-AC-7")]
#[test]
fn dimension_equivalence_derived_root_factor_is_the_product_of_base_class_scales() {
    let projected = derived_graph()
        .with_dimension_equivalences(&base_rows())
        .unwrap();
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
    let graph = derived_graph()
        .with_dimension_equivalences(&base_rows())
        .unwrap();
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
    let table = UnitTable::declared(&graph);
    let seconds = q(&table, 1, 1, 21);
    let (Outcome::Completed(product), unit) = evaluate_unit(
        QuantityOperation::Multiply(
            table.resolve(&seconds).unwrap(),
            table.resolve(&seconds).unwrap(),
        ),
        &mut account(),
    )
    .unwrap() else {
        panic!("product completes")
    };
    assert_eq!(product.magnitude(), &rat(16, 1));
    let mut scope = UnitScope::new(&table);
    scope.form(unit);
    let Outcome::Completed(back) = convert_value(
        scope.resolve(&product).unwrap(),
        declared(&table, 31),
        &QuantityTarget::Exact,
        &mut account(),
    )
    .unwrap() else {
        panic!("conversion completes")
    };
    assert_eq!(
        back.identified_quantity().unwrap().0.magnitude(),
        &rat(1, 1)
    );
    // A squared operand and a derived operand multiply by the factor too.
    let squared = Integer::from(2_i64);
    let (Outcome::Completed(power), _) = evaluate_unit(
        QuantityOperation::Power(table.resolve(&seconds).unwrap(), &squared),
        &mut account(),
    )
    .unwrap() else {
        panic!("power completes")
    };
    assert_eq!(power.magnitude(), &rat(16, 1));
    let square = q(&table, 1, 1, 31);
    let (Outcome::Completed(times), _) = evaluate_unit(
        QuantityOperation::Multiply(
            table.resolve(&square).unwrap(),
            table.resolve(&q(&table, 1, 1, 91)).unwrap(),
        ),
        &mut account(),
    )
    .unwrap() else {
        panic!("product completes")
    };
    assert_eq!(times.magnitude(), &rat(16, 1));
}

#[trace("TC-931", "FR-134-AC-3")]
#[test]
fn dimension_equivalence_derived_conversions_charge_no_coherence_edge() {
    // Two units of one unlisted derived dimension: path edges as before.
    let base = |c: u64| {
        UnitNode::checked(
            key(3),
            Some(key(31)),
            rat(c as i64, 1),
            rat(0, 1),
            NominalDeclaration::default(),
        )
        .unwrap()
    };
    let graph = UnitGraph::from_checked_nodes(
        &BTreeMap::from([
            (key(1), base_dimension()),
            (key(2), base_dimension()),
            (key(3), derived(vec![(2, 2)])),
        ]),
        &BTreeMap::from([
            (key(11), unit(1, None, 1, 1, 0)),
            (key(21), unit(2, None, 1, 1, 0)),
            (key(31), unit(3, None, 1, 1, 0)),
            (key(32), base(2)),
            (key(33), base(3)),
        ]),
    )
    .unwrap();
    let projected = graph
        .with_dimension_equivalences(&[(key(1), key(1), rat(1, 1)), (key(2), key(1), rat(4, 1))])
        .unwrap();
    assert_eq!(coherence(&projected, 31), rat(16, 1));
    let table = UnitTable::declared(&projected);
    let mut charged = account();
    let converted = exact(convert(&table, &q(&table, 1, 1, 32), 33, &mut charged));
    assert_eq!(converted.canonical(), &rat(2, 1));
    assert_eq!(
        charged
            .cursor()
            .snapshot()
            .consumed(LimitKind::UnitEdges)
            .unwrap(),
        2
    );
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
    let admitted = graph.with_dimension_equivalences(&rows(16)).unwrap();
    assert_eq!(canonical_scale(&admitted, 41), rat(16, 1));
    assert_eq!(coherence(&admitted, 41), rat(1, 1));
    let refusal = graph.with_dimension_equivalences(&rows(4)).unwrap_err();
    assert_eq!(refusal.dimension, key(4));
    assert_eq!(refusal.cause, Cause::IncompatibleClass);
    // A malformed base row after the derived rows is still reported first.
    let mut malformed = rows(4);
    let (dimension, representative, _) = malformed.remove(1);
    malformed.push((dimension, representative, rat(0, 1)));
    assert_eq!(
        graph
            .with_dimension_equivalences(&malformed)
            .unwrap_err()
            .cause,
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
        let projected = graph.with_dimension_equivalences(&coherent).unwrap();
        let scale = |dimension: u64| canonical_scale(&projected, dimension * 10 + 1);
        assert_eq!(scale(d).div(&scale(r)).unwrap(), rat(1, 1));
        assert_eq!(scale(f).div(&scale(d)).unwrap(), rat(1, 1000));
        // Incoherent: 1 dsec = 1 F::ms while 1 R::s = 1000 F::ms.
        let incoherent = rows(1, (1, 1), 1000);
        let refusal = graph.with_dimension_equivalences(&incoherent).unwrap_err();
        assert_eq!(refusal.dimension, key(d), "order {d}{f}{r}");
        assert_eq!(refusal.cause, Cause::IncompatibleClass);
    }
}
