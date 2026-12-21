// SPDX-License-Identifier: AGPL-3.0-or-later
//! Retained Int, Rational and Decimal type links compared by the supplied
//! admission walk: one event per compared pair, the caller's integer-bit limit
//! as the size bound, cancellation, and the refusal without a numeric ceiling.

mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    Bounds, Cancel, CancelCause, Integer, LimitKind, Needed, OptionValue, Outcome, RationalDomain,
    RoundingMode, Stop, Value, ValueType,
};
use filament_semantic_value::declaration::{TypeEnvironment, TypeEnvironmentLimits};
use filament_semantic_value::supplied_membership::{
    BoundedSuppliedAdmissionError, InvalidMembershipCause, MembershipLocus, MembershipPart,
    MembershipPathArena, SuppliedAdmissionError, SuppliedMembershipBudget, UnsupportedHelperFamily,
};
use ix_trace_rs::trace;

type Make = fn(u32) -> ValueType;

fn power(bits: u32) -> Integer {
    Integer::from(1_i128 << bits)
}

fn int(bits: u32) -> ValueType {
    ValueType::Int(support::interval(Integer::from(0_i64), power(bits)))
}

fn rational(bits: u32) -> ValueType {
    ValueType::Rational(
        RationalDomain::construct(
            support::interval(Integer::from(0_i64), power(bits)),
            support::interval(Integer::one(), Integer::from(2_i64)),
            &common::bounds(),
            &common::storage(),
        )
        .expect("rational domain"),
    )
}

fn decimal(bits: u32) -> ValueType {
    ValueType::Decimal(support::decimal(
        Integer::from(0_i64),
        power(bits),
        0,
        0,
        RoundingMode::Exact,
    ))
}

fn environment() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("an empty environment admits")
}

fn empty_option(payload_type: ValueType) -> Value {
    match OptionValue::construct(payload_type, None, &common::bounds(), &common::storage()) {
        Outcome::Completed(value) => value,
        Outcome::Stopped(stop) => panic!("the fixture option stopped: {stop:?}"),
    }
}

fn limited(integer_bits: u64, cancel: &Cancel) -> Bounds {
    let mut limits = support::limits();
    limits.integer_bits = integer_bits;
    Bounds::new(limits, cancel.clone())
}

fn link(root: &MembershipLocus, ordinal: u64) -> MembershipLocus {
    MembershipLocus {
        path: root.path,
        part: MembershipPart::TypeLink(ordinal),
    }
}

struct Walk {
    result: Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>>,
    spent: u64,
    root: MembershipLocus,
}

/// `Option<expected>` against an empty option retaining `actual`, with an
/// event ceiling and the supplied numeric ceiling `b`.
fn bounded(expected: ValueType, actual: ValueType, events: u64, bounds: &Bounds) -> Walk {
    let mut arena = MembershipPathArena::new().expect("arena");
    let root = MembershipLocus {
        path: arena.root(5),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(events);
    let result = environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &common::option(expected),
        &empty_option(actual),
        &mut arena,
        root,
        &mut budget,
        bounds,
        &common::storage(),
        64,
    );
    Walk {
        result,
        spent: budget.spent(),
        root,
    }
}

fn plain(expected: ValueType, actual: ValueType, events: u64, cancel: &Cancel) -> Walk {
    let mut arena = MembershipPathArena::new().expect("arena");
    let root = MembershipLocus {
        path: arena.root(5),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(events);
    let result = environment()
        .admit_supplied::<InvalidMembershipCause>(
            &common::option(expected),
            &empty_option(actual),
            &mut arena,
            root,
            &mut budget,
            &common::bounds_with(cancel),
            &common::storage(),
        )
        .map_err(BoundedSuppliedAdmissionError::Admission);
    Walk {
        result,
        spent: budget.spent(),
        root,
    }
}

const FAMILIES: [(Make, &str); 3] = [(int, "Int"), (rational, "Rational"), (decimal, "Decimal")];

fn size_stop(bound: u64, needed: u64) -> Stop {
    Stop::ValueLimit {
        limit: LimitKind::IntegerBits,
        bound,
        needed: Needed::Exact(needed),
    }
}

/// An `Option` payload link is one event after the value visit: equal domains
/// complete, a differing domain is an invalid type at the link, and a ceiling
/// one short denies the link event before the comparison can run.
#[trace("FR-117-AC-1", "FR-118-AC-1")]
#[test]
fn a_paired_numeric_type_link_is_one_event_and_the_denied_event_prevents_the_comparison() {
    for (make, name) in FAMILIES {
        let bounds = common::bounds();
        let equal = bounded(make(8), make(8), 2, &bounds);
        assert_eq!(equal.result, Ok(()), "{name}");
        assert_eq!(equal.spent, 2, "{name}: the visit and the one pair");

        let unequal = bounded(make(8), make(9), 2, &bounds);
        assert_eq!(
            unequal.result,
            Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::Invalid {
                    cause: InvalidMembershipCause::Type,
                    locus: link(&unequal.root, 0),
                }
            )),
            "{name}"
        );
        assert_eq!(unequal.spent, 2, "{name}");

        // An integer-bit limit under the endpoints would stop the comparison
        // if it ran: at N - 1 events the denied link event stops first.
        let tight = limited(4, &Cancel::new());
        let denied = bounded(make(8), make(8), 1, &tight);
        let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Limit {
            ceiling: 1,
            spent: 1,
            requested: 1,
            locus,
            ..
        })) = denied.result
        else {
            panic!(
                "{name}: the denied link event is a limit stop: {:?}",
                denied.result
            );
        };
        assert_eq!(locus, link(&denied.root, 0), "{name}");
        assert_eq!(denied.spent, 1, "{name}");
        // At N events the comparison runs and meets the size limit.
        let entered = bounded(make(8), make(8), 2, &tight);
        assert!(
            matches!(
                entered.result,
                Err(BoundedSuppliedAdmissionError::Admission(
                    SuppliedAdmissionError::Stopped {
                        stop: Stop::ValueLimit { .. },
                        ..
                    }
                ))
            ),
            "{name}: {:?}",
            entered.result
        );
        assert_eq!(entered.spent, 2, "{name}");
    }
}

/// The caller's integer-bit limit bounds every endpoint on both sides: at the
/// limit the link completes, one bit over on either side stops with the
/// kernel limit naming the measured bits, never as unequal or event
/// exhaustion. A zero endpoint is one bit.
#[trace("FR-117-AC-2", "FR-118-AC-2")]
#[test]
fn a_numeric_type_link_endpoint_over_the_integer_bit_limit_stops_with_integer_bits() {
    for (make, name) in FAMILIES {
        // An endpoint of `2^(k - 1)` has `k` bits.
        let at_limit = limited(9, &Cancel::new());
        assert_eq!(
            bounded(make(8), make(8), 2, &at_limit).result,
            Ok(()),
            "{name}: 9 bits complete at 9"
        );
        for (expected_bits, actual_bits) in [(9, 8), (8, 9)] {
            let walk = bounded(make(expected_bits), make(actual_bits), 2, &at_limit);
            let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
                stop,
                locus,
            })) = walk.result
            else {
                panic!(
                    "{name}: an endpoint over the limit stops: {:?}",
                    walk.result
                );
            };
            assert_eq!(
                stop,
                size_stop(9, 10),
                "{name} ({expected_bits}, {actual_bits})"
            );
            assert_eq!(locus, link(&walk.root, 0), "{name}");
        }
        // Zero is one bit: a limit of one admits the zero-only domain.
        let zero = |bits: u32| match make(bits) {
            ValueType::Int(_) => {
                ValueType::Int(support::interval(Integer::zero(), Integer::zero()))
            }
            ValueType::Rational(_) => ValueType::Rational(
                RationalDomain::construct(
                    support::interval(Integer::zero(), Integer::zero()),
                    support::interval(Integer::one(), Integer::one()),
                    &common::bounds(),
                    &common::storage(),
                )
                .expect("rational domain"),
            ),
            _ => ValueType::Decimal(support::decimal(
                Integer::zero(),
                Integer::zero(),
                0,
                0,
                RoundingMode::Exact,
            )),
        };
        assert_eq!(
            bounded(zero(0), zero(0), 2, &limited(1, &Cancel::new())).result,
            Ok(()),
            "{name}: zero endpoints are one bit"
        );
        let walk = bounded(zero(0), zero(0), 2, &limited(0, &Cancel::new()));
        assert!(
            matches!(
                walk.result,
                Err(BoundedSuppliedAdmissionError::Admission(
                    SuppliedAdmissionError::Stopped {
                        stop: Stop::ValueLimit { bound: 0, .. },
                        ..
                    }
                ))
            ),
            "{name}: {:?}",
            walk.result
        );
    }
}

/// A cancelled handle stops the comparison with its recorded cause at the
/// link, retaining the cumulative spend of the earlier events.
#[trace("FR-117-AC-3", "FR-118-AC-3")]
#[test]
fn a_cancelled_handle_stops_a_numeric_type_link_with_its_cause() {
    for (make, name) in FAMILIES {
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let cancel = Cancel::new();
            cancel.cancel(cause);
            let walk = bounded(make(8), make(8), 8, &limited(1 << 20, &cancel));
            let Err(BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
                stop: Stop::Cancelled { cause: seen },
                ..
            })) = walk.result
            else {
                panic!("{name}: cancellation is the stop: {:?}", walk.result);
            };
            assert_eq!(seen, cause, "{name}");
            assert!(
                walk.spent <= 2,
                "{name}: no work past the cancelled boundary"
            );
        }
    }
}

/// Without a numeric ceiling a paired link is the unsupported helper at its
/// locus after one event; event denial and cancellation keep their precedence.
#[trace("FR-117-AC-4", "FR-118-AC-4", "FR-122-AC-3")]
#[test]
fn a_paired_numeric_type_link_without_a_ceiling_is_the_unsupported_helper() {
    for (make, name, family) in [
        (int as Make, "Int", UnsupportedHelperFamily::NumericDomain),
        (rational, "Rational", UnsupportedHelperFamily::NumericDomain),
        (decimal, "Decimal", UnsupportedHelperFamily::DecimalDomain),
    ] {
        let cancel = Cancel::new();
        let walk = plain(make(8), make(8), 8, &cancel);
        assert_eq!(
            walk.result,
            Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::UnsupportedHelper {
                    family,
                    locus: link(&walk.root, 0),
                }
            )),
            "{name}"
        );
        assert_eq!(walk.spent, 2, "{name}: after the one link event");

        let denied = plain(make(8), make(8), 1, &cancel);
        assert!(
            matches!(
                denied.result,
                Err(BoundedSuppliedAdmissionError::Admission(
                    SuppliedAdmissionError::Limit { .. }
                ))
            ),
            "{name}: the event denial precedes the unsupported helper"
        );

        let cancelled = Cancel::new();
        cancelled.cancel(CancelCause::Requested);
        let walk = plain(make(8), make(8), 8, &cancelled);
        assert!(
            matches!(
                walk.result,
                Err(BoundedSuppliedAdmissionError::Admission(
                    SuppliedAdmissionError::Stopped {
                        stop: Stop::Cancelled { .. },
                        ..
                    }
                ))
            ),
            "{name}: cancellation precedes the unsupported helper: {:?}",
            walk.result
        );
    }
}
