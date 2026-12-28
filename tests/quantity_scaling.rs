// SPDX-License-Identifier: AGPL-3.0-or-later
//! `QuantityOperation::Scale` / `ScaleDiv`, and the unit-edge, integer-bit and
//! storage stops of a conversion, through the public quantity API.

mod common;
#[path = "common/quantity.rs"]
mod support;

use std::collections::BTreeMap;

use filament_exact::{
    IllTyped, IllTypedCause, Integer, LimitKind, Needed, NodeKey, Outcome, PhysicalStop, Quantity,
    Rational, SemanticStop, Stop, StorageBudget, StorageClass, Undefined, UnitId,
};
use filament_semantic_value::quantity::{
    self, QuantityFactor, QuantityOperation, QuantityRefusal, QuantityTarget, UnitTable,
};
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
use ix_trace_rs::trace;

fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn rat(n: i64, d: i64) -> Rational {
    support::rational_of(Integer::from(n), Integer::from(d)).unwrap()
}

fn node(target: Option<u64>, scale: Rational, offset: Rational) -> UnitNode {
    UnitNode::checked(
        key(1),
        target.map(key),
        scale,
        offset,
        NominalDeclaration::default(),
    )
    .unwrap()
}

/// Dimension 1 with: root 11, milli 12 (1/1000 of 11), affine 13 (11 + 5), and
/// a chain 21 -> 22 -> 23 -> 11 whose every edge scales by 2^40.
fn graph() -> UnitGraph {
    let chain = |target: u64| {
        node(
            Some(target),
            Rational::from_parts(
                &Integer::from(1_i64 << 40),
                &Integer::from(1_i64),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap(),
            rat(0, 1),
        )
    };
    support::graph_from(
        &BTreeMap::from([(
            key(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]),
        &BTreeMap::from([
            (key(11), node(None, rat(1, 1), rat(0, 1))),
            (key(12), node(Some(11), rat(1, 1000), rat(0, 1))),
            (key(13), node(Some(11), rat(1, 1), rat(5, 1))),
            (key(21), chain(22)),
            (key(22), chain(23)),
            (key(23), chain(11)),
        ]),
    )
    .unwrap()
}

fn quantity(table: &UnitTable, n: i64, d: i64, unit: u64) -> Quantity {
    let id = UnitId::Declared(key(unit));
    assert!(table.get(id.clone()).is_some());
    Quantity::new(rat(n, d), id)
}

fn completed(result: Result<Outcome<Quantity>, QuantityRefusal>) -> Quantity {
    match result {
        Ok(Outcome::Completed(value)) => value,
        other => panic!("the operation completes: {other:?}"),
    }
}

fn stopped<T: std::fmt::Debug>(result: Result<Outcome<T>, impl std::fmt::Debug>) -> Stop {
    match result {
        Ok(Outcome::Stopped(stop)) => stop,
        other => panic!("the operation stops: {other:?}"),
    }
}

#[trace("FR-142-AC-42")]
#[test]
fn scale_and_scale_div_multiply_and_divide_exactly_and_keep_the_unit() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 3, 2, 12);
    let (bounds, storage) = (support::bounds(), support::storage());
    let four = Integer::from(4_i64);
    let three = Integer::from(3_i64);
    let two_thirds = rat(2, 3);
    let quarter = rat(1, 4);
    let cases = [
        (true, QuantityFactor::Integer(&four), rat(6, 1)),
        (true, QuantityFactor::Rational(&two_thirds), rat(1, 1)),
        (false, QuantityFactor::Integer(&three), rat(1, 2)),
        (false, QuantityFactor::Rational(&quarter), rat(6, 1)),
    ];
    for (multiply, factor, expected) in cases {
        let operand = table.resolve(&start).unwrap();
        let operation = if multiply {
            QuantityOperation::Scale(operand, factor)
        } else {
            QuantityOperation::ScaleDiv(operand, factor)
        };
        let result = completed(quantity::evaluate_quantity(operation, &bounds, &storage));
        assert_eq!(result.magnitude(), &expected);
        assert_eq!(result.unit(), start.unit());
    }
}

#[trace("FR-142-AC-42", "FR-137-AC-7")]
#[test]
fn scale_and_scale_div_refuse_an_affine_unit_before_consuming_storage() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 3, 1, 13);
    let bounds = support::bounds();
    let two = Integer::from(2_i64);
    let zero = Integer::zero();
    for (multiply, factor) in [(true, &two), (false, &two), (false, &zero)] {
        let storage = StorageBudget::new(StorageClass::Workspace, 0);
        let operand = table.resolve(&start).unwrap();
        let factor = QuantityFactor::Integer(factor);
        let operation = if multiply {
            QuantityOperation::Scale(operand, factor)
        } else {
            QuantityOperation::ScaleDiv(operand, factor)
        };
        assert_eq!(
            quantity::evaluate_quantity(operation, &bounds, &storage),
            Err(QuantityRefusal::IllTyped(IllTyped {
                cause: IllTypedCause::AffineUnitArithmetic
            }))
        );
        assert_eq!(storage.live(), 0);
    }
}

#[trace("FR-142-AC-42", "FR-137-AC-7")]
#[test]
fn a_zero_scale_div_divisor_is_division_by_zero_before_admission() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 3, 2, 12);
    let bounds = support::bounds();
    let zero_integer = Integer::zero();
    let zero_rational = rat(0, 1);
    for factor in [
        QuantityFactor::Integer(&zero_integer),
        QuantityFactor::Rational(&zero_rational),
    ] {
        let storage = StorageBudget::new(StorageClass::Workspace, 0);
        let operation = QuantityOperation::ScaleDiv(table.resolve(&start).unwrap(), factor);
        assert_eq!(
            stopped(quantity::evaluate_quantity(operation, &bounds, &storage)),
            Stop::Semantic(SemanticStop::Undefined(Undefined::DivisionByZero))
        );
        assert_eq!(storage.live(), 0);
    }
}

#[trace("FR-142-AC-42", "FR-137-AC-7")]
#[test]
fn a_scale_product_over_the_integer_bit_limit_stops_with_integer_bits() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 16, 1, 11);
    let factor = Integer::from(16_i64);
    let mut limits = support::limits();
    limits.integer_bits = 8;
    let stop = stopped(quantity::evaluate_quantity(
        QuantityOperation::Scale(
            table.resolve(&start).unwrap(),
            QuantityFactor::Integer(&factor),
        ),
        &support::bounds_with(limits),
        &support::storage(),
    ));
    assert!(matches!(
        stop,
        Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        }
    ));
}

#[trace("FR-142-AC-42", "FR-137-AC-6")]
#[test]
fn an_edge_count_over_the_unit_edge_limit_stops_before_any_rational_event() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 1, 1, 12);
    let target = table.get(UnitId::Declared(key(11))).unwrap();
    let mut limits = support::limits();
    limits.unit_edges = 0;
    let storage = StorageBudget::new(StorageClass::Workspace, 1 << 30);
    let stop = stopped(quantity::convert_quantity(
        table.resolve(&start).unwrap(),
        target,
        &QuantityTarget::Exact,
        &support::bounds_with(limits),
        &storage,
    ));
    assert_eq!(
        stop,
        Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            bound: 0,
            needed: Needed::Exact(1),
        }
    );
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-6")]
#[test]
fn an_edge_whose_product_exceeds_the_integer_bit_limit_stops_at_that_edge() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 1, 1, 21);
    let target = table.get(UnitId::Declared(key(11))).unwrap();
    let convert = |integer_bits: u64| {
        let mut limits = support::limits();
        limits.integer_bits = integer_bits;
        quantity::convert_quantity(
            table.resolve(&start).unwrap(),
            target,
            &QuantityTarget::Exact,
            &support::bounds_with(limits),
            &support::storage(),
        )
    };
    let needed = |integer_bits: u64| match stopped(convert(integer_bits)) {
        Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound,
            needed: Needed::Exact(needed),
        } => {
            assert_eq!(bound, integer_bits);
            needed
        }
        other => panic!("expected an IntegerBits stop: {other:?}"),
    };
    // The three edges produce 2^40, 2^80 and 2^120, which need 41, 81 and 121 bits.
    assert!(matches!(convert(121), Ok(Outcome::Completed(_))));
    assert_eq!(needed(120), 121, "the third edge stops after two completed");
    assert_eq!(needed(81), 121, "81 bits complete the second edge");
    assert_eq!(needed(80), 81, "80 bits stop the second edge");
    assert_eq!(needed(40), 41, "40 bits stop the first edge");
}

#[trace("FR-142-AC-42", "FR-137-AC-4")]
#[test]
fn an_exact_fit_storage_budget_completes_and_one_byte_less_reports_the_bytes() {
    let table = support::table_of(&graph());
    let start = quantity(&table, 3, 2, 12);
    let target = table.get(UnitId::Declared(key(11))).unwrap();
    let convert = |bound: u64| {
        quantity::convert_quantity(
            table.resolve(&start).unwrap(),
            target,
            &QuantityTarget::Exact,
            &support::bounds(),
            &StorageBudget::new(StorageClass::Workspace, bound),
        )
    };
    let (mut low, mut high) = (0_u64, 1_u64 << 20);
    assert!(matches!(convert(high), Ok(Outcome::Completed(_))));
    while low < high {
        let middle = low + (high - low) / 2;
        if matches!(convert(middle), Ok(Outcome::Completed(_))) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    let exact_fit = high;
    assert!(matches!(convert(exact_fit), Ok(Outcome::Completed(_))));
    let Stop::Physical(PhysicalStop::WorkspaceLimit {
        bound, requested, ..
    }) = stopped(convert(exact_fit - 1))
    else {
        panic!("one byte under the exact fit stops on the workspace bound");
    };
    assert_eq!(bound, exact_fit - 1);
    assert!(matches!(
        requested,
        Needed::Exact(bytes) | Needed::AtLeast(bytes) if bytes > bound
    ));
}

/// A handle cancelled before the call, or tripped by the caller's own
/// callback mid-operation, stops every quantity operation with its cause.
#[trace("FR-137-AC-5")]
#[test]
fn every_quantity_operation_stops_on_a_cancelled_handle() {
    use filament_exact::{Bounds, Cancel, CancelCause, ComparisonOperator};
    let table = support::table_of(&graph());
    let start = quantity(&table, 3, 2, 12);
    let other = quantity(&table, 1, 1, 11);
    let target = table.get(UnitId::Declared(key(11))).unwrap();
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancelled = || {
            let cancel = Cancel::new();
            cancel.cancel(cause);
            Bounds::new(support::limits(), cancel)
        };
        let storage = support::storage();
        let negate = quantity::evaluate_quantity(
            QuantityOperation::Negate(table.resolve(&start).unwrap()),
            &cancelled(),
            &storage,
        );
        let add = quantity::evaluate_quantity(
            QuantityOperation::Add(
                table.resolve(&start).unwrap(),
                table.resolve(&other).unwrap(),
            ),
            &cancelled(),
            &storage,
        );
        let convert = quantity::convert_quantity(
            table.resolve(&start).unwrap(),
            target,
            &QuantityTarget::Exact,
            &cancelled(),
            &storage,
        );
        let compare = quantity::compare_quantity(
            ComparisonOperator::Less,
            table.resolve(&start).unwrap(),
            table.resolve(&other).unwrap(),
            &cancelled(),
            &storage,
        );
        for stop in [
            stopped(negate),
            stopped(add),
            stopped(convert),
            stopped(compare),
        ] {
            assert_eq!(stop, Stop::Cancelled { cause });
        }
        assert_eq!(storage.live(), 0);
    }
}
