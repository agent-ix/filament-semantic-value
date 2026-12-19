// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public bounded supplied admission through the production storage path.

mod common;

use filament_exact::{
    form, Bounds, Cancel, CancelCause, CollectionKind, CollectionType, Decimal, DecimalType,
    Integer, IntegerInterval, LimitKind, Needed, OptionValue, Outcome,
    PhysicalStop, RoundingMode, Stop, Value, ValueType,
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
    assert_eq!(
        walk_wide_link(&Bounds::new(limits, Cancel::new())),
        Ok(())
    );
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
