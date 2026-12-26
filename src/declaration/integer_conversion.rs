// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
#[cfg(kani)]
use filament_exact::SemanticStop;
use filament_exact::{Bounds, Cancel, IntegerInterval, StorageBudget, StorageClass, ValueLimits};
use ix_trace_rs::trace;

pub(super) fn bounds(limit: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: limit,
            decimal_digits: limit,
            scale_expansion: limit,
            text_input_bytes: limit,
            text_scalars: limit,
            normalized_scalars: limit,
            unit_edges: limit,
            value_occurrences: limit,
        },
        Cancel::new(),
    )
}

pub(super) fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, u64::MAX)
}

#[cfg(test)]
fn bounded_integer(lo: i64, hi: i64) -> ValueType {
    let (bounds, storage) = (bounds(u64::MAX), storage());
    ValueType::Int(
        IntegerInterval::construct(lo.into(), hi.into(), &bounds, &storage)
            .expect("the fixture interval is ordered"),
    )
}

#[cfg(test)]
#[test]
#[trace("FR-137-AC-1", "FR-137-AC-6")]
fn integer_operand_matches_general_path() {
    let types = TypeEnvironment::default();
    let units = UnitTable::default();
    let scope = UnitScope::new(&units);
    let source_of = |index: usize| match index {
        0 => ValueType::Integer,
        _ => bounded_integer(-3, 3),
    };
    let target_of = |index: usize| match index {
        0 => ValueType::Integer,
        _ => bounded_integer(-2, 2),
    };
    for source in 0..2 {
        for target in 0..2 {
            let operand = EqualityOperand::converted(source_of(source), target_of(target));
            for limit in [u64::MAX] {
                for n in [-4i64, -3, -2, 0, 2, 3, 4] {
                    let value = Value::Integer(n.into());
                    let bounds = bounds(limit);
                    let storage = storage();
                    let scratch = Scratch::new(&bounds, &storage);
                    assert!(integer_operand(&operand, &value, &scratch)
                        .map(|decision| decision.is_some())
                        .unwrap_or(true));
                    let checked =
                        operand_value(&types, &operand, &value, &scope, &bounds, &storage);
                    let expected =
                        general_operand_value(&types, &operand, &value, &scope, &bounds, &storage);
                    match (checked, expected) {
                        (Ok(a), Ok(b)) => match (a.as_value(), b.as_value()) {
                            (Value::Integer(a), Value::Integer(b)) => assert_eq!(a, b),
                            _ => panic!("integer operands stay integers"),
                        },
                        (Err(a), Err(b)) => assert_eq!(a, b),
                        (checked, expected) => panic!(
                            "integer conversion outcome mismatch: {:?} vs {:?} (limit {limit}, n {n}, {source}->{target})",
                            checked.map(|v| matches!(v.as_value(), Value::Integer(_))),
                            expected.map(|v| matches!(v.as_value(), Value::Integer(_)))
                        ),
                    }
                    assert_eq!(storage.live(), 0);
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
    let (bounds, storage) = (bounds(u64::MAX), storage());
    let scratch = Scratch::new(&bounds, &storage);
    for operand in [
        EqualityOperand::typed(ValueType::Integer),
        EqualityOperand::converted(ValueType::Boolean, ValueType::Integer),
        EqualityOperand::converted(ValueType::Integer, ValueType::Boolean),
    ] {
        assert_eq!(integer_operand(&operand, &value, &scratch), Ok(None));
    }
    let operand = EqualityOperand::converted(ValueType::Integer, ValueType::Integer);
    assert_eq!(
        integer_operand(&operand, &Value::Boolean(true), &scratch),
        Ok(None)
    );
}

#[cfg(kani)]
fn unexpected_general<'a>(
    _: &TypeEnvironment,
    _: &EqualityOperand,
    _: &'a Value,
    _: &UnitScope<'_>,
    _: &Bounds,
    _: &StorageBudget,
) -> Result<OperandValue<'a>, Stop> {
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
    let bounds = bounds(u64::MAX);
    let storage = storage();
    let scratch = Scratch::new(&bounds, &storage);
    let interval = core::mem::ManuallyDrop::new(
        IntegerInterval::construct(lo.into(), hi.into(), &bounds, &storage).unwrap(),
    );
    let accepted = integer_admitted(&interval, &n.into(), &scratch).unwrap();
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
    fn admission(
        interval: &IntegerInterval,
        value: &Integer,
        _: &Scratch<'_>,
    ) -> Result<bool, Stop> {
        let [first, second] = NEXT.get();
        let expected = first.unwrap();
        assert!(core::ptr::eq(expected.interval, interval));
        assert!(core::ptr::eq(expected.value, value));
        NEXT.set([second, None]);
        Ok(expected.accepts)
    }

    fn domain() -> ValueType {
        if kani::any() {
            return ValueType::Integer;
        }
        let lo: i128 = kani::any();
        let hi: i128 = kani::any();
        kani::assume(lo <= hi);
        ValueType::Int(
            IntegerInterval::construct(lo.into(), hi.into(), &bounds(u64::MAX), &storage())
                .unwrap(),
        )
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
        let bounds = ManuallyDrop::new(bounds(0));
        let storage = ManuallyDrop::new(storage());
        let actual = ManuallyDrop::new(operand_value(
            &types, &operand, &value, &scope, &bounds, &storage,
        ));
        assert!(matches!(NEXT.get(), [None, None]));
        let agrees = match &*actual {
            Ok(OperandValue::Borrowed(Value::Integer(v))) => {
                source_ok && target_ok && v == &Integer::from(n)
            }
            Err(Stop::Semantic(SemanticStop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
            }))) => !source_ok,
            Err(Stop::Semantic(SemanticStop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
            }))) => source_ok && !target_ok,
            _ => false,
        };
        assert!(agrees && storage.live() == 0);
        kani::cover!(source_ok && target_ok);
        kani::cover!(!source_ok && !target_ok);
        kani::cover!(source_ok && !target_ok);
    }
}

#[cfg(kani)]
fn unexpected_general_conversion(
    _: &ValueType,
    _: &ValueType,
    _: &UnitScope<'_>,
    _: &Scratch<'_>,
) -> Result<bool, Stop> {
    panic!("integer pair reached the general identity guard")
}

#[cfg(kani)]
fn unexpected_decimal(
    _: &Integer,
    _: u64,
    _: &Integer,
    _: &Bounds,
    _: &StorageBudget,
) -> Result<core::cmp::Ordering, Stop> {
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
    let bounds = bounds(u64::MAX);
    let storage = storage();
    let unbounded = ManuallyDrop::new(ValueType::Integer);
    let source = ManuallyDrop::new(ValueType::Int(
        IntegerInterval::construct(a.into(), b.into(), &bounds, &storage).unwrap(),
    ));
    let target = ManuallyDrop::new(ValueType::Int(
        IntegerInterval::construct(c.into(), d.into(), &bounds, &storage).unwrap(),
    ));
    let table = ManuallyDrop::new(UnitTable::default());
    let units = ManuallyDrop::new(UnitScope::new(&table));
    let admits = |source, target| {
        admits_equality_conversion(source, target, &units, &bounds, &storage).unwrap()
    };
    assert!(admits(&unbounded, &unbounded));
    assert!(!admits(&unbounded, &target));
    assert!(admits(&source, &unbounded));
    let identity = a == c && b == d;
    let old = identity || (c <= a && b <= d);
    assert!(admits(&source, &target) == old);
    kani::cover!(identity);
    kani::cover!(old && !identity);
    kani::cover!(a < c);
    kani::cover!(b > d);
}
