// SPDX-License-Identifier: AGPL-3.0-or-later
//! Membership of carried quantities in their declared carrier grid, in the
//! ordinary and the bounded supplied walks.

mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    CarriedQuantityType, Integer, NumericMembershipOperand, Quantity, QuantityCarrier,
    RationalDomain, RoundingMode, UnitId, Value, ValueType,
};
use filament_semantic_value::declaration::{TypeEnvironment, TypeEnvironmentLimits};
use filament_semantic_value::supplied_membership::{
    BoundedSuppliedAdmissionError, InvalidMembershipCause, MembershipLocus, MembershipPart,
    MembershipPathArena, SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn unit(n: u64) -> UnitId {
    UnitId::Declared(common::node(n))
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

fn quantity(numerator: i64, denominator: i64, unit: UnitId) -> Value {
    Value::Quantity(Quantity::new(
        support::rational_of(Integer::from(numerator), Integer::from(denominator))
            .expect("positive denominator"),
        unit,
    ))
}

fn carried(unit: UnitId, carrier: QuantityCarrier) -> ValueType {
    common::carried_quantity(CarriedQuantityType::new(unit, carrier))
}

fn admits(types: &TypeEnvironment, expected: &ValueType, value: &Value) -> bool {
    types
        .admits(expected, value, &common::bounds(), &common::storage())
        .expect("generous bounds")
}

/// A carried quantity is a member only of its own unit, and its value must fit
/// the declared carrier grid even when the carrier's mode would round.
#[trace("FR-137-AC-2")]
#[test]
fn carried_quantity_admission_checks_unit_and_carrier_grid() {
    let types = environment();
    let decimal = carried(
        unit(91),
        QuantityCarrier::Decimal(support::decimal(
            Integer::from(-100_i64),
            Integer::from(100_i64),
            2,
            2,
            RoundingMode::NearestEven,
        )),
    );
    assert!(admits(&types, &decimal, &quantity(1, 4, unit(91))));
    assert!(
        !admits(&types, &decimal, &quantity(1, 3, unit(91))),
        "1/3 is off the scale-2 grid"
    );
    assert!(
        !admits(&types, &decimal, &quantity(1, 8, unit(91))),
        "1/8 is off the scale-2 grid although the carrier would round it"
    );
    assert!(
        !admits(&types, &decimal, &quantity(1, 4, unit(92))),
        "another unit"
    );
    assert!(
        !admits(&types, &decimal, &quantity(101, 100, unit(91))),
        "above the carrier's upper bound"
    );
    assert!(admits(&types, &decimal, &quantity(1, 1, unit(91))));
    assert!(admits(&types, &decimal, &quantity(-1, 1, unit(91))));
    assert!(!admits(&types, &decimal, &quantity(-101, 100, unit(91))));

    let integer = carried(
        unit(91),
        QuantityCarrier::Integer {
            domain: support::interval(Integer::from(-2_i64), Integer::from(2_i64)),
            rounding: RoundingMode::NearestEven,
        },
    );
    assert!(admits(&types, &integer, &quantity(2, 1, unit(91))));
    assert!(admits(&types, &integer, &quantity(-2, 1, unit(91))));
    assert!(!admits(&types, &integer, &quantity(5, 2, unit(91))));
    assert!(!admits(&types, &integer, &quantity(3, 1, unit(91))));

    let rational = carried(
        unit(91),
        QuantityCarrier::Rational(
            RationalDomain::construct(
                support::interval(Integer::from(-3_i64), Integer::from(7_i64)),
                support::interval(Integer::one(), Integer::from(12_i64)),
                &common::bounds(),
                &common::storage(),
            )
            .expect("valid rational bounds"),
        ),
    );
    assert!(admits(&types, &rational, &quantity(1, 4, unit(91))));
    assert!(!admits(&types, &rational, &quantity(8, 1, unit(91))));
    assert!(!admits(&types, &rational, &quantity(1, 13, unit(91))));
}

fn bounded_walk(
    expected: &ValueType,
    value: &Value,
    limit_bits: u64,
) -> Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>> {
    let mut arena = MembershipPathArena::new().expect("arena");
    let at = MembershipLocus {
        path: arena.root(11),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(1);
    environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        expected,
        value,
        &mut arena,
        at,
        &mut budget,
        &common::bounds(),
        &common::storage(),
        limit_bits,
    )
}

/// Bounded admission reports an oversized carrier endpoint before comparing,
/// and a foreign unit takes precedence over the size of its value.
#[trace("FR-137-AC-2")]
#[test]
fn bounded_carried_quantity_checks_endpoints_and_unit_first() {
    let zero = quantity(0, 1, unit(93));
    for (lower, upper, operand) in [
        (
            Integer::from(-(1_i128 << 8)),
            Integer::one(),
            NumericMembershipOperand::IntegerLower,
        ),
        (
            Integer::from(-1_i64),
            Integer::from(1_i128 << 8),
            NumericMembershipOperand::IntegerUpper,
        ),
    ] {
        let expected = carried(
            unit(93),
            QuantityCarrier::Integer {
                domain: support::interval(lower, upper),
                rounding: RoundingMode::Exact,
            },
        );
        let result = bounded_walk(&expected, &zero, 1);
        let Err(BoundedSuppliedAdmissionError::NumericSize {
            operand: seen,
            measured_bits,
            limit_bits,
            ..
        }) = result
        else {
            panic!("an oversized endpoint is a size stop: {result:?}");
        };
        assert_eq!((seen, measured_bits, limit_bits), (operand, 9, 1));
    }

    let expected = carried(
        unit(93),
        QuantityCarrier::Decimal(support::decimal(
            Integer::from(-100_i64),
            Integer::from(100_i64),
            2,
            2,
            RoundingMode::Exact,
        )),
    );
    let enormous = Integer::from(1_i128 << 100);
    let denominator = Integer::from((1_i128 << 100) + 1);
    let foreign = Value::Quantity(Quantity::new(
        support::rational_of(enormous, denominator).expect("positive denominator"),
        unit(94),
    ));
    let result = bounded_walk(&expected, &foreign, 1);
    assert!(
        matches!(
            result,
            Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::Invalid {
                    cause: InvalidMembershipCause::Type,
                    ..
                }
            ))
        ),
        "{result:?}"
    );
}
