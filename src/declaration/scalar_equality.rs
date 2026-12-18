// SPDX-License-Identifier: AGPL-3.0-or-later
//! From the checked scalar Plan route to Exact. Read results are independent
//! of the incoming values so forwarding the original operands cannot pass.
//! These are propagation probes. Undefined and incomplete need not be
//! reachable for typed scalar inputs. Both reads have only a source type.
use super::*;
use core::{cell::Cell, mem::ManuallyDrop, ptr};
use filament_exact::accounting_v2::{InvalidRequest, PreflightStop, SelectedAccount};
use filament_exact::{
    EqualityV2Error, Undefined, V2Funded, ValueFundingError, ValueFundingRequest,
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
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Cow<'a, Value>, CheckedValueError<E>> {
    let mut calls = CALLS.get().unwrap();
    let index = calls.next;
    let current = calls.reads[index];
    assert!(ptr::eq(current.operand, operand) && ptr::eq(current.input, input));
    calls.next += 1;
    CALLS.set(Some(calls));
    match current.stop {
        1 => Err(invariant(CheckedInvariantCause::EqualityOperandSourceNotAdmitted).into()),
        2 => Err(Stop::Undefined(Undefined::DivisionByZero).into()),
        3 => Err(
            accounting.exact_error(CheckedExactError::Equality(EqualityV2Error::Preflight(
                PreflightStop::Invalid(InvalidRequest::OrdinalOverflow),
            ))),
        ),
        4 => {
            calls.denial = Some(current.token);
            CALLS.set(Some(calls));
            accounting.native(|funding| funding.work(1))?;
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
    _: &mut Cursor<'_>,
    _: impl FnMut(u64) -> EventDescriptor,
    _: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, V2Funded<E, EqualityV2Error>> {
    let mut calls = CALLS.get().unwrap();
    assert!(calls.next == 2);
    assert!(ptr::eq(calls.reads[0].admitted, left) && ptr::eq(calls.reads[1].admitted, right));
    calls.next = 3;
    CALLS.set(Some(calls));
    // The Exact selectors establish the one-pair contract. The caller has
    // to handle either relation, independent of how it was obtained.
    Ok(calls.relation)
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
    let mut account = ManuallyDrop::new(
        SelectedAccount::new(
            integer_conversion::limits(u64::MAX),
            integer_conversion::event(0),
        )
        .unwrap(),
    );
    let mut cursor = account.cursor();
    let mut permit = |_| match CALLS.get().unwrap().denial {
        Some(t) => Err(t),
        None => Ok(()),
    };
    let accounting = CheckedAccounting::new(&mut cursor, &integer_conversion::event, &mut permit);
    let result = ManuallyDrop::new(checked.run_native(&types, &left, &right, &accounting));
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
        (
            Err(CheckedValueError::Semantic(Stop::Refused(Refusal::CheckedInvariant { cause }))),
            1,
        ) => *cause == CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        (Err(CheckedValueError::Semantic(Stop::Undefined(Undefined::DivisionByZero))), 2) => true,
        (
            Err(CheckedValueError::Exact {
                error:
                    CheckedExactError::Equality(EqualityV2Error::Preflight(PreflightStop::Invalid(
                        InvalidRequest::OrdinalOverflow,
                    ))),
                ..
            }),
            3,
        ) => true,
        (Err(CheckedValueError::Native(ValueFundingError::Policy(token))), 4) => {
            *token == failed.token
        }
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
#[kani::stub(crate::declaration::operand_value_accounted, read)]
#[kani::stub(filament_exact::planned_equality_v2_with_funding, planner)]
fn integer_plan() {
    check(true)
}

#[trace("FR-137-AC-1")]
#[kani::proof]
#[kani::stub(filament_exact::ValueArc::drop_inner, unexpected_owner)]
#[kani::stub(crate::declaration::operand_value_accounted, read)]
#[kani::stub(filament_exact::planned_equality_v2_with_funding, planner)]
fn boolean_plan() {
    check(false)
}
