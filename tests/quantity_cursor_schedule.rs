// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-137-AC-7: the Cursor schedule of quantity compare, evaluate and convert.
//!
//! Each expectation is derived by hand from the route's event list: one
//! S-only identity read per operand, one W-1 edge event per walked path edge,
//! the unretained Exact events of each arithmetic, ordering and copy step
//! (their grant counts come from Exact's public schedule functions, never
//! from a run of the route under test), and one retention of W 0 and R 1.
mod common;

use filament_exact::accounting_v2::{Counter, EventKind, PreflightStop, SelectedAccount};
use filament_exact::{
    compare_unretained_v2_schedule, copy_rational_v2_schedule,
    rational_arithmetic_unretained_v2_grants, rational_pow_unretained_v2_grants,
    ComparisonOperator, DecimalType, Integer, IntegerInterval, LimitKind, NodeKey, Outcome,
    Quantity, Rational, RationalArithmetic, RoundingMode, ScalarLimits, UnitId,
};
use filament_semantic_value::quantity::{
    compare_quantity, convert_quantity, evaluate_quantity_unit, QuantityFactor, QuantityOperation,
    QuantityTarget, UnitTable,
};
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
use filament_semantic_value::{accounting::GrantStop, declaration::CheckedValueError};
use ix_trace_rs::trace;
use std::collections::BTreeMap;

fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn rat(n: i64, d: i64) -> Rational {
    Rational::new(Integer::from(n), Integer::from(d)).unwrap()
}

fn unit(target: Option<u64>, scale: (i64, i64), offset: i64) -> UnitNode {
    UnitNode::checked(
        key(1),
        target.map(key),
        rat(scale.0, scale.1),
        rat(offset, 1),
        NominalDeclaration::default(),
    )
    .unwrap()
}

/// Unit 11 is the root; unit 12 reaches it by one edge of scale 1/1000 and
/// offset 0.
fn table() -> UnitTable {
    let graph = UnitGraph::from_checked_nodes(
        &BTreeMap::from([(
            key(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]),
        &BTreeMap::from([
            (key(11), unit(None, (1, 1), 0)),
            (key(12), unit(Some(11), (1, 1000), 0)),
        ]),
    )
    .unwrap();
    UnitTable::declared(&graph)
}

fn quantity(n: i64, id: u64) -> Quantity {
    Quantity::new(rat(n, 1), UnitId::declared(key(id)))
}

fn account(work_units: u64, result_units: u64) -> SelectedAccount {
    SelectedAccount::new(
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units,
            result_units,
            projection_bytes: 0,
        },
        common::construction_event(0),
    )
    .unwrap()
}

fn grants(operation: RationalArithmetic<'_>) -> u64 {
    rational_arithmetic_unretained_v2_grants(operation).unwrap()
}

/// The grants and work of ordering `left` against `right` without retention:
/// a bulk order is one W per grant, an ordinary one is a single S-only event.
fn order(left: &Rational, right: &Rational) -> (u64, u64) {
    let schedule = compare_unretained_v2_schedule(left, right).unwrap();
    let count = schedule.grants_unretained().unwrap();
    let bulk =
        schedule.first_event_unretained().0 != filament_exact::accounting_v2::EventKind::ScalarSize;
    (count, if bulk { count } else { 0 })
}

/// The grants and work of one rational copy: a bulk copy is one W per block,
/// an ordinary one is a single S-only event.
fn copy(value: &Rational) -> (u64, u64) {
    let schedule = copy_rational_v2_schedule(value).unwrap();
    (schedule.grants(), schedule.work_grants())
}

#[trace("FR-137-AC-7")]
#[test]
fn compare_without_edges_grants_two_identity_reads_the_order_and_one_retention() {
    let table = table();
    let (left, right) = (quantity(3, 11), quantity(5, 11));
    let (order_grants, order_work) = order(&rat(3, 1), &rat(5, 1));
    // Events: 2 identity reads (W 0), the order, then the retention (W 0, R 1).
    let (events, work) = (2 + order_grants + 1, order_work);
    let mut account = account(work, 1);
    let mut cursor = account.cursor();
    let outcome = compare_quantity(
        ComparisonOperator::Less,
        table.resolve(&left).unwrap(),
        table.resolve(&right).unwrap(),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert_eq!(outcome, Outcome::Completed(true));
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(0));
}

#[trace("FR-137-AC-7")]
#[test]
fn compare_denied_retention_leaves_every_earlier_event_paid() {
    let table = table();
    let (left, right) = (quantity(3, 11), quantity(5, 11));
    let (order_grants, order_work) = order(&rat(3, 1), &rat(5, 1));
    let mut account = account(order_work, 0);
    let mut cursor = account.cursor();
    let result = compare_quantity(
        ComparisonOperator::Less,
        table.resolve(&left).unwrap(),
        table.resolve(&right).unwrap(),
        &mut cursor,
        &common::construction_event,
    );
    assert!(result.is_err());
    // The retention is the event after the identity reads and the order.
    assert_eq!(cursor.pending().stream_ordinal, 2 + order_grants);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(order_work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(0));
}

#[trace("FR-137-AC-7")]
#[test]
fn compare_with_one_edge_per_operand_grants_two_edge_events_and_the_edge_arithmetic() {
    let table = table();
    let (left, right) = (quantity(3, 12), quantity(5, 12));
    // Each operand walks one forward edge: x * 1/1000, then + 0.
    let walk = |value: i64| {
        let scaled = rat(value, 1000);
        let multiply = grants(RationalArithmetic::Multiply(&rat(value, 1), &rat(1, 1000)));
        let add = grants(RationalArithmetic::Add(&scaled, &rat(0, 1)));
        multiply + add
    };
    let arithmetic = walk(3) + walk(5);
    let (order_grants, order_work) = order(&rat(3, 1000), &rat(5, 1000));
    // Events: 2 identity reads, 2 edge events (W 1 each), the four arithmetic
    // blocks, the order, the retention.
    let events = 2 + 2 + arithmetic + order_grants + 1;
    let work = 2 + arithmetic + order_work;
    let mut account = account(work, 1);
    let mut cursor = account.cursor();
    let outcome = compare_quantity(
        ComparisonOperator::Less,
        table.resolve(&left).unwrap(),
        table.resolve(&right).unwrap(),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert_eq!(outcome, Outcome::Completed(true));
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(2));
}

#[trace("FR-137-AC-7")]
#[test]
fn evaluate_grants_its_identity_reads_the_arithmetic_and_one_retention_with_no_shim_event() {
    let table = table();
    let (left, right) = (quantity(3, 11), quantity(2, 11));
    let add = grants(RationalArithmetic::Add(&rat(3, 1), &rat(2, 1)));
    // Events: 2 identity reads, the addition's blocks, the retention.
    let events = 2 + add + 1;
    let mut add_account = account(add, 1);
    let mut cursor = add_account.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Add(
            table.resolve(&left).unwrap(),
            table.resolve(&right).unwrap(),
        ),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        outcome,
        Outcome::Completed(Quantity::new(rat(5, 1), UnitId::declared(key(11))))
    );
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(add));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));

    let negate = grants(RationalArithmetic::Negate(&rat(3, 1)));
    let mut negate_account = account(negate, 1);
    let mut cursor = negate_account.cursor();
    let _ = evaluate_quantity_unit(
        QuantityOperation::Negate(table.resolve(&left).unwrap()),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    // Events: 1 identity read, the negation's blocks, the retention.
    assert_eq!(cursor.pending().stream_ordinal, 1 + negate + 1);
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(negate)
    );
}

#[trace("FR-137-AC-7")]
#[test]
fn convert_to_exact_grants_the_walk_the_target_copies_and_one_retention() {
    let table = table();
    // Unit 12 to root unit 11: one source edge, no target edge.
    let source = quantity(3, 12);
    let root = rat(3, 1000);
    let walk = grants(RationalArithmetic::Multiply(&rat(3, 1), &rat(1, 1000)))
        + grants(RationalArithmetic::Add(&root, &rat(0, 1)));
    // The target side has no edge, so the exact value is a copy of the
    // canonical root; the source value is copied as provenance.
    let (root_copy_events, root_copy_work) = copy(&root);
    let (source_copy_events, source_copy_work) = copy(&rat(3, 1));
    // Events: 1 identity read, 1 edge event (W 1), the walk, both copies, the
    // retention.
    let events = 1 + 1 + walk + root_copy_events + source_copy_events + 1;
    let work = 1 + walk + root_copy_work + source_copy_work;
    let mut account = account(work, 1);
    let mut cursor = account.cursor();
    let outcome = convert_quantity(
        table.resolve(&source).unwrap(),
        table
            .get(UnitId::declared(key(11)))
            .expect("root unit is declared"),
        &QuantityTarget::Exact,
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert!(matches!(outcome, Outcome::Completed(_)));
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(1));
}

/// The events and work of placing `value` at an integer or decimal target,
/// measured by calling Exact's own entry on a scratch account: the placement
/// is Exact's schedule, so the route's expectation takes it from the kernel.
fn placed(target: &QuantityTarget, value: &Rational) -> (u64, u64) {
    let mut scratch = account(u64::MAX, u64::MAX);
    let mut cursor = scratch.cursor();
    let mut before =
        |_: filament_exact::ValueFundingRequest| Ok::<(), std::convert::Infallible>(());
    match target {
        QuantityTarget::Decimal(decimal) => {
            let outcome = filament_exact::rational_to_decimal_unretained_v2_with_funding(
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
            let outcome = filament_exact::rational_to_integer_v2_with_funding(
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

/// A conversion owner retains its result once whatever the target family: the
/// Decimal and Integer placements are unretained Exact entries (R 0). The
/// route's events are the identity read, the edge event, the walk, the copy of
/// the exact value, the placement (Exact's own count), the copy of the source
/// value and one retention; a wide integer domain adds no event, because its
/// bounds are copied natively.
#[trace("FR-137-AC-7")]
#[test]
fn convert_to_decimal_and_integer_targets_retain_once_in_the_owner() {
    let table = table();
    let source = quantity(3, 12);
    let exact = rat(3, 1000);
    let int = |n: i64| Integer::from(n);
    let walk = grants(RationalArithmetic::Multiply(&rat(3, 1), &rat(1, 1000)))
        + grants(RationalArithmetic::Add(&exact, &rat(0, 1)));
    let (exact_copy, exact_copy_work) = copy(&exact);
    let (source_copy, source_copy_work) = copy(&rat(3, 1));
    let wide = Integer::power_of_ten(60);
    for target in [
        QuantityTarget::Decimal(
            DecimalType::new(int(0), int(10_000), 3, 3, RoundingMode::Exact).unwrap(),
        ),
        QuantityTarget::Integer {
            domain: IntegerInterval::spanning(int(0), int(10)),
            rounding: RoundingMode::NearestEven,
        },
        QuantityTarget::Integer {
            domain: IntegerInterval::spanning(int(0), wide),
            rounding: RoundingMode::NearestEven,
        },
    ] {
        let (placement_events, placement_work) = placed(&target, &exact);
        // Events: identity read, one edge event (W 1), the walk, the copy of
        // the exact value, the placement, the copy of the source value, the
        // retention (W 0, R 1).
        let events = 1 + 1 + walk + exact_copy + placement_events + source_copy + 1;
        let work = 1 + walk + exact_copy_work + placement_work + source_copy_work;
        let mut account = account(work, 1);
        let mut cursor = account.cursor();
        let outcome = convert_quantity(
            table.resolve(&source).unwrap(),
            table
                .get(UnitId::declared(key(11)))
                .expect("root unit is declared"),
            &target,
            &mut cursor,
            &common::construction_event,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(outcome, Outcome::Completed(_)), "{target:?}");
        assert_eq!(cursor.pending().stream_ordinal, events, "{target:?}");
        let paid = cursor.snapshot();
        assert_eq!(
            paid.consumed(LimitKind::WorkUnits),
            Some(work),
            "{target:?}"
        );
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1), "{target:?}");
        assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(1), "{target:?}");
    }
}

/// With no value occurrence the first event, the source identity read, is
/// denied: nothing is paid, nothing is retained and no value is returned.
#[trace("FR-124-AC-7", "FR-137-AC-7")]
#[test]
fn zero_occurrences_deny_the_identity_read_before_any_later_event() {
    let table = table();
    let source = quantity(3, 11);
    let mut account = SelectedAccount::new(
        ScalarLimits {
            value_occurrences: 0,
            ..limits_without_bounds()
        },
        common::construction_event(0),
    )
    .unwrap();
    let mut cursor = account.cursor();
    let result = convert_quantity(
        table.resolve(&source).unwrap(),
        table.get(UnitId::declared(key(11))).unwrap(),
        &QuantityTarget::Exact,
        &mut cursor,
        &common::construction_event,
    );
    let Err(CheckedValueError::Accounting(GrantStop::Preflight {
        stop: PreflightStop::Denied(record),
        ..
    })) = result
    else {
        panic!("the identity read must deny: {result:?}");
    };
    assert_eq!(record.event.kind, EventKind::ScalarSize);
    assert_eq!(record.event.stream_ordinal, 0);
    assert_eq!(
        record.denied.counter,
        Counter::Size(LimitKind::ValueOccurrences)
    );
    assert_eq!(cursor.pending().stream_ordinal, 0);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(0));
}

fn limits_without_bounds() -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: u64::MAX,
        result_units: u64::MAX,
        projection_bytes: 0,
    }
}

/// Events of a binary same-unit-root product or quotient of `left` and `right`
/// (unit 11, no edges): both identity reads, each operand multiplied by the
/// unit's coherence 1/1 into the compound unit, then the operation.
fn compound_operands(left: i64, right: i64) -> u64 {
    grants(RationalArithmetic::Multiply(&rat(left, 1), &rat(1, 1)))
        + grants(RationalArithmetic::Multiply(&rat(right, 1), &rat(1, 1)))
}

#[trace("FR-137-AC-7")]
#[test]
fn multiply_grants_the_coherence_products_the_product_and_one_retention() {
    let table = table();
    let (left, right) = (quantity(3, 11), quantity(5, 11));
    let operands = compound_operands(3, 5);
    let product = grants(RationalArithmetic::Multiply(&rat(3, 1), &rat(5, 1)));
    // Events: 2 identity reads, the two coherence products, the product, the
    // retention (W 0, R 1).
    let (events, work) = (2 + operands + product + 1, operands + product);
    let mut exact = account(work, 1);
    let mut cursor = exact.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Multiply(
            table.resolve(&left).unwrap(),
            table.resolve(&right).unwrap(),
        ),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    let Outcome::Completed(result) = outcome else {
        panic!("the product completes: {outcome:?}");
    };
    assert_eq!(result.magnitude(), &rat(15, 1));
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));

    // One work block short: the stop leaves the earlier grants paid and
    // returns no quantity, and nothing is retained.
    let mut short = account(work - 1, 1);
    let mut cursor = short.cursor();
    let stopped = evaluate_quantity_unit(
        QuantityOperation::Multiply(
            table.resolve(&left).unwrap(),
            table.resolve(&right).unwrap(),
        ),
        &mut cursor,
        &common::construction_event,
    );
    assert!(stopped.is_err());
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(work - 1)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[trace("FR-137-AC-7")]
#[test]
fn divide_grants_the_quotient_and_a_zero_divisor_is_undefined_after_the_identity_reads() {
    let table = table();
    let (left, right) = (quantity(3, 11), quantity(5, 11));
    let operands = compound_operands(3, 5);
    let quotient = grants(RationalArithmetic::Divide(&rat(3, 1), &rat(5, 1)));
    let (events, work) = (2 + operands + quotient + 1, operands + quotient);
    let mut exact = account(work, 1);
    let mut cursor = exact.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Divide(
            table.resolve(&left).unwrap(),
            table.resolve(&right).unwrap(),
        ),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    let Outcome::Completed(result) = outcome else {
        panic!("the quotient completes: {outcome:?}");
    };
    assert_eq!(result.magnitude(), &rat(3, 5));
    assert_eq!(cursor.pending().stream_ordinal, events);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(work));

    // A zero divisor is Undefined right after the identity reads, before any
    // arithmetic grant: only the two reads are paid and nothing is retained.
    let zero = quantity(0, 11);
    let mut exact = account(u64::MAX, 1);
    let mut cursor = exact.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Divide(table.resolve(&left).unwrap(), table.resolve(&zero).unwrap()),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert!(matches!(outcome, Outcome::Undefined(_)), "{outcome:?}");
    assert_eq!(cursor.pending().stream_ordinal, 2);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[trace("FR-137-AC-7")]
#[test]
fn power_grants_one_identity_read_the_coherence_product_the_power_and_one_retention() {
    let table = table();
    let base = quantity(3, 11);
    let exponent = Integer::from(2_i64);
    let coherence = grants(RationalArithmetic::Multiply(&rat(3, 1), &rat(1, 1)));
    let power = rational_pow_unretained_v2_grants(&rat(3, 1), &exponent).unwrap();
    // 3^2 is an ordinary pair: the size gate alone, which carries no work.
    assert_eq!(power, 1);
    // Events: 1 identity read, the coherence product, the power, the retention.
    let (events, work) = (1 + coherence + power + 1, coherence);
    let mut exact = account(work, 1);
    let mut cursor = exact.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Power(table.resolve(&base).unwrap(), &exponent),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    let Outcome::Completed(result) = outcome else {
        panic!("the power completes: {outcome:?}");
    };
    assert_eq!(result.magnitude(), &rat(9, 1));
    assert_eq!(cursor.pending().stream_ordinal, events);
    let paid = cursor.snapshot();
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));

    // A zero base with a negative exponent is Undefined right after the one
    // identity read, before any arithmetic grant.
    let zero = quantity(0, 11);
    let negative = Integer::from(-1_i64);
    let mut exact = account(u64::MAX, 1);
    let mut cursor = exact.cursor();
    let (outcome, _) = evaluate_quantity_unit(
        QuantityOperation::Power(table.resolve(&zero).unwrap(), &negative),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert!(matches!(outcome, Outcome::Undefined(_)), "{outcome:?}");
    assert_eq!(cursor.pending().stream_ordinal, 1);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[trace("FR-137-AC-7")]
#[test]
fn scale_and_scale_div_grant_one_identity_read_the_arithmetic_and_one_retention_in_the_same_unit() {
    let table = table();
    let source = quantity(3, 12);
    let integer = Integer::from(4_i64);
    let ratio = rat(1, 2);
    let cases: [(bool, QuantityFactor<'_>, Rational, Rational); 4] = [
        (
            true,
            QuantityFactor::Integer(&integer),
            rat(4, 1),
            rat(12, 1),
        ),
        (true, QuantityFactor::Rational(&ratio), rat(1, 2), rat(3, 2)),
        (
            false,
            QuantityFactor::Integer(&integer),
            rat(4, 1),
            rat(3, 4),
        ),
        (
            false,
            QuantityFactor::Rational(&ratio),
            rat(1, 2),
            rat(6, 1),
        ),
    ];
    for (multiply, factor, as_rational, expected) in cases {
        let arithmetic = if multiply {
            RationalArithmetic::Multiply(&rat(3, 1), &as_rational)
        } else {
            RationalArithmetic::Divide(&rat(3, 1), &as_rational)
        };
        let work = grants(arithmetic);
        // Events: 1 identity read, the arithmetic's blocks, the retention.
        let events = 1 + work + 1;
        let operand = table.resolve(&source).unwrap();
        let operation = if multiply {
            QuantityOperation::Scale(operand, factor)
        } else {
            QuantityOperation::ScaleDiv(operand, factor)
        };
        let mut exact = account(work, 1);
        let mut cursor = exact.cursor();
        let (outcome, _) =
            evaluate_quantity_unit(operation, &mut cursor, &common::construction_event)
                .unwrap()
                .unwrap();
        assert_eq!(
            outcome,
            Outcome::Completed(Quantity::new(expected, UnitId::declared(key(12))))
        );
        assert_eq!(cursor.pending().stream_ordinal, events);
        let paid = cursor.snapshot();
        assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(paid.consumed(LimitKind::UnitEdges), Some(0));

        // One block short stops inside the arithmetic: the identity read and
        // the earlier grants stay paid and nothing is retained.
        assert!(work > 0, "the arithmetic carries work to fall short of");
        {
            let operand = table.resolve(&source).unwrap();
            let operation = if multiply {
                QuantityOperation::Scale(operand, factor)
            } else {
                QuantityOperation::ScaleDiv(operand, factor)
            };
            let mut short = account(work - 1, 1);
            let mut cursor = short.cursor();
            let result =
                evaluate_quantity_unit(operation, &mut cursor, &common::construction_event);
            assert!(
                !matches!(result, Ok(Ok((Outcome::Completed(_), _)))),
                "{result:?}"
            );
            assert_eq!(
                cursor.snapshot().consumed(LimitKind::WorkUnits),
                Some(work - 1)
            );
            assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        }
    }
}

#[trace("FR-137-AC-7")]
#[test]
fn scale_div_by_zero_is_undefined_after_only_the_identity_read() {
    let table = table();
    let source = quantity(3, 11);
    let (integer, rational) = (Integer::zero(), rat(0, 1));
    for factor in [
        QuantityFactor::Integer(&integer),
        QuantityFactor::Rational(&rational),
    ] {
        let mut exact = account(u64::MAX, 1);
        let mut cursor = exact.cursor();
        let (outcome, _) = evaluate_quantity_unit(
            QuantityOperation::ScaleDiv(table.resolve(&source).unwrap(), factor),
            &mut cursor,
            &common::construction_event,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(outcome, Outcome::Undefined(_)), "{outcome:?}");
        assert_eq!(cursor.pending().stream_ordinal, 1);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }
}
