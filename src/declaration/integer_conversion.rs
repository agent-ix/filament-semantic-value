// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use filament_exact::{IntegerInterval, ScalarLimits};
use ix_trace_rs::trace;

pub(super) fn meter(limit: u64) -> Meter {
    Meter::new(ScalarLimits {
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
    })
}

#[cfg(test)]
#[test]
#[trace("FR-137-AC-1", "FR-137-AC-6")]
fn integer_operand_matches_general_path() {
    let types = TypeEnvironment::default();
    let units = UnitTable::default();
    let scope = UnitScope::new(&units);
    let bounded =
        |lo: i64, hi: i64| ValueType::Int(IntegerInterval::new(lo.into(), hi.into()).unwrap());
    for source in [ValueType::Integer, bounded(-3, 3)] {
        for target in [ValueType::Integer, bounded(-2, 2)] {
            let operand = EqualityOperand::converted(source.clone(), target);
            for limit in [0, 1, u64::MAX] {
                for n in [-4i64, -3, -2, 0, 2, 3, 4] {
                    let value = Value::Integer(n.into());
                    let (mut actual, mut original) = (meter(limit), meter(limit));
                    assert!(integer_operand(&operand, &value).is_some());
                    let checked = operand_value(&types, &operand, &value, &scope, &mut actual);
                    let expected =
                        general_operand_value(&types, &operand, &value, &scope, &mut original);
                    match (checked, expected) {
                        (Ok(Value::Integer(a)), Ok(Value::Integer(b))) => assert_eq!(a, b),
                        (Err(a), Err(b)) => assert_eq!(a, b),
                        _ => panic!("integer conversion outcome mismatch"),
                    }
                    assert_eq!(actual.admission_count(), 0);
                    assert_eq!(original.admission_count(), 0);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
#[trace("FR-137-AC-1", "FR-137-AC-6")]
fn integer_operand_declines_other_shapes() {
    let value = Value::Integer(1i64.into());
    for operand in [
        EqualityOperand::typed(ValueType::Integer),
        EqualityOperand::converted(ValueType::Boolean, ValueType::Integer),
        EqualityOperand::converted(ValueType::Integer, ValueType::Boolean),
    ] {
        assert!(integer_operand(&operand, &value).is_none());
    }
    let operand = EqualityOperand::converted(ValueType::Integer, ValueType::Integer);
    assert!(integer_operand(&operand, &Value::Boolean(true)).is_none());
}

#[cfg(kani)]
fn unexpected_general(
    _: &TypeEnvironment,
    _: &EqualityOperand,
    _: &Value,
    _: &UnitScope<'_>,
    _: &mut Meter,
) -> Result<Value, Stop> {
    panic!("integer conversion missed the shared dispatch")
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
    let accepted = integer_admitted(&interval, &n.into());
    assert!(accepted == (lo <= n && n <= hi));
    kani::cover!(accepted);
    kani::cover!(n < lo);
    kani::cover!(n > hi);
}

#[cfg(kani)]
mod dispatch {
    use super::*;
    use core::{cell::Cell, mem::ManuallyDrop};
    extern crate std;

    #[derive(Clone, Copy)]
    struct Expected {
        interval: *const IntegerInterval,
        value: *const Integer,
        accepts: bool,
    }
    std::thread_local! {
        static NEXT:Cell<[Option<Expected>;2]>=const{Cell::new([None,None])};
    }
    // Model any answers, including rejection at both intervals. Assert
    // identity of the interval and the value at each actual admission.
    fn admission(interval: &IntegerInterval, value: &Integer) -> bool {
        let [first, second] = NEXT.get();
        let expected = first.unwrap();
        assert!(core::ptr::eq(expected.interval, interval));
        assert!(core::ptr::eq(expected.value, value));
        NEXT.set([second, None]);
        expected.accepts
    }

    fn domain() -> ValueType {
        if kani::any() {
            return ValueType::Integer;
        }
        let lo: i128 = kani::any();
        let hi: i128 = kani::any();
        kani::assume(lo <= hi);
        ValueType::Int(IntegerInterval::new(lo.into(), hi.into()).unwrap())
    }

    #[trace("FR-137-AC-1", "FR-137-AC-6")]
    #[kani::proof]
    #[kani::stub(
        crate::declaration::general_operand_value,
        crate::declaration::integer_conversion::unexpected_general
    )]
    #[kani::stub(crate::declaration::integer_admitted, admission)]
    fn integer_dispatch() {
        let n = i128::from(kani::any::<i64>());
        let operand = ManuallyDrop::new(EqualityOperand::converted(domain(), domain()));
        let value = ManuallyDrop::new(Value::Integer(Integer::from(n)));
        let Value::Integer(integer) = &*value else {
            unreachable!()
        };
        let expected = |ty: &ValueType| match ty {
            ValueType::Integer => None,
            ValueType::Int(interval) => Some(Expected {
                interval,
                value: integer,
                accepts: kani::any(),
            }),
            _ => unreachable!(),
        };
        let source = expected(&operand.source);
        let target = expected(operand.target().unwrap());
        let source_ok = source.is_none_or(|s| s.accepts);
        let target_ok = target.is_none_or(|s| s.accepts);
        NEXT.set(match source {
            Some(s) => [source, if s.accepts { target } else { None }],
            None => [target, None],
        });
        let types = ManuallyDrop::new(TypeEnvironment::default());
        let table = ManuallyDrop::new(UnitTable::default());
        let scope = ManuallyDrop::new(UnitScope::new(&table));
        let mut charges = ManuallyDrop::new(meter(0));
        let actual = ManuallyDrop::new(operand_value(
            &types,
            &operand,
            &value,
            &scope,
            &mut charges,
        ));
        assert!(matches!(NEXT.get(), [None, None]));
        let agrees = match &*actual {
            Ok(Value::Integer(v)) => source_ok && target_ok && v == &Integer::from(n),
            Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
            })) => !source_ok,
            Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
            })) => source_ok && !target_ok,
            _ => false,
        };
        assert!(agrees && charges.admission_count() == 0);
        kani::cover!(source_ok && target_ok);
        kani::cover!(!source_ok && !target_ok);
        kani::cover!(source_ok && !target_ok);
    }
}

#[cfg(kani)]
fn unexpected_general_conversion(_: &ValueType, _: &ValueType, _: &UnitScope<'_>) -> bool {
    panic!("integer pair reached the general identity guard")
}

#[cfg(kani)]
fn unexpected_decimal(_: &Integer, _: u64, _: &Integer) -> core::cmp::Ordering {
    panic!("integer conversion entered decimal comparison")
}

// ValueType identity for two integer intervals compares both endpoints.
// The old table first accepted identical types, then applied the integer
// source inclusion rule. Compute this reference in the mathematical inputs
// so the proof never has to traverse unrelated recursive ValueType variants.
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

    // Fix the type tags at each call site. Only the four arbitrary signed
    // endpoints enter the solver. The old identity guard for Int compares
    // lower and upper endpoints before the ordinary inclusion test.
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
    let old = identity || (c <= a && b <= d);
    assert!(admits_equality_conversion(&source, &target, &units) == old);
    kani::cover!(identity);
    kani::cover!(old && !identity);
    kani::cover!(a < c);
    kani::cover!(b > d);
}
