// SPDX-License-Identifier: AGPL-3.0-or-later
//! From the checked scalar Plan route to Exact. Read results are independent
//! of the incoming values so forwarding the original operands cannot pass.
use super::*;
use core::{cell::Cell, mem::ManuallyDrop, ptr};
use filament_exact::{
    EqualityEvaluation, Incomplete, Undefined, ValueFundingError, ValueFundingRequest,
};
use ix_trace_rs::trace;
extern crate std;

#[derive(Clone, Copy)]
struct Read {
    operand: *const EqualityOperand,
    input: *const Value,
    admitted: *const Value,
    stop: u8,
    token: u64,
}

#[derive(Clone, Copy)]
struct Calls {
    reads: [Read; 2],
    next: usize,
    integer: bool,
    relation: bool,
    denial: Option<u64>,
}

std::thread_local! {
    static CALLS:Cell<Option<Calls>>=const{Cell::new(None)};
}

// No scalar operand or modeled stop owns a composite or identity tree.
// A reachable shared-owner drop would invalidate that restriction.
fn unexpected_owner<T: ?Sized>(_: &mut filament_exact::ValueArc<T>) {
    panic!("unexpected shared owner in scalar Plan")
}

fn scalar(integer: bool) -> Value {
    if integer {
        Value::Integer(Integer::from(kani::any::<i64>()))
    } else {
        Value::Boolean(kani::any())
    }
}

fn read<'a, E>(
    _: &TypeEnvironment,
    operand: &EqualityOperand,
    input: &'a Value,
    _: &UnitScope<'_>,
    _: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Cow<'a, Value>, FundedStop<E>> {
    let mut calls = CALLS.get().unwrap();
    let index = calls.next;
    let current = calls.reads[index];
    assert!(ptr::eq(current.operand, operand) && ptr::eq(current.input, input));
    calls.next += 1;
    CALLS.set(Some(calls));
    match current.stop {
        1 => Err(invariant(if index == 0 {
            CheckedInvariantCause::EqualityOperandSourceNotAdmitted
        } else {
            CheckedInvariantCause::EqualityOperandTargetNotAdmitted
        })
        .into()),
        2 => Err(Stop::Undefined(Undefined::DivisionByZero).into()),
        3 => Err(Incomplete {
            limit_kind: LimitKind::WorkUnits,
            limit: current.token,
            consumed: current.token,
            next_charge: Integer::one(),
            charge_point: ChargePoint::EqualityPlanForm,
        }
        .into()),
        4 => {
            calls.denial = Some(current.token);
            CALLS.set(Some(calls));
            funding.work(1)?;
            panic!("caller denial must stop the read")
        }
        _ => {
            // Keep a distinct admitted owner alive for the whole proof.
            let value: &'a Value = Box::leak(Box::new(scalar(calls.integer)));
            calls.reads[index].admitted = value;
            CALLS.set(Some(calls));
            Ok(Cow::Borrowed(value))
        }
    }
}

fn planner<E>(
    left: &Value,
    right: &Value,
    _: &mut Meter,
    _: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<EqualityEvaluation>, ValueFundingError<E>> {
    let mut calls = CALLS.get().unwrap();
    assert!(calls.next == 2);
    assert!(ptr::eq(calls.reads[0].admitted, left) && ptr::eq(calls.reads[1].admitted, right));
    calls.next = 3;
    CALLS.set(Some(calls));
    // The Exact selectors establish the one-pair contract. The caller has
    // to handle either relation, independent of how it was obtained.
    Ok(Outcome::Completed(
        filament_exact::kani_equality::scalar_result(calls.relation),
    ))
}

fn check(integer: bool) {
    let negate: bool = kani::any();
    let ty = || {
        if integer {
            ValueType::Integer
        } else {
            ValueType::Boolean
        }
    };
    let checked = ManuallyDrop::new(CheckedEquality {
        operator: if negate {
            EqualityOperator::NotEqual
        } else {
            EqualityOperator::Equal
        },
        left: EqualityOperand::typed(ty()),
        right: EqualityOperand::typed(ty()),
        schedule: EqualitySchedule::Plan,
        units: UnitTable::default(),
        enum_members: EnumMemberIndex::default(),
    });
    let left = ManuallyDrop::new(scalar(integer));
    let right = ManuallyDrop::new(scalar(integer));
    let expected = |operand: &EqualityOperand, input: &Value| {
        let stop: u8 = kani::any();
        kani::assume(stop <= 4);
        Read {
            operand,
            input,
            admitted: ptr::null(),
            stop,
            token: kani::any(),
        }
    };
    let [a, b] = [
        expected(&checked.left, &left),
        expected(&checked.right, &right),
    ];
    let relation: bool = kani::any();
    CALLS.set(Some(Calls {
        reads: [a, b],
        next: 0,
        integer,
        relation,
        denial: None,
    }));
    let types = ManuallyDrop::new(TypeEnvironment::default());
    let mut meter = ManuallyDrop::new(integer_conversion::meter(u64::MAX));
    let mut permit = |_| match CALLS.get().unwrap().denial {
        Some(t) => Err(t),
        None => Ok(()),
    };
    let funding = NativeFunding::new(&mut permit);
    let result = ManuallyDrop::new(checked.run_native(&types, &left, &right, &mut meter, &funding));
    let failed = if a.stop != 0 { a } else { b };
    let next = CALLS.get().unwrap().next;
    assert!(
        next == if a.stop != 0 {
            1
        } else if b.stop != 0 {
            2
        } else {
            3
        }
    );
    let agrees = match (&*result, failed.stop) {
        (Ok(value), 0) => *value == (relation ^ negate),
        (Err(FundedStop::Semantic(Stop::Refused(Refusal::CheckedInvariant { cause }))), 1) => {
            *cause
                == if a.stop != 0 {
                    CheckedInvariantCause::EqualityOperandSourceNotAdmitted
                } else {
                    CheckedInvariantCause::EqualityOperandTargetNotAdmitted
                }
        }
        (Err(FundedStop::Semantic(Stop::Undefined(Undefined::DivisionByZero))), 2) => true,
        (Err(FundedStop::Semantic(Stop::Incomplete(record))), 3) => {
            record.limit_kind == LimitKind::WorkUnits
                && record.limit == failed.token
                && record.consumed == failed.token
                && record.charge_point == ChargePoint::EqualityPlanForm
                && record.next_charge == Integer::one()
        }
        (Err(FundedStop::Funding(FundingFailure::Caller(token))), 4) => *token == failed.token,
        _ => false,
    };
    assert!(agrees);
    kani::cover!(next == 1);
    kani::cover!(next == 2);
    kani::cover!(next == 3 && !negate && relation);
    kani::cover!(next == 3 && negate && !relation);
}

#[trace("FR-137-AC-1")]
#[kani::proof]
#[kani::stub(filament_exact::ValueArc::drop_inner, unexpected_owner)]
#[kani::stub(crate::declaration::operand_value_native, read)]
#[kani::stub(filament_exact::planned_equality_with_plan_with_funding, planner)]
fn integer_plan() {
    check(true)
}

#[trace("FR-137-AC-1")]
#[kani::proof]
#[kani::stub(filament_exact::ValueArc::drop_inner, unexpected_owner)]
#[kani::stub(crate::declaration::operand_value_native, read)]
#[kani::stub(filament_exact::planned_equality_with_plan_with_funding, planner)]
fn boolean_plan() {
    check(false)
}
