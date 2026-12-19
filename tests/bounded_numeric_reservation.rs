// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public bounded supplied admission through the production storage path.

mod common;

use filament_exact::{
    form, Bounds, Cancel, CancelCause, CollectionKind, CollectionType, Decimal, DecimalType,
    Integer, IntegerInterval, LimitKind, Needed, OptionValue, Outcome, PhysicalStop, RoundingMode,
    Stop, Value, ValueType,
};
use filament_semantic_value::declaration::{TypeEnvironment, TypeEnvironmentLimits};
use filament_semantic_value::supplied_membership::{
    BoundedSuppliedAdmissionError, InvalidMembershipCause, MembershipLocus, MembershipPart,
    MembershipPathArena, PathStep, SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

fn domain() -> DecimalType {
    DecimalType::from_bounds(
        Integer::from(0_i64),
        Integer::from(9_i64),
        0,
        0,
        RoundingMode::Exact,
        &common::bounds(),
        &common::storage(),
    )
    .expect("bounded Decimal bounds")
    .expect("bounded Decimal declaration")
}

fn sequence_type() -> CollectionType {
    CollectionType::new(CollectionKind::Sequence, ValueType::Decimal(domain()), None)
}

/// Trace: FR-109-AC-5
#[trace("TC-908", "FR-109-AC-5")]
#[test]
fn bounded_decimal_worklist_denial_reports_bytes_and_retry_succeeds() {
    let environment = TypeEnvironment::bounded(
        [],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("empty environment admits");
    let expected = common::collection(sequence_type());
    let Outcome::Completed(value) = form(
        &sequence_type(),
        vec![Value::Decimal(
            Decimal::from_coefficient(
                Integer::from(3_i64),
                0,
                &common::bounds(),
                &common::storage(),
            )
            .expect("fixture decimal"),
        )],
        &common::bounds(),
        &common::storage(),
    ) else {
        panic!("the one element sequence forms");
    };
    let mut arena = MembershipPathArena::new().expect("arena");
    let at = MembershipLocus {
        path: arena.root(4),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(4);
    let none = common::storage_of(0);
    let denied = environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &expected,
        &value,
        &mut arena,
        at,
        &mut budget,
        &common::bounds(),
        &none,
        4,
    );
    let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
        stop:
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound: 0,
                requested: Needed::Exact(needed),
                ..
            }),
        locus,
    })) = denied
    else {
        panic!("expected a measured worklist stop in bytes: {denied:?}");
    };
    assert!(needed > 0);
    assert_eq!(none.live(), 0);
    let resolved = arena.resolve(locus).expect("rooted denial locus");
    assert_eq!(resolved.argument(), 4);
    assert!(matches!(
        resolved.part(),
        MembershipPart::Child(PathStep::CollectionElement(_))
    ));
    assert_eq!(resolved.steps_from_leaf().count(), 0);

    let mut retry_arena = MembershipPathArena::new().expect("retry arena");
    let retry_at = MembershipLocus {
        path: retry_arena.root(4),
        part: MembershipPart::Value,
    };
    let mut retry_budget = SuppliedMembershipBudget::new(64);
    let mut bound = needed;
    loop {
        let fits = common::storage_of(bound);
        match environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut retry_arena,
            retry_at,
            &mut retry_budget,
            &common::bounds(),
            &fits,
            4,
        ) {
            Ok(()) => {
                assert_eq!(fits.live(), 0);
                break;
            }
            Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
                stop:
                    Stop::Physical(PhysicalStop::WorkspaceLimit {
                        requested: Needed::Exact(next),
                        ..
                    }),
                ..
            })) if next > bound => bound = next,
            Err(other) => panic!("unexpected stop {other:?}"),
        }
    }
}

fn wide_interval_option() -> ValueType {
    common::option(ValueType::Int(
        IntegerInterval::construct(
            Integer::from(0_i64),
            Integer::from(1_i128 << 100),
            &common::bounds(),
            &common::storage(),
        )
        .expect("wide interval"),
    ))
}

fn walk_wide_link(
    bounds: &Bounds,
) -> Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>> {
    let environment = TypeEnvironment::bounded(
        [],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("empty environment admits");
    let Outcome::Completed(value) = OptionValue::construct(
        ValueType::Int(
            IntegerInterval::construct(
                Integer::from(0_i64),
                Integer::from(1_i128 << 100),
                &common::bounds(),
                &common::storage(),
            )
            .expect("wide interval"),
        ),
        None,
        &common::bounds(),
        &common::storage(),
    ) else {
        panic!("an empty option forms");
    };
    let mut arena = MembershipPathArena::new().expect("arena");
    let at = MembershipLocus {
        path: arena.root(4),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(64);
    environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &wide_interval_option(),
        &value,
        &mut arena,
        at,
        &mut budget,
        bounds,
        &common::storage(),
        4,
    )
}

/// A retained Int link endpoint wider than the bounds' integer limit stops
/// as the kernel `IntegerBits` stop; at the limit the same link completes.
#[trace("FR-117-AC-2")]
#[test]
fn retained_numeric_type_link_over_the_integer_bit_bound_stops_with_integer_bits() {
    let mut limits = common::limits();
    limits.integer_bits = 100;
    let bounds = Bounds::new(limits, Cancel::new());
    let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
        stop:
            Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 100,
                needed: Needed::Exact(101),
            },
        ..
    })) = walk_wide_link(&bounds)
    else {
        panic!("expected the IntegerBits stop naming 101 bits");
    };
    limits.integer_bits = 101;
    assert_eq!(walk_wide_link(&Bounds::new(limits, Cancel::new())), Ok(()));
}

/// A cancelled handle stops the retained numeric type link with its recorded
/// cause and never as a value limit.
#[trace("FR-117-AC-3")]
#[test]
fn retained_numeric_type_link_comparison_reports_cancellation_through_stop() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let result = walk_wide_link(&common::bounds_with(&cancel));
    let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
        stop: Stop::Cancelled { cause },
        ..
    })) = result
    else {
        panic!("expected the recorded cancellation: {result:?}");
    };
    assert_eq!(cause, CancelCause::Deadline);
}

fn decimal_value(coefficient: i64) -> Value {
    Value::Decimal(
        Decimal::from_coefficient(
            Integer::from(coefficient),
            0,
            &common::bounds(),
            &common::storage(),
        )
        .expect("fixture decimal"),
    )
}

type Admitted = Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>>;

fn admit_decimal(
    value: &Value,
    budget: &mut SuppliedMembershipBudget,
    bounds: &Bounds,
) -> (Admitted, MembershipPathArena, MembershipLocus) {
    let environment = TypeEnvironment::bounded(
        [],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("empty environment admits");
    let mut arena = MembershipPathArena::new().expect("arena");
    let at = MembershipLocus {
        path: arena.root(2),
        part: MembershipPart::Value,
    };
    let result = environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &ValueType::Decimal(domain()),
        value,
        &mut arena,
        at,
        budget,
        bounds,
        &common::storage(),
        64,
    );
    (result, arena, at)
}

/// A Decimal membership call at its owning value-visit event spends one
/// cumulative budget, admits both inclusive bounds, refuses a nonmember at the
/// value, stops at N-1 on the denied event's locus without spending it, and
/// reports cancellation at the owning locus with nothing admitted.
#[trace("TC-908", "FR-109-AC-8", "FR-122-AC-2")]
#[test]
fn decimal_membership_spends_one_budget_and_keeps_its_phase_and_locus() {
    let bounds = common::bounds();
    let spent_for = |value: &Value| {
        let mut budget = SuppliedMembershipBudget::new(64);
        let (result, ..) = admit_decimal(value, &mut budget, &bounds);
        (result, budget.spent())
    };
    let (member, needed) = spent_for(&decimal_value(0));
    assert_eq!(member, Ok(()));
    assert!(needed > 0, "the visit spends at least one event");
    assert_eq!(
        spent_for(&decimal_value(9)),
        (Ok(()), needed),
        "inclusive upper"
    );

    let (outside, spent) = spent_for(&decimal_value(10));
    let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Invalid {
        locus,
        ..
    })) = outside
    else {
        panic!("a nonmember is invalid, not a stop: {outside:?}");
    };
    assert_eq!(locus.part, MembershipPart::Value);
    assert!(spent <= needed, "the refusal spends no more than a member");

    let mut tight = SuppliedMembershipBudget::new(needed - 1);
    let (result, arena, at) = admit_decimal(&decimal_value(3), &mut tight, &bounds);
    let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Limit {
        ceiling,
        spent,
        requested,
        locus,
        ..
    })) = result
    else {
        panic!("N-1 stops on the budget: {result:?}");
    };
    assert_eq!((ceiling, spent, requested), (needed - 1, needed - 1, 1));
    assert_eq!(tight.spent(), needed - 1, "the denied event is not spent");
    assert_eq!(arena.resolve(locus).expect("rooted").argument(), 2);
    let _ = at;

    // Across arguments: a second argument continues the same cumulative budget.
    let mut shared = SuppliedMembershipBudget::new(2 * needed - 1);
    assert_eq!(
        admit_decimal(&decimal_value(1), &mut shared, &bounds).0,
        Ok(())
    );
    assert_eq!(shared.spent(), needed);
    let (second, ..) = admit_decimal(&decimal_value(2), &mut shared, &bounds);
    assert!(matches!(
        second,
        Err(BoundedSuppliedAdmissionError::Admission(
            SuppliedAdmissionError::Limit { spent, .. }
        )) if spent == 2 * needed - 1
    ));
    assert_eq!(
        shared.spent(),
        2 * needed - 1,
        "the denied event is not spent"
    );

    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = Cancel::new();
        cancel.cancel(cause);
        let cancelled = Bounds::new(common::limits(), cancel);
        let mut budget = SuppliedMembershipBudget::new(64);
        let (result, arena, _) = admit_decimal(&decimal_value(3), &mut budget, &cancelled);
        let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
            stop,
            locus,
        })) = result
        else {
            panic!("cancellation stops the admission: {result:?}");
        };
        assert_eq!(stop, Stop::Cancelled { cause });
        assert_eq!(arena.resolve(locus).expect("rooted").argument(), 2);
        assert_eq!(
            result_phase(&Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::Stopped { stop, locus }
            ))),
            filament_semantic_value::supplied_membership::SuppliedAdmissionPhase::Membership
        );
    }
}

fn result_phase(
    result: &Admitted,
) -> filament_semantic_value::supplied_membership::SuppliedAdmissionPhase {
    result.as_ref().expect_err("a stop").phase()
}
