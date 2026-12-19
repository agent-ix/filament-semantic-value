// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use filament_exact::accounting_v2::{EventLocus, SelectedAccount};
use filament_exact::{IntegerInterval, ScalarLimits};
use ix_trace_rs::trace;

pub(super) fn limits(limit: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: limit,
        decimal_digits: limit,
        scale_expansion: limit,
        text_input_bytes: limit,
        text_scalars: limit,
        normalized_scalars: limit,
        unit_edges: limit,
        value_occurrences: limit,
        work_units: limit,
        result_units: limit,
        projection_bytes: limit,
    }
}

pub(super) fn event(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition { route: 0, ordinal },
    }
}

#[cfg(test)]
#[test]
#[trace("FR-137-AC-1", "FR-137-AC-6")]
fn checked_integer_conversion_admits_source_before_target() {
    let types = TypeEnvironment::default();
    let units = UnitTable::default();
    let scope = UnitScope::new(&units);
    let bounded =
        |lo: i64, hi: i64| ValueType::Int(IntegerInterval::new(lo.into(), hi.into()).unwrap());
    for (source, source_bounds) in [(ValueType::Integer, None), (bounded(-3, 3), Some((-3, 3)))] {
        for (target, target_bounds) in [(ValueType::Integer, None), (bounded(-2, 2), Some((-2, 2)))]
        {
            let operand = EqualityOperand::converted(source.clone(), target);
            for n in [-4i64, -3, -2, 0, 2, 3, 4] {
                let value = Value::Integer(n.into());
                let mut account = SelectedAccount::new(limits(1024), event(0)).unwrap();
                let mut cursor = account.cursor();
                let actual = operand_value(&types, &operand, &value, &scope, &mut cursor, &event);
                let source_ok = source_bounds.is_none_or(|(lo, hi)| lo <= n && n <= hi);
                let target_ok = target_bounds.is_none_or(|(lo, hi)| lo <= n && n <= hi);
                match actual {
                    Ok(Value::Integer(actual)) => {
                        assert!(source_ok && target_ok);
                        assert_eq!(actual, Integer::from(n));
                    }
                    Err(CheckedValueError::Semantic(Stop::Refused(
                        Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
                        },
                    ))) => assert!(!source_ok),
                    Err(CheckedValueError::Semantic(Stop::Refused(
                        Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
                        },
                    ))) => assert!(source_ok && !target_ok),
                    _ => panic!("unexpected checked integer conversion outcome"),
                }
                assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
            }
        }
    }
}

#[cfg(kani)]
#[trace("FR-137-AC-1", "FR-137-AC-6")]
#[kani::proof]
fn interval_decision() {
    let n = i128::from(kani::any::<i64>());
    let lo: i128 = kani::any();
    let hi: i128 = kani::any();
    kani::assume(lo <= hi);
    let interval =
        core::mem::ManuallyDrop::new(IntegerInterval::new(lo.into(), hi.into()).unwrap());
    let accepted = interval.contains(&n.into());
    assert!(accepted == (lo <= n && n <= hi));
    kani::cover!(accepted);
    kani::cover!(n < lo);
    kani::cover!(n > hi);
}

#[cfg(kani)]
fn unexpected_general_conversion(_: &ValueType, _: &ValueType, _: &UnitScope<'_>) -> bool {
    panic!("integer pair reached the general identity guard")
}

#[cfg(kani)]
fn unexpected_decimal(_: &Integer, _: u64, _: &Integer) -> core::cmp::Ordering {
    panic!("integer conversion entered decimal comparison")
}

/// Static integer conversion eligibility is the interval inclusion relation.
#[cfg(kani)]
#[trace("FR-137-AC-1")]
#[kani::proof]
#[kani::stub(
    crate::declaration::general_equality_conversion,
    unexpected_general_conversion
)]
#[kani::stub(filament_exact::compare_shifted, unexpected_decimal)]
fn integer_conversion_table() {
    use core::mem::ManuallyDrop;
    let (a, b, c, d): (i128, i128, i128, i128) = kani::any();
    kani::assume(a <= b && c <= d);
    let unbounded = ManuallyDrop::new(ValueType::Integer);
    let source = ManuallyDrop::new(ValueType::Int(
        IntegerInterval::new(a.into(), b.into()).unwrap(),
    ));
    let target = ManuallyDrop::new(ValueType::Int(
        IntegerInterval::new(c.into(), d.into()).unwrap(),
    ));
    let table = ManuallyDrop::new(UnitTable::default());
    let units = ManuallyDrop::new(UnitScope::new(&table));
    assert!(admits_equality_conversion(&unbounded, &unbounded, &units));
    assert!(!admits_equality_conversion(&unbounded, &target, &units));
    assert!(admits_equality_conversion(&source, &unbounded, &units));
    let identity = a == c && b == d;
    let included = c <= a && b <= d;
    assert!(admits_equality_conversion(&source, &target, &units) == included);
    kani::cover!(identity);
    kani::cover!(included && !identity);
    kani::cover!(a < c);
    kani::cover!(b > d);
}
