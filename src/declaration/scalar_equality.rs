// SPDX-License-Identifier: AGPL-3.0-or-later
//! From the checked scalar Plan route to Exact. Read results are independent
//! of the incoming values so forwarding the original operands cannot pass.
//! These are propagation probes. Undefined and incomplete need not be
//! reachable for typed scalar inputs. Both reads have only a source type.
use super::*;
use core::{cell::Cell, mem::ManuallyDrop, ptr};
use filament_exact::{CancelCause, Undefined};
use ix_trace_rs::trace;
extern crate std;

#[derive(Clone, Copy)]
struct Read {
    operand: *const EqualityOperand,
    input: *const Value,
    admitted: *const Value,
    stop: u8,
}

#[derive(Clone, Copy)]
struct Calls {
    reads: [Read; 2],
    next: usize,
    integer: bool,
    relation: bool,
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

fn read<'a>(
    _: &TypeEnvironment,
    operand: &EqualityOperand,
    input: &'a Value,
    _: &UnitScope<'_>,
    _: &Bounds,
    _: &StorageBudget,
) -> Result<Cow<'a, Value>, Stop> {
    let mut calls = CALLS.get().unwrap();
    let index = calls.next;
    let current = calls.reads[index];
    assert!(ptr::eq(current.operand, operand) && ptr::eq(current.input, input));
    calls.next += 1;
    CALLS.set(Some(calls));
    match current.stop {
        1 => Err(invariant(
            CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        )),
        2 => Err(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero,
        ))),
        3 => Err(Stop::Cancelled {
            cause: CancelCause::Requested,
        }),
        _ => {
            // Keep a distinct admitted owner alive for the whole proof.
            let value: &'a Value = Box::leak(Box::new(scalar(calls.integer)));
            calls.reads[index].admitted = value;
            CALLS.set(Some(calls));
            Ok(Cow::Borrowed(value))
        }
    }
}

fn planner(left: &Value, right: &Value, _: &Bounds, _: &StorageBudget) -> Outcome<bool> {
    let mut calls = CALLS.get().unwrap();
    assert!(calls.next == 2);
    assert!(ptr::eq(calls.reads[0].admitted, left) && ptr::eq(calls.reads[1].admitted, right));
    calls.next = 3;
    CALLS.set(Some(calls));
    // The Exact selectors establish the one-pair contract. The caller has
    // to handle either relation, independent of how it was obtained.
    Outcome::Completed(calls.relation)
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
        kani::assume(stop <= 3);
        Read {
            operand,
            input,
            admitted: ptr::null(),
            stop,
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
    }));
    let types = ManuallyDrop::new(TypeEnvironment::default());
    let bounds = ManuallyDrop::new(integer_conversion::bounds(u64::MAX));
    let storage = ManuallyDrop::new(integer_conversion::storage());
    let result = ManuallyDrop::new(checked.run(&types, &left, &right, &bounds, &storage));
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
        (Ok(Outcome::Completed(value)), 0) => *value == (relation ^ negate),
        (
            Ok(Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
                Refusal::CheckedInvariant { cause },
            )))),
            1,
        ) => *cause == CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        (
            Ok(Outcome::Stopped(Stop::Semantic(SemanticStop::Undefined(
                Undefined::DivisionByZero,
            )))),
            2,
        ) => true,
        (
            Ok(Outcome::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested,
            })),
            3,
        ) => true,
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
#[kani::stub(crate::declaration::operand_value, read)]
#[kani::stub(filament_exact::planned_equality, planner)]
fn integer_plan() {
    check(true)
}

#[trace("FR-137-AC-1")]
#[kani::proof]
#[kani::stub(filament_exact::ValueArc::drop_inner, unexpected_owner)]
#[kani::stub(crate::declaration::operand_value, read)]
#[kani::stub(filament_exact::planned_equality, planner)]
fn boolean_plan() {
    check(false)
}
