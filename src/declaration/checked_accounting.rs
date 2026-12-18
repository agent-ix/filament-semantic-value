// SPDX-License-Identifier: AGPL-3.0-or-later
//! Accounting at checked equality and operand conversion boundaries.

use alloc::vec::Vec;
use core::cell::RefCell;
use filament_exact::accounting_v2::{
    Cursor, EventDescriptor, EventKind, GrantRequest, PaidSnapshot, SizeIncrement,
};
use filament_exact::{
    Decimal, DecimalResult, DecimalType, DecimalV2Error, EqualityV2Error, IeeeV2Error, Integer,
    IntegerInterval, IntegerSeamV2Error, OrderNumbersV2Error, OrderedOperands, Outcome,
    QuantityCarrier, Rational, RationalArithmeticV2Error, RationalDomain, RationalPowV2Error,
    RationalV2Error, TextCompareV2Error, V2Funded, Value, ValueCopyV2Error, ValueFundingError,
    ValueFundingRequest, ValueType,
};
use ix_trace_rs::implements;

use crate::accounting::{self, GrantStop};
use crate::native_funding::{FundingFailure, NativeFunding};
use crate::stop::{outcome_into_stop, Stop};

/// The original Exact failure of a scheduled checked value operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckedExactError {
    /// Structural planned equality.
    Equality(EqualityV2Error),
    /// IEEE numeric comparison.
    Ieee(IeeeV2Error),
    /// Decimal membership or checked conversion.
    Decimal(DecimalV2Error),
    /// Text comparison.
    Text(TextCompareV2Error),
    /// Unretained rational arithmetic in a unit path.
    RationalArithmetic(RationalArithmeticV2Error),
    /// Unretained rational power in a quantity operation.
    RationalPower(RationalPowV2Error),
    /// Unretained ordering of rational canonical-root values.
    RationalOrder(RationalV2Error),
    /// Qualified ordering of exact numeric domain operands.
    NumericOrder(OrderNumbersV2Error),
    /// Exact-owned copy of a value after checked operand admission.
    ValueCopy(ValueCopyV2Error),
    /// Exact-owned integer copy or digit census.
    IntegerSeam(IntegerSeamV2Error),
}

/// Failure at a checked value operation boundary, with the caller's paid
/// prefix intact. Semantic outcomes of equality are returned in `Outcome`.
#[derive(Debug)]
pub enum CheckedValueError<E> {
    /// A semantic early exit from operand conversion.
    Semantic(Stop),
    /// A grant stopped in the semantic-value owner.
    Accounting(GrantStop),
    /// A caller native-funding denial or native allocation/capacity failure.
    Native(ValueFundingError<E>),
    /// An Exact-owned operation stopped at the caller's fixed pending slot.
    Exact {
        /// Original Exact operation error.
        error: CheckedExactError,
        /// Pending descriptor when the Exact owner returned.
        pending: EventDescriptor,
        /// Previously committed counters.
        paid: PaidSnapshot,
    },
}

impl<E> From<GrantStop> for CheckedValueError<E> {
    fn from(stop: GrantStop) -> Self {
        Self::Accounting(stop)
    }
}

impl<E> From<Stop> for CheckedValueError<E> {
    fn from(stop: Stop) -> Self {
        Self::Semantic(stop)
    }
}

/// A short-lived view of the original caller's cursor and native policy.
/// Semantic-value native operations poll the cursor in their physical funding
/// callbacks. Exact operations own that poll themselves while borrowed the
/// cursor, and receive the original native policy without a nested borrow.
pub(crate) struct CheckedAccounting<'a, 'cursor, E> {
    cursor: RefCell<&'a mut Cursor<'cursor>>,
    describe: &'a dyn Fn(u64) -> EventDescriptor,
    before: RefCell<&'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>>,
}

impl<'a, 'cursor, E> CheckedAccounting<'a, 'cursor, E> {
    pub(crate) fn new(
        cursor: &'a mut Cursor<'cursor>,
        describe: &'a dyn Fn(u64) -> EventDescriptor,
        before: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>,
    ) -> Self {
        Self {
            cursor: RefCell::new(cursor),
            describe,
            before: RefCell::new(before),
        }
    }

    pub(crate) fn poll(&self) -> Result<(), CheckedValueError<E>> {
        accounting::check_cancellation(&mut self.cursor.borrow_mut()).map_err(Into::into)
    }

    pub(crate) fn descriptor(&self, ordinal: u64) -> EventDescriptor {
        let mut descriptor = (self.describe)(ordinal);
        descriptor.stream_ordinal = ordinal;
        descriptor
    }

    /// Descriptor for the fixed continuation of a known-size provider stream.
    pub(crate) fn continuation(
        &self,
        grants: u64,
    ) -> Result<EventDescriptor, CheckedValueError<E>> {
        self.poll()?;
        let cursor = self.cursor.borrow();
        let ordinal = cursor
            .pending()
            .stream_ordinal
            .checked_add(grants)
            .ok_or_else(|| GrantStop::AmountOverflow {
                event: cursor.pending().clone(),
                pending: cursor.pending().clone(),
                paid: cursor.snapshot(),
            })?;
        Ok(self.descriptor(ordinal))
    }

    pub(crate) fn grant(
        &self,
        kind: EventKind,
        work: u64,
        results: u64,
        sizes: Vec<SizeIncrement>,
    ) -> Result<(), CheckedValueError<E>> {
        let mut cursor = self.cursor.borrow_mut();
        let ordinal = cursor.pending().stream_ordinal;
        let mut event = self.descriptor(ordinal);
        event.kind = kind;
        event.phase_block = None;
        let next = accounting::next_ordinal(&mut cursor)?;
        accounting::grant(
            &mut cursor,
            GrantRequest {
                event,
                next_pending: self.descriptor(next),
                work,
                results,
                projection: 0,
                sizes,
            },
        )?;
        Ok(())
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn native<T>(
        &self,
        operation: impl FnOnce(
            &NativeFunding<'_, CheckedValueError<E>>,
        ) -> Result<T, FundingFailure<CheckedValueError<E>>>,
    ) -> Result<T, CheckedValueError<E>> {
        let mut before = |request| {
            self.poll()?;
            (self.before.borrow_mut())(request)
                .map_err(|cause| CheckedValueError::Native(ValueFundingError::Policy(cause)))
        };
        operation(&NativeFunding::new(&mut before)).map_err(|error| match error {
            FundingFailure::Caller(error) => error,
            FundingFailure::Storage(error) => {
                CheckedValueError::Native(FundingFailure::<E>::Storage(error).into_value())
            }
        })
    }

    pub(crate) fn exact_error(&self, error: CheckedExactError) -> CheckedValueError<E> {
        let cursor = self.cursor.borrow();
        CheckedValueError::Exact {
            error,
            pending: cursor.pending().clone(),
            paid: cursor.snapshot(),
        }
    }

    #[implements("FR-137-AC-5")]
    pub(crate) fn provider<T, X>(
        &self,
        operation: impl FnOnce(
            &mut Cursor<'_>,
            &mut dyn FnMut(ValueFundingRequest) -> Result<(), E>,
        ) -> Result<T, V2Funded<E, X>>,
        error: impl FnOnce(X) -> CheckedExactError,
    ) -> Result<T, CheckedValueError<E>> {
        self.poll()?;
        let result = {
            let mut cursor = self.cursor.borrow_mut();
            let mut before = self.before.borrow_mut();
            operation(&mut cursor, &mut **before)
        };
        result.map_err(|failure| match failure {
            V2Funded::Funding(cause) => CheckedValueError::Native(ValueFundingError::Policy(cause)),
            V2Funded::Accounting(cause) => self.exact_error(error(cause)),
        })
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn order_rationals(
        &self,
        left: &Rational,
        right: &Rational,
    ) -> Result<core::cmp::Ordering, CheckedValueError<E>> {
        self.poll()?;
        let schedule = filament_exact::compare_unretained_v2_schedule(left, right)
            .map_err(|error| self.exact_error(CheckedExactError::RationalOrder(error)))?;
        let grants = schedule.grants_unretained().ok_or_else(|| {
            self.exact_error(CheckedExactError::RationalOrder(
                RationalV2Error::SizeOverflow,
            ))
        })?;
        let pending = self.continuation(grants)?;
        self.provider(
            |cursor, before| {
                filament_exact::compare_unretained_v2_with_funding(
                    left,
                    right,
                    cursor,
                    pending,
                    &mut |request| before(request),
                )
            },
            CheckedExactError::RationalOrder,
        )
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn power_rational(
        &self,
        base: &Rational,
        exponent: &Integer,
    ) -> Result<Rational, CheckedValueError<E>> {
        self.poll()?;
        let grants = filament_exact::rational_pow_unretained_v2_grants(base, exponent)
            .map_err(|error| self.exact_error(CheckedExactError::RationalPower(error)))?;
        let pending = self.continuation(grants)?;
        let outcome = self.provider(
            |cursor, before| {
                filament_exact::evaluate_rational_pow_unretained_v2_with_funding(
                    base,
                    exponent,
                    None,
                    cursor,
                    pending,
                    &mut |request| before(request),
                )
            },
            CheckedExactError::RationalPower,
        )?;
        outcome_into_stop(outcome).map_err(Into::into)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(super) fn copy_value(&self, value: &Value) -> Result<Value, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                filament_exact::copy_value_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::ValueCopy,
        )
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_integer(&self, value: &Integer) -> Result<Integer, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                filament_exact::reserve_integer_copy_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::IntegerSeam,
        )
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_rational(&self, value: &Rational) -> Result<Rational, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                filament_exact::copy_rational_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::ValueCopy,
        )
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_decimal(&self, value: &Decimal) -> Result<Decimal, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                filament_exact::copy_decimal_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::ValueCopy,
        )
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(super) fn contains_rational_decimal_grid(
        &self,
        domain: &DecimalType,
        value: &Rational,
    ) -> Result<bool, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                domain.contains_rational_exact_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::Decimal,
        )
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn contains_decimal(
        &self,
        domain: &DecimalType,
        value: &Decimal,
    ) -> Result<bool, CheckedValueError<E>> {
        self.provider(
            |cursor, before| {
                filament_exact::decimal_type_contains_v2_with_funding(
                    domain,
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::Decimal,
        )
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(super) fn integer_to_decimal(
        &self,
        value: &Integer,
        target: &DecimalType,
    ) -> Result<Decimal, CheckedValueError<E>> {
        let result: Outcome<DecimalResult> = self.provider(
            |cursor, before| {
                filament_exact::integer_to_decimal_v2_with_funding(
                    value,
                    target,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::Decimal,
        )?;
        let result = outcome_into_stop(result)?;
        self.copy_decimal(result.value())
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(super) fn decimal_to_rational(
        &self,
        value: &Decimal,
    ) -> Result<Rational, CheckedValueError<E>> {
        let result: Outcome<Rational> = self.provider(
            |cursor, before| {
                filament_exact::decimal_to_rational_v2_with_funding(
                    value,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::Decimal,
        )?;
        outcome_into_stop(result).map_err(Into::into)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(super) fn round_decimal(
        &self,
        value: &Decimal,
        target: &DecimalType,
    ) -> Result<Decimal, CheckedValueError<E>> {
        let result: Outcome<DecimalResult> = self.provider(
            |cursor, before| {
                filament_exact::round_decimal_v2_with_funding(
                    value,
                    target,
                    cursor,
                    |ordinal| self.descriptor(ordinal),
                    &mut |request| before(request),
                )
            },
            CheckedExactError::Decimal,
        )?;
        let result = outcome_into_stop(result)?;
        self.copy_decimal(result.value())
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn order_integers(
        &self,
        left: &Integer,
        right: &Integer,
    ) -> Result<core::cmp::Ordering, CheckedValueError<E>> {
        self.poll()?;
        let operands = OrderedOperands::Integers(left, right);
        let grants = filament_exact::order_numbers_unretained_v2_grants(operands)
            .map_err(|error| self.exact_error(CheckedExactError::NumericOrder(error)))?;
        let pending = self.continuation(grants)?;
        self.provider(
            |cursor, before| {
                filament_exact::order_numbers_unretained_v2_with_funding(
                    operands,
                    cursor,
                    pending,
                    &mut |request| before(request),
                )
            },
            CheckedExactError::NumericOrder,
        )
    }

    fn contains_integer(
        &self,
        interval: &IntegerInterval,
        value: &Integer,
    ) -> Result<bool, CheckedValueError<E>> {
        Ok(self.order_integers(interval.lower(), value)?.is_le()
            && self.order_integers(value, interval.upper())?.is_le())
    }

    pub(crate) fn contains_rational(
        &self,
        domain: &RationalDomain,
        value: &Rational,
    ) -> Result<bool, CheckedValueError<E>> {
        Ok(
            self.contains_integer(domain.numerator(), value.numerator())?
                && self.contains_integer(domain.denominator(), value.denominator())?,
        )
    }

    fn same_interval(
        &self,
        left: &IntegerInterval,
        right: &IntegerInterval,
    ) -> Result<bool, CheckedValueError<E>> {
        Ok(self.order_integers(left.lower(), right.lower())?.is_eq()
            && self.order_integers(left.upper(), right.upper())?.is_eq())
    }

    fn same_rational_domain(
        &self,
        left: &RationalDomain,
        right: &RationalDomain,
    ) -> Result<bool, CheckedValueError<E>> {
        Ok(self.same_interval(left.numerator(), right.numerator())?
            && self.same_interval(left.denominator(), right.denominator())?)
    }

    fn same_decimal_type(
        &self,
        left: &DecimalType,
        right: &DecimalType,
    ) -> Result<bool, CheckedValueError<E>> {
        // The declared coefficient bounds are integer endpoints. Their
        // qualified comparisons use the same owner as other type links;
        // scale and rounding spelling are fixed-size type metadata.
        Ok(self.order_integers(left.lower(), right.lower())?.is_eq()
            && self.order_integers(left.upper(), right.upper())?.is_eq()
            && left.min_scale() == right.min_scale()
            && left.max_scale() == right.max_scale()
            && left.rounding() == right.rounding())
    }

    #[implements("FR-113-AC-20", "FR-137-AC-1", "FR-137-AC-5")]
    pub(super) fn admits_leaf(
        &self,
        expected: &ValueType,
        value: &Value,
    ) -> Result<bool, CheckedValueError<E>> {
        match (expected, value) {
            (ValueType::Int(interval), Value::Integer(integer)) => {
                self.native(|funding| funding.work(1))?;
                self.contains_integer(interval, integer)
            }
            (ValueType::Rational(domain), Value::Rational(rational)) => {
                self.native(|funding| funding.work(1))?;
                self.contains_rational(domain, rational)
            }
            (ValueType::Decimal(domain), Value::Decimal(decimal)) => {
                self.contains_decimal(domain, decimal)
            }
            (ValueType::BoundedQuantity(bounded), Value::Quantity(quantity)) => {
                self.native(|funding| funding.work(1))?;
                if !self
                    .native(|funding| funding.compare(bounded.unit(), quantity.unit()))?
                    .is_eq()
                {
                    return Ok(false);
                }
                if let Some(lower) = bounded.min() {
                    if self
                        .order_rationals(lower.magnitude(), quantity.magnitude())?
                        .is_gt()
                    {
                        return Ok(false);
                    }
                }
                if let Some(upper) = bounded.max() {
                    if self
                        .order_rationals(quantity.magnitude(), upper.magnitude())?
                        .is_gt()
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) => {
                if !self
                    .native(|funding| funding.compare(carried.unit(), quantity.unit()))?
                    .is_eq()
                {
                    return Ok(false);
                }
                match carried.carrier() {
                    QuantityCarrier::Integer { domain, .. } => {
                        self.native(|funding| funding.work(1))?;
                        Ok(quantity.magnitude().denominator().to_u64() == Some(1)
                            && self.contains_integer(domain, quantity.magnitude().numerator())?)
                    }
                    QuantityCarrier::Rational(domain) => {
                        self.contains_rational(domain, quantity.magnitude())
                    }
                    QuantityCarrier::Decimal(domain) => {
                        self.contains_rational_decimal_grid(domain, quantity.magnitude())
                    }
                }
            }
            _ => self
                .native(|funding| super::membership::admits_leaf_native(expected, value, funding)),
        }
    }

    #[implements("FR-113-AC-20", "FR-137-AC-5")]
    pub(super) fn same_leaf(
        &self,
        left: &ValueType,
        right: &ValueType,
    ) -> Result<bool, CheckedValueError<E>> {
        match (left, right) {
            (ValueType::Int(left), ValueType::Int(right)) => self.same_interval(left, right),
            (ValueType::Rational(left), ValueType::Rational(right)) => {
                self.same_rational_domain(left, right)
            }
            (ValueType::Decimal(left), ValueType::Decimal(right)) => {
                self.same_decimal_type(left, right)
            }
            (ValueType::BoundedQuantity(left), ValueType::BoundedQuantity(right)) => {
                if !self
                    .native(|funding| funding.compare(left.unit(), right.unit()))?
                    .is_eq()
                {
                    return Ok(false);
                }
                let same_bound = |left: Option<&filament_exact::Quantity>,
                                  right: Option<&filament_exact::Quantity>|
                 -> Result<bool, CheckedValueError<E>> {
                    match (left, right) {
                        (Some(left), Some(right)) => Ok(self
                            .order_integers(
                                left.magnitude().numerator(),
                                right.magnitude().numerator(),
                            )?
                            .is_eq()
                            && self
                                .order_integers(
                                    left.magnitude().denominator(),
                                    right.magnitude().denominator(),
                                )?
                                .is_eq()
                            && self
                                .native(|funding| funding.compare(left.unit(), right.unit()))?
                                .is_eq()),
                        (None, None) => Ok(true),
                        _ => Ok(false),
                    }
                };
                Ok(same_bound(left.min(), right.min())? && same_bound(left.max(), right.max())?)
            }
            (ValueType::CarriedQuantity(left), ValueType::CarriedQuantity(right)) => {
                if !self
                    .native(|funding| funding.compare(left.unit(), right.unit()))?
                    .is_eq()
                {
                    return Ok(false);
                }
                self.native(|funding| funding.work(1))?;
                match (left.carrier(), right.carrier()) {
                    (
                        QuantityCarrier::Integer {
                            domain: left,
                            rounding: a,
                        },
                        QuantityCarrier::Integer {
                            domain: right,
                            rounding: b,
                        },
                    ) => Ok(self.same_interval(left, right)? && a == b),
                    (QuantityCarrier::Rational(left), QuantityCarrier::Rational(right)) => {
                        self.same_rational_domain(left, right)
                    }
                    (QuantityCarrier::Decimal(left), QuantityCarrier::Decimal(right)) => {
                        self.same_decimal_type(left, right)
                    }
                    _ => Ok(false),
                }
            }
            _ => self.native(|funding| funding.same_type(left, right)),
        }
    }
}
