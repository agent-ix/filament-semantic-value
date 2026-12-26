// SPDX-License-Identifier: AGPL-3.0-or-later
//! A declared numeric domain's endpoints belong to the admitted declaration:
//! only the checked value's own parts are charged to the caller's
//! `integer_bits` on every route that checks the domain under the caller's
//! kernel bounds (FR-109-AC-12).

mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    Bounds, CarriedQuantityType, CheckedInvariantCause, Decimal, Integer, LimitKind, Needed,
    Quantity, QuantityCarrier, RationalDomain, Refusal, RoundingMode, SemanticStop, Stop, UnitId,
    Value, ValueLimits, ValueType,
};
use filament_semantic_value::declaration::{
    operand_value, EnvironmentError, EqualityOperand, TypeEnvironment, TypeEnvironmentLimits,
};
use filament_semantic_value::quantity::{UnitScope, UnitTable};
use filament_semantic_value::supplied_membership::InvalidMembershipCause;
use filament_semantic_value::supplied_stop::{
    AttemptedCount, SuppliedCause, SuppliedFailure, SuppliedLimit, SuppliedLimitKind,
    SuppliedLimits, SuppliedNumericOperand, SuppliedPhase, SuppliedRun,
};
use ix_trace_rs::trace;

/// The caller's bounds, with `integer_bits` at `bits` and every other limit
/// out of reach.
fn bounds_at(bits: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: bits,
            ..common::limits()
        },
        filament_exact::Cancel::new(),
    )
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

/// `Decimal[lower, upper; 0, 0; exact]`.
fn decimal_type(lower: i64, upper: i64) -> ValueType {
    ValueType::Decimal(support::decimal(
        Integer::from(lower),
        Integer::from(upper),
        0,
        0,
        RoundingMode::Exact,
    ))
}

/// Admit `value` as the only supplied argument under `integer_bits` `bits`.
fn supplied(expected: &ValueType, value: &Value, bits: u64) -> Result<(), SuppliedFailure> {
    let mut run = SuppliedRun::new(
        SuppliedLimits::default(),
        bounds_at(bits),
        common::storage(),
    )
    .expect("a supplied run");
    run.admit(SuppliedPhase::Admission, 0, &environment(), expected, value)
}

fn supplied_with_magnitude_limit(
    expected: &ValueType,
    value: &Value,
    bits: u64,
) -> Result<(), SuppliedFailure> {
    let mut run = SuppliedRun::new(
        SuppliedLimits::default().with_numeric_magnitude_bits(bits),
        common::bounds(),
        common::storage(),
    )
    .expect("a supplied run");
    run.admit(SuppliedPhase::Admission, 0, &environment(), expected, value)
}

fn integer_bits_stop(bound: u64, needed: u64) -> SuppliedLimit {
    SuppliedLimit {
        limit_kind: SuppliedLimitKind::Value(LimitKind::IntegerBits),
        limit: bound,
        next_charge: needed,
        counter: AttemptedCount::Count(needed),
        operand: None,
    }
}

fn cause(failure: SuppliedFailure) -> SuppliedCause {
    match failure {
        SuppliedFailure::Stop(stop) => stop.cause,
        other => panic!("a supplied-phase stop, got {other:?}"),
    }
}

/// A supplied Decimal argument of at most L bits is decided against a domain
/// whose endpoints need more than L bits; a coefficient of L + 1 bits is the
/// kernel `integer_bits` stop, labelled as that limit.
#[trace("FR-109-AC-12", "FR-126-AC-10", "TC-908", "FSpec-TC-185")]
#[test]
fn a_supplied_decimal_charges_only_its_own_coefficient() {
    // Endpoints of 11 bits under an 8-bit caller limit (TC-185 D15's shape).
    let wide = decimal_type(-1024, 1024);
    assert_eq!(supplied(&wide, &decimal_value(5), 8), Ok(()));
    assert_eq!(supplied(&wide, &decimal_value(-255), 8), Ok(()));

    // Inside the caller limit but outside the declared domain.
    let high = decimal_type(512, 1024);
    assert_eq!(
        cause(supplied(&high, &decimal_value(100), 8).expect_err("out of domain")),
        SuppliedCause::Input {
            refusal: filament_semantic_value::call::InputRefusal::WrongValueKind { parameter: 0 },
            membership: Some(InvalidMembershipCause::Payload),
        }
    );

    assert_eq!(
        cause(supplied(&wide, &decimal_value(300), 8).expect_err("a 9-bit coefficient")),
        SuppliedCause::Limit(integer_bits_stop(8, 9))
    );
}

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn unit() -> UnitId {
    UnitId::Declared(common::node(95))
}

fn quantity(numerator: i64, denominator: i64) -> Value {
    Value::Quantity(Quantity::new(
        support::rational_of(Integer::from(numerator), Integer::from(denominator))
            .expect("positive denominator"),
        unit(),
    ))
}

fn carried(carrier: QuantityCarrier) -> ValueType {
    common::carried_quantity(CarriedQuantityType::new(unit(), carrier))
}

fn integer_carrier(lower: i64, upper: i64) -> ValueType {
    carried(QuantityCarrier::Integer {
        domain: support::interval(Integer::from(lower), Integer::from(upper)),
        rounding: RoundingMode::Exact,
    })
}

fn rational_carrier(numerator: (i64, i64), denominator: (i64, i64)) -> ValueType {
    carried(QuantityCarrier::Rational(
        RationalDomain::construct(
            support::interval(Integer::from(numerator.0), Integer::from(numerator.1)),
            support::interval(Integer::from(denominator.0), Integer::from(denominator.1)),
            &common::bounds(),
            &common::storage(),
        )
        .expect("valid rational bounds"),
    ))
}

/// The ordinary walk under `integer_bits` `bits`.
fn ordinary(expected: &ValueType, value: &Value, bits: u64) -> Result<bool, EnvironmentError> {
    environment().admits(expected, value, &bounds_at(bits), &common::storage())
}

fn integer_bits(bound: u64, needed: u64) -> EnvironmentError {
    EnvironmentError::Stopped(Stop::ValueLimit {
        limit: LimitKind::IntegerBits,
        bound,
        needed: Needed::Exact(needed),
    })
}

/// An integer or rational carried quantity of at most L bits is decided
/// against a carrier whose endpoints need more than L bits; a value part of
/// L + 1 bits stops on `integer_bits`.
#[trace("FR-109-AC-12", "TC-908")]
#[test]
fn a_carried_quantity_charges_only_its_own_parts() {
    let wide = integer_carrier(-256, 256);
    assert_eq!(ordinary(&wide, &quantity(5, 1), 3), Ok(true));
    assert_eq!(
        ordinary(&integer_carrier(8, 256), &quantity(7, 1), 3),
        Ok(false)
    );
    assert_eq!(ordinary(&wide, &quantity(9, 1), 3), Err(integer_bits(3, 4)));

    let wide = rational_carrier((-256, 256), (1, 256));
    assert_eq!(ordinary(&wide, &quantity(1, 4), 3), Ok(true));
    assert_eq!(supplied(&wide, &quantity(1, 4), 3), Ok(()));
    assert_eq!(
        ordinary(&rational_carrier((8, 256), (1, 256)), &quantity(1, 2), 3),
        Ok(false)
    );
    assert!(matches!(
        cause(supplied(
            &rational_carrier((8, 256), (1, 256)),
            &quantity(1, 2),
            3,
        )
        .expect_err("outside rational carrier")),
        SuppliedCause::Input {
            refusal: filament_semantic_value::call::InputRefusal::WrongValueKind { parameter: 0 },
            membership: Some(InvalidMembershipCause::Payload),
        }
    ));
    let numerator_limited = cause(
        supplied_with_magnitude_limit(&rational_carrier((-256, 256), (1, 2)), &quantity(1, 2), 3)
            .expect_err("numerator endpoint exceeds supplied magnitude limit"),
    );
    assert_eq!(
        numerator_limited,
        SuppliedCause::Limit(SuppliedLimit {
            limit_kind: SuppliedLimitKind::NumericMagnitudeBits,
            limit: 3,
            next_charge: 9,
            counter: AttemptedCount::Count(9),
            operand: Some(SuppliedNumericOperand::Value(
                filament_exact::NumericMembershipOperand::RationalNumeratorLower,
            )),
        })
    );
    let denominator_limited = cause(
        supplied_with_magnitude_limit(&rational_carrier((-1, 1), (1, 256)), &quantity(1, 2), 3)
            .expect_err("denominator endpoint exceeds supplied magnitude limit"),
    );
    assert_eq!(
        denominator_limited,
        SuppliedCause::Limit(SuppliedLimit {
            limit_kind: SuppliedLimitKind::NumericMagnitudeBits,
            limit: 3,
            next_charge: 9,
            counter: AttemptedCount::Count(9),
            operand: Some(SuppliedNumericOperand::Value(
                filament_exact::NumericMembershipOperand::RationalDenominatorUpper,
            )),
        })
    );
    assert_eq!(ordinary(&wide, &quantity(1, 9), 3), Err(integer_bits(3, 4)));
}

/// The ordinary walk decides a Decimal domain without charging its endpoints
/// to `integer_bits`, as the supplied walk does.
#[trace("FR-109-AC-12", "TC-908")]
#[test]
fn an_ordinary_decimal_never_stops_on_an_endpoint() {
    assert_eq!(
        ordinary(&decimal_type(-1024, 1024), &decimal_value(5), 8),
        Ok(true)
    );
    assert_eq!(
        ordinary(&decimal_type(512, 1024), &decimal_value(100), 8),
        Ok(false)
    );
}

/// An equality operand converted between integer intervals charges only the
/// operand value to `integer_bits`; its declared source and target intervals
/// only widen the comparison.
#[trace("FR-109-AC-12", "TC-908")]
#[test]
fn an_equality_operand_charges_only_its_value() {
    let int = |lower: i64, upper: i64| {
        ValueType::Int(support::interval(
            Integer::from(lower),
            Integer::from(upper),
        ))
    };
    let units = UnitTable::default();
    let check = |source: ValueType, target: ValueType, value: i64| {
        operand_value(
            &environment(),
            &EqualityOperand::converted(source, target),
            &Value::Integer(Integer::from(value)),
            &UnitScope::new(&units),
            &bounds_at(3),
            &common::storage(),
        )
        .map(|_| ())
    };
    let invariant = |cause| {
        Err(Stop::Semantic(SemanticStop::Refused(
            Refusal::CheckedInvariant { cause },
        )))
    };
    assert_eq!(check(int(-256, 256), int(-256, 256), -5), Ok(()));
    assert_eq!(
        check(int(8, 256), int(-256, 256), 7),
        invariant(CheckedInvariantCause::EqualityOperandSourceNotAdmitted)
    );
    assert_eq!(
        check(int(-256, 256), int(8, 256), 7),
        invariant(CheckedInvariantCause::EqualityOperandTargetNotAdmitted)
    );
    assert_eq!(
        check(int(-256, 256), int(-256, 256), 9),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4),
        })
    );
}
