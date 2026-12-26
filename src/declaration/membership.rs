// SPDX-License-Identifier: AGPL-3.0-or-later
//! The typed-event membership walk behind [`TypeEnvironment::admits`].
//!
//! The walk is an explicit worklist. The caller's `on_event` callback
//! receives one typed event and its rooted locus immediately before each
//! logical action (a value visit, a type-link comparison, a child
//! scheduling or a descriptor query), and an `Err` from it stops the walk
//! unchanged before the action is performed. A membership failure is a
//! typed [`SuppliedAdmissionError::Invalid`] at the failing locus, separate
//! from the callback's own stops, and cancellation, a storage bound or an
//! allocator denial is [`SuppliedAdmissionError::Stopped`] carrying the
//! kernel stop and the locus.

use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use filament_exact::{
    CollectionKind, Needed, NumericMembershipFailure, QuantityCarrier, Stop, Value, ValueType,
};

use super::{CompositeShape, SlotRefusal, TypeEnvironment};
use crate::declaration::{Component, ConstructionCause, ConstructionRefusal};
use crate::scratch::{NativeKey, Scratch};
use crate::supplied_membership::{
    BoundedSuppliedAdmissionError, DecimalMembershipOperand, InvalidMembershipCause,
    MembershipEvent, MembershipLocus, MembershipPart, MembershipPathArena, PathAppendError,
    PathStep, PathToken, QuantityBoundEndpoint, SuppliedAdmissionError, SuppliedMembershipBudget,
    UnsupportedHelperFamily,
};

/// A logical event request or a response boundary after its indivisible
/// helper. Only the former spends a stage count.
pub(super) enum MembershipBoundary {
    /// Charge one logical event before its action.
    Event(MembershipEvent, MembershipLocus),
    /// Poll cancellation after an indivisible helper without another charge.
    AfterHelper(MembershipEvent, MembershipLocus),
    /// Refuse an unqualified helper in supplied admission before calling it.
    RequiresQualification(UnsupportedHelperFamily, MembershipEvent, MembershipLocus),
}

type Callback<'f, Error> = dyn FnMut(MembershipBoundary) -> Result<(), Error> + 'f;

type ValueNumericCallback<'f, Error> =
    dyn FnMut(&ValueType, &Value, MembershipLocus) -> Result<Option<bool>, Error> + 'f;
type TypeNumericCallback<'f, Error> =
    dyn FnMut(&ValueType, &ValueType, MembershipLocus) -> Result<Option<bool>, Error> + 'f;

struct NumericChecks<'f, Error> {
    value: &'f mut ValueNumericCallback<'f, Error>,
    type_link: &'f mut TypeNumericCallback<'f, Error>,
    cause: fn(&ValueType, &Value) -> InvalidMembershipCause,
}

impl From<SuppliedAdmissionError<InvalidMembershipCause>> for SlotRefusal {
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn from(failure: SuppliedAdmissionError<InvalidMembershipCause>) -> Self {
        match failure {
            SuppliedAdmissionError::Invalid { .. } => Self::Invalid(ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TypeMismatch,
            }),
            SuppliedAdmissionError::Stopped { stop, .. } => Self::Stopped(stop),
            SuppliedAdmissionError::Limit { .. }
            | SuppliedAdmissionError::UnsupportedHelper { .. } => {
                unreachable!("closure membership has no supplied-admission budget")
            }
        }
    }
}

/// A kernel stop observed at `locus`, as the caller's error type.
fn stopped<Cause, Error: From<SuppliedAdmissionError<Cause>>>(
    stop: Stop,
    locus: MembershipLocus,
) -> Error {
    Error::from(SuppliedAdmissionError::Stopped { stop, locus })
}

#[implements("FR-106-AC-17", "FR-137-AC-5")]
fn metadata_compare<Cause, Error: From<SuppliedAdmissionError<Cause>>, K: NativeKey + ?Sized>(
    scratch: &Scratch<'_>,
    left: &K,
    right: &K,
    locus: MembershipLocus,
) -> Result<Ordering, Error> {
    scratch
        .compare(left, right)
        .map_err(|stop| stopped::<Cause, Error>(stop, locus))
}

#[implements("FR-106-AC-17", "FR-137-AC-5")]
fn metadata_equal<Cause, Error: From<SuppliedAdmissionError<Cause>>>(
    scratch: &Scratch<'_>,
    left: &filament_exact::UnionMember,
    right: &filament_exact::UnionMember,
    locus: MembershipLocus,
) -> Result<bool, Error> {
    if !metadata_compare::<Cause, Error, _>(
        scratch,
        left.declaration(),
        right.declaration(),
        locus,
    )?
    .is_eq()
    {
        return Ok(false);
    }
    Ok(
        metadata_compare::<Cause, Error, _>(scratch, left.variant(), right.variant(), locus)?
            .is_eq(),
    )
}

/// A pending occurrence: its expected type, the value, and its rooted path.
type Pending<'a> = (&'a ValueType, &'a Value, PathToken);

/// Whether a walk admits an unavailable sequence occurrence as a sequence
/// element. Only the supplied-argument route does; object-closure attribute
/// admission refuses it (FR-106-AC-15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SequenceOccurrences {
    /// An unavailable occurrence is a wrong-kind value everywhere.
    Refuse,
    /// An unavailable occurrence is admitted as an element of a sequence.
    Admit,
}

/// The worklist and path arena of one walk, whose every growth is checked.
struct Frontier<'w, 'a> {
    arena: &'w mut MembershipPathArena,
    pending: Vec<Pending<'a>>,
    scratch: &'w Scratch<'w>,
    occurrences: SequenceOccurrences,
}

impl<'a> Frontier<'_, 'a> {
    /// Reserve room for one node's whole batch of children, before the batch's
    /// first scheduling event. `first` is the child that would be scheduled
    /// first, which names the locus of a failure.
    #[implements("FR-109-AC-5", "FR-106-AC-17", "FR-137-AC-4", "FR-137-AC-5")]
    fn reserve<Cause, Error: From<SuppliedAdmissionError<Cause>>>(
        &mut self,
        additional: usize,
        parent: PathToken,
        first: PathStep,
        on_boundary: &mut Callback<'_, Error>,
    ) -> Result<(), Error> {
        let locus = MembershipLocus {
            path: parent,
            part: MembershipPart::Child(first),
        };
        self.scratch
            .reserve(&mut self.pending, additional)
            .map_err(|stop| stopped::<Cause, Error>(stop, locus))?;
        on_boundary(MembershipBoundary::AfterHelper(
            MembershipEvent::ChildScheduling,
            locus,
        ))
    }

    /// Emit the scheduling event for one actual child, then retain its path
    /// node and queue it into the already reserved worklist.
    fn schedule<Cause: From<InvalidMembershipCause>, Error: From<SuppliedAdmissionError<Cause>>>(
        &mut self,
        parent: PathToken,
        step: PathStep,
        child: (&'a ValueType, &'a Value),
        on_boundary: &mut Callback<'_, Error>,
    ) -> Result<(), Error> {
        let locus = MembershipLocus {
            path: parent,
            part: MembershipPart::Child(step),
        };
        on_boundary(MembershipBoundary::Event(
            MembershipEvent::ChildScheduling,
            locus,
        ))?;
        let path = self
            .arena
            .append_child::<Cause>(parent, step, self.scratch)
            .map_err(|failure| {
                Error::from(match failure {
                    PathAppendError::ForeignParent => {
                        invalid(InvalidMembershipCause::ForeignPath, locus)
                    }
                    PathAppendError::Admission(stop) => stop,
                })
            })?;
        on_boundary(MembershipBoundary::AfterHelper(
            MembershipEvent::ChildScheduling,
            locus,
        ))?;
        self.pending.push((child.0, child.1, path));
        Ok(())
    }
}

/// The cause of a failed kernel leaf admission, from what the kernel compared:
/// a value of another kind, a value outside the declared domain of its own
/// kind, a retained type that differs, or an enum rank the shape does not hold.
fn leaf_cause(expected: &ValueType, value: &Value) -> InvalidMembershipCause {
    match (expected, value) {
        (ValueType::Int(_), Value::Integer(_))
        | (ValueType::Rational(_), Value::Rational(_))
        | (ValueType::Decimal(_), Value::Decimal(_)) => InvalidMembershipCause::Payload,
        (ValueType::Float(_), Value::Float(_))
        | (ValueType::Quantity(_), Value::Quantity(_))
        | (ValueType::Text(_), Value::Text(_))
        | (ValueType::Bytes, Value::Bytes(_))
        | (ValueType::JsonObject, Value::JsonObject(_)) => InvalidMembershipCause::Type,
        (ValueType::Enum(_), Value::Enum(_)) => InvalidMembershipCause::Member,
        // A quantity in the bounded type's unit is out of its bounds; one in
        // another unit is a different type.
        (ValueType::BoundedQuantity(bounded), Value::Quantity(quantity)) => {
            if quantity.unit() == bounded.unit() {
                InvalidMembershipCause::Payload
            } else {
                InvalidMembershipCause::Type
            }
        }
        (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) => {
            if quantity.unit() == carried.unit() {
                InvalidMembershipCause::Payload
            } else {
                InvalidMembershipCause::Type
            }
        }
        // The kernel has no map value, so every value at a map type is of
        // another kind.
        (ValueType::Map(_), _) => InvalidMembershipCause::Kind,
        (
            ValueType::Boolean
            | ValueType::Integer
            | ValueType::Int(_)
            | ValueType::Rational(_)
            | ValueType::Decimal(_)
            | ValueType::Float(_)
            | ValueType::Quantity(_)
            | ValueType::BoundedQuantity(_)
            | ValueType::CarriedQuantity(_)
            | ValueType::Text(_)
            | ValueType::String
            | ValueType::Uuid
            | ValueType::Timestamp
            | ValueType::Enum(_)
            | ValueType::Option(_)
            | ValueType::Composite(_)
            | ValueType::Collection(_)
            | ValueType::Reference(_)
            | ValueType::ClockReference
            | ValueType::Bytes
            | ValueType::JsonObject
            | ValueType::Population(_),
            _,
        ) => InvalidMembershipCause::Kind,
    }
}

/// The kernel stop of a numeric membership helper's failure.
fn numeric_stop(failure: NumericMembershipFailure) -> Stop {
    match failure {
        NumericMembershipFailure::UnsupportedSize {
            measured_bits,
            limit_bits,
            ..
        } => Stop::ValueLimit {
            limit: filament_exact::LimitKind::IntegerBits,
            bound: limit_bits,
            needed: Needed::Exact(measured_bits),
        },
        NumericMembershipFailure::Cancelled(cause) => Stop::Cancelled { cause },
    }
}

/// Check the value's own parts against the caller's `integer_bits` and return
/// the bit ceiling of comparing them with `endpoints`. The declared endpoints
/// belong to the admitted declaration and are never charged to the caller's
/// value limits; they only widen the comparison's ceiling to their own size.
#[implements("FR-109-AC-12")]
fn value_only_ceiling<'v>(
    parts: impl IntoIterator<Item = &'v filament_exact::Integer>,
    endpoints: impl IntoIterator<Item = &'v filament_exact::Integer>,
    bounds: &filament_exact::Bounds,
) -> Result<u64, Stop> {
    bounds.poll()?;
    let limit = bounds.limits().integer_bits;
    let mut ceiling = limit;
    for part in parts {
        let bits = part.magnitude_bits();
        if bits > limit {
            return Err(Stop::ValueLimit {
                limit: filament_exact::LimitKind::IntegerBits,
                bound: limit,
                needed: Needed::Exact(bits),
            });
        }
    }
    for endpoint in endpoints {
        ceiling = ceiling.max(endpoint.magnitude_bits());
    }
    Ok(ceiling)
}

/// Integer interval membership charging only `value` to the caller's limits.
pub(super) fn interval_contains(
    interval: &filament_exact::IntegerInterval,
    value: &filament_exact::Integer,
    bounds: &filament_exact::Bounds,
) -> Result<bool, Stop> {
    let ceiling = value_only_ceiling([value], [interval.lower(), interval.upper()], bounds)?;
    interval
        .try_contains_bounded(value, ceiling, bounds.cancel())
        .map_err(numeric_stop)
}

/// Rational domain membership charging only `value` to the caller's limits.
fn rational_contains(
    domain: &filament_exact::RationalDomain,
    value: &filament_exact::Rational,
    bounds: &filament_exact::Bounds,
) -> Result<bool, Stop> {
    let ceiling = value_only_ceiling(
        [value.numerator(), value.denominator()],
        [
            domain.numerator().lower(),
            domain.numerator().upper(),
            domain.denominator().lower(),
            domain.denominator().upper(),
        ],
        bounds,
    )?;
    domain
        .try_contains_bounded(value, ceiling, bounds.cancel())
        .map_err(numeric_stop)
}

/// Decimal domain membership charging only the value's authored coefficient to
/// the caller's `integer_bits`; normalizing only drops trailing zeros, so the
/// normalized coefficient is never wider. The kernel helper sizes every
/// operand against one `integer_bits`, so it runs under the caller's limits
/// with only that ceiling widened to the endpoints, and the caller's
/// cancellation handle and storage.
fn decimal_contains(
    domain: &filament_exact::DecimalType,
    value: &filament_exact::Decimal,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<bool, Stop> {
    let integer_bits = value_only_ceiling(
        [value.representation().coefficient()],
        [domain.lower(), domain.upper()],
        bounds,
    )?;
    if integer_bits == bounds.limits().integer_bits {
        return domain.try_contains(value, bounds, storage);
    }
    let endpoints = filament_exact::Bounds::new(
        filament_exact::ValueLimits {
            integer_bits,
            ..*bounds.limits()
        },
        bounds.cancel().clone(),
    );
    domain.try_contains(value, &endpoints, storage)
}

/// A carried quantity value must already be a member of the carrier grid;
/// the carrier's rounding mode applies when producing values, not when
/// admitting a retained `Value::Quantity`.
#[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
fn carried_quantity_admits(
    carried: &filament_exact::CarriedQuantityType,
    quantity: &filament_exact::Quantity,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    if !scratch.compare(quantity.unit(), carried.unit())?.is_eq() {
        return Ok(false);
    }
    let bounds = scratch.bounds();
    match carried.carrier() {
        QuantityCarrier::Integer { domain, .. } => {
            scratch.poll()?;
            // Canonical positive denominators fit u64 only through the
            // native fixed-width view. This tests one without creating a
            // temporary Integer or scanning a large denominator.
            if quantity.magnitude().denominator().to_u64() != Some(1) {
                return Ok(false);
            }
            interval_contains(domain, quantity.magnitude().numerator(), bounds)
        }
        QuantityCarrier::Decimal(domain) => {
            // The magnitude is a member when it places on the carrier grid with no
            // loss and inside the domain; a refusal of the placement is not a member.
            let numerator = filament_exact::Decimal::from_coefficient(
                scratch.integer(quantity.magnitude().numerator())?,
                0,
                bounds,
                scratch.storage(),
            )?;
            let denominator = filament_exact::Decimal::from_coefficient(
                scratch.integer(quantity.magnitude().denominator())?,
                0,
                bounds,
                scratch.storage(),
            )?;
            match filament_exact::evaluate_decimal(
                filament_exact::DecimalOperation::Divide(&numerator, &denominator),
                domain,
                bounds,
                scratch.storage(),
            ) {
                filament_exact::Outcome::Completed(placed) => Ok(placed.loss().is_none()),
                filament_exact::Outcome::Stopped(Stop::Semantic(
                    filament_exact::SemanticStop::Refused(_),
                )) => Ok(false),
                filament_exact::Outcome::Stopped(stop) => Err(stop),
            }
        }
        QuantityCarrier::Rational(domain) => {
            rational_contains(domain, quantity.magnitude(), bounds)
        }
    }
}

fn invalid<Cause: From<InvalidMembershipCause>>(
    cause: InvalidMembershipCause,
    locus: MembershipLocus,
) -> SuppliedAdmissionError<Cause> {
    SuppliedAdmissionError::Invalid {
        cause: cause.into(),
        locus,
    }
}

/// Whether a pair of retained bounded quantity links has equal units, equal
/// bound presence on both sides and at least one present bound, so that only
/// a measured magnitude comparison can decide it (FR-127 Behavior 12 (d)).
fn quantity_bounds_remain(left: &ValueType, right: &ValueType) -> bool {
    let (ValueType::BoundedQuantity(left), ValueType::BoundedQuantity(right)) = (left, right)
    else {
        return false;
    };
    left.unit() == right.unit()
        && left.min().is_some() == right.min().is_some()
        && left.max().is_some() == right.max().is_some()
        && (left.min().is_some() || left.max().is_some())
}

/// Compare two type chains one link pair at a time, emitting one event per
/// pair, the initial one included. Ordinals count from `first_ordinal`.
fn same_type_walk<
    Cause: From<InvalidMembershipCause>,
    Error: From<SuppliedAdmissionError<Cause>>,
>(
    environment: &TypeEnvironment,
    scratch: &Scratch<'_>,
    left: &ValueType,
    right: &ValueType,
    path: PathToken,
    first_ordinal: u64,
    on_boundary: &mut Callback<'_, Error>,
    on_numeric_type: &mut TypeNumericCallback<'_, Error>,
) -> Result<(), Error> {
    enum TypeStep<'a> {
        Continue(&'a ValueType, &'a ValueType),
        Equal,
        Mismatch,
    }
    let (mut left, mut right) = (left, right);
    let mut ordinal = first_ordinal;
    loop {
        let here = MembershipLocus {
            path,
            part: MembershipPart::TypeLink(ordinal),
        };
        on_boundary(MembershipBoundary::Event(
            MembershipEvent::TypeLinkComparison,
            here,
        ))?;
        let numeric_equal = on_numeric_type(right, left, here)?;
        if numeric_equal.is_none()
            && matches!(
                (left, right),
                (ValueType::Decimal(_), ValueType::Decimal(_))
            )
        {
            on_boundary(MembershipBoundary::RequiresQualification(
                UnsupportedHelperFamily::DecimalDomain,
                MembershipEvent::TypeLinkComparison,
                here,
            ))?;
        }
        if numeric_equal.is_none()
            && matches!(
                (left, right),
                (ValueType::Int(_), ValueType::Int(_))
                    | (ValueType::Rational(_), ValueType::Rational(_))
            )
        {
            on_boundary(MembershipBoundary::RequiresQualification(
                UnsupportedHelperFamily::NumericDomain,
                MembershipEvent::TypeLinkComparison,
                here,
            ))?;
        }
        if numeric_equal.is_none() && quantity_bounds_remain(left, right) {
            on_boundary(MembershipBoundary::RequiresQualification(
                UnsupportedHelperFamily::NumericDomain,
                MembershipEvent::TypeLinkComparison,
                here,
            ))?;
        }
        let step = match (left, right) {
            (ValueType::Option(a), ValueType::Option(b)) => TypeStep::Continue(a, b),
            (ValueType::Collection(a), ValueType::Collection(b)) => {
                if a.kind() != b.kind() || a.bound() != b.bound() {
                    TypeStep::Mismatch
                } else {
                    TypeStep::Continue(a.element(), b.element())
                }
            }
            (ValueType::Map(a), ValueType::Map(b)) => {
                if a.bound() != b.bound() {
                    TypeStep::Mismatch
                } else {
                    TypeStep::Continue(a.values(), b.values())
                }
            }
            _ if numeric_equal == Some(true) => TypeStep::Equal,
            _ if numeric_equal == Some(false) => TypeStep::Mismatch,
            // Unit and bounds, by QExact FR-387 identity, when no bound
            // pair remains to be measured or the unbounded walk compares.
            (ValueType::BoundedQuantity(a), ValueType::BoundedQuantity(b)) => {
                if a == b {
                    TypeStep::Equal
                } else {
                    TypeStep::Mismatch
                }
            }
            (ValueType::Composite(_), ValueType::Composite(_)) => {
                if environment.same_type_with_comparison(
                    left,
                    right,
                    &mut || {
                        scratch
                            .poll()
                            .map_err(|stop| stopped::<Cause, Error>(stop, here))
                    },
                    &mut |a, b| metadata_compare::<Cause, Error, _>(scratch, a, b, here),
                    &mut |a, b| {
                        scratch
                            .same_type(a, b)
                            .map_err(|stop| stopped::<Cause, Error>(stop, here))
                    },
                )? {
                    TypeStep::Equal
                } else {
                    TypeStep::Mismatch
                }
            }
            (left, right) if left == right => TypeStep::Equal,
            _ => TypeStep::Mismatch,
        };
        on_boundary(MembershipBoundary::AfterHelper(
            MembershipEvent::TypeLinkComparison,
            here,
        ))?;
        (left, right) = match step {
            TypeStep::Continue(left, right) => (left, right),
            TypeStep::Equal => return Ok(()),
            TypeStep::Mismatch => return Err(invalid(InvalidMembershipCause::Type, here).into()),
        };
        ordinal = ordinal.saturating_add(1);
    }
}

impl TypeEnvironment {
    /// Check a supplied value with the caller's authenticated maximum magnitude
    /// bit length for numeric VALUE membership. Reuse `budget` and `arena`
    /// across arguments to keep the stage count cumulative and loci rooted.
    /// `magnitude_bits` is explicit; this method supplies no default. The same
    /// ceiling applies to numeric values and retained numeric type links. A
    /// Decimal's declared minimum scale bounds its alignment shift because the
    /// normalized scale is nonnegative; no independent scale allowance is
    /// selected here. Cancellation, storage bounds and allocator denials are
    /// the kernel stop of `bounds` and `storage`.
    #[expect(
        clippy::too_many_arguments,
        reason = "one call carries the walk root, the stage budget, the kernel bounds and the numeric ceiling"
    )]
    pub fn admit_supplied_bounded_numeric<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
        magnitude_bits: u64,
    ) -> Result<(), BoundedSuppliedAdmissionError<Cause>> {
        let scratch = Scratch::new(bounds, storage);
        let cancel = bounds.cancel();
        type Failure<Cause> = BoundedSuppliedAdmissionError<Cause>;
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                MembershipBoundary::Event(event, locus) => {
                    budget.charge(event, locus, bounds)?;
                    Ok(())
                }
                MembershipBoundary::AfterHelper(event, locus) => budget
                    .check_cancel(event, locus, bounds)
                    .map_err(Into::into),
                MembershipBoundary::RequiresQualification(family, event, locus) => {
                    budget.check_cancel(event, locus, bounds)?;
                    Err(SuppliedAdmissionError::UnsupportedHelper { family, locus }.into())
                }
            },
            &mut NumericChecks {
                cause: leaf_cause,
                value: &mut |expected, value, locus| {
                    if let (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) =
                        (expected, value)
                    {
                        if !scratch
                            .compare(quantity.unit(), carried.unit())
                            .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus))?
                            .is_eq()
                        {
                            return Ok(Some(false));
                        }
                        if let QuantityCarrier::Integer { domain, .. } = carried.carrier() {
                            if !quantity.magnitude().is_integer() {
                                return Ok(Some(false));
                            }
                            return domain
                                .try_contains_bounded(
                                    quantity.magnitude().numerator(),
                                    magnitude_bits,
                                    cancel,
                                )
                                .map(Some)
                                .map_err(|failure| match failure {
                                    NumericMembershipFailure::UnsupportedSize {
                                        operand,
                                        measured_bits,
                                        limit_bits,
                                    } => BoundedSuppliedAdmissionError::NumericSize {
                                        operand,
                                        measured_bits,
                                        limit_bits,
                                        locus,
                                    },
                                    NumericMembershipFailure::Cancelled(cause) => {
                                        stopped::<Cause, Failure<Cause>>(
                                            Stop::Cancelled { cause },
                                            locus,
                                        )
                                    }
                                });
                        }
                        for (operand, measured_bits) in [
                            (
                                filament_exact::NumericMembershipOperand::RationalNumerator,
                                quantity.magnitude().numerator().magnitude_bits(),
                            ),
                            (
                                filament_exact::NumericMembershipOperand::RationalDenominator,
                                quantity.magnitude().denominator().magnitude_bits(),
                            ),
                        ] {
                            if measured_bits > magnitude_bits {
                                return Err(BoundedSuppliedAdmissionError::NumericSize {
                                    operand,
                                    measured_bits,
                                    limit_bits: magnitude_bits,
                                    locus,
                                });
                            }
                        }
                        if let QuantityCarrier::Rational(domain) = carried.carrier() {
                            return domain
                                .try_contains_bounded(quantity.magnitude(), magnitude_bits, cancel)
                                .map(Some)
                                .map_err(|failure| match failure {
                                    NumericMembershipFailure::UnsupportedSize {
                                        operand,
                                        measured_bits,
                                        limit_bits,
                                    } => BoundedSuppliedAdmissionError::NumericSize {
                                        operand,
                                        measured_bits,
                                        limit_bits,
                                        locus,
                                    },
                                    NumericMembershipFailure::Cancelled(cause) => {
                                        stopped::<Cause, Failure<Cause>>(
                                            Stop::Cancelled { cause },
                                            locus,
                                        )
                                    }
                                });
                        }
                        let QuantityCarrier::Decimal(domain) = carried.carrier() else {
                            return Ok(Some(false));
                        };
                        for (operand, bound) in [
                            (DecimalMembershipOperand::Lower, domain.lower()),
                            (DecimalMembershipOperand::Upper, domain.upper()),
                        ] {
                            let measured_bits = bound.magnitude_bits();
                            if measured_bits > magnitude_bits {
                                return Err(BoundedSuppliedAdmissionError::DecimalSize {
                                    operand,
                                    measured_bits,
                                    limit_bits: magnitude_bits,
                                    locus,
                                });
                            }
                        }
                        scratch
                            .poll()
                            .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus))?;
                        return carried_quantity_admits(carried, quantity, &scratch)
                            .map(Some)
                            .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus));
                    }
                    if let (ValueType::Decimal(domain), Value::Decimal(decimal)) = (expected, value)
                    {
                        // S = min_scale bounds max(normalized_scale, min_scale)
                        // - normalized_scale. The kernel uses only the retained
                        // normalized representation and checks its actual layout.
                        for (operand, position) in [
                            (
                                decimal.representation().coefficient(),
                                DecimalMembershipOperand::Coefficient,
                            ),
                            (domain.lower(), DecimalMembershipOperand::Lower),
                            (domain.upper(), DecimalMembershipOperand::Upper),
                        ] {
                            let measured_bits = operand.magnitude_bits();
                            if measured_bits > magnitude_bits {
                                return Err(BoundedSuppliedAdmissionError::DecimalSize {
                                    operand: position,
                                    measured_bits,
                                    limit_bits: magnitude_bits,
                                    locus,
                                });
                            }
                        }
                        return decimal_contains(
                            domain,
                            decimal,
                            scratch.bounds(),
                            scratch.storage(),
                        )
                        .map(Some)
                        .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus));
                    }
                    let admitted = match (expected, value) {
                        (ValueType::Int(interval), Value::Integer(integer)) => {
                            interval.try_contains_bounded(integer, magnitude_bits, cancel)
                        }
                        (ValueType::Rational(domain), Value::Rational(rational)) => {
                            domain.try_contains_bounded(rational, magnitude_bits, cancel)
                        }
                        _ => return Ok(None),
                    };
                    admitted.map(Some).map_err(|failure| match failure {
                        NumericMembershipFailure::UnsupportedSize {
                            operand,
                            measured_bits,
                            limit_bits,
                        } => BoundedSuppliedAdmissionError::NumericSize {
                            operand,
                            measured_bits,
                            limit_bits,
                            locus,
                        },
                        NumericMembershipFailure::Cancelled(cause) => {
                            stopped::<Cause, Failure<Cause>>(Stop::Cancelled { cause }, locus)
                        }
                    })
                },
                type_link: &mut |expected, actual, locus| {
                    let equal = match (expected, actual) {
                        (ValueType::Int(expected), ValueType::Int(actual)) => {
                            expected.try_eq_bounded(actual, scratch.bounds())
                        }
                        (ValueType::Rational(expected), ValueType::Rational(actual)) => {
                            expected.try_eq_bounded(actual, scratch.bounds())
                        }
                        (ValueType::Decimal(expected), ValueType::Decimal(actual)) => {
                            expected.try_eq_bounded(actual, scratch.bounds())
                        }
                        (ValueType::BoundedQuantity(_), ValueType::BoundedQuantity(_))
                            if quantity_bounds_remain(expected, actual) =>
                        {
                            let (
                                ValueType::BoundedQuantity(expected),
                                ValueType::BoundedQuantity(actual),
                            ) = (expected, actual)
                            else {
                                return Ok(None);
                            };
                            let poll = || -> Result<(), Failure<Cause>> {
                                scratch
                                    .poll()
                                    .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus))
                            };
                            // Poll, then measure expected before actual, minimum
                            // before maximum.
                            poll()?;
                            for (endpoint, bound) in [
                                (QuantityBoundEndpoint::ExpectedMinimum, expected.min()),
                                (QuantityBoundEndpoint::ExpectedMaximum, expected.max()),
                                (QuantityBoundEndpoint::ActualMinimum, actual.min()),
                                (QuantityBoundEndpoint::ActualMaximum, actual.max()),
                            ] {
                                let Some(bound) = bound else { continue };
                                let measured_bits = bound.magnitude().max_part_bits();
                                if measured_bits > magnitude_bits {
                                    return Err(BoundedSuppliedAdmissionError::QuantityBoundSize {
                                        endpoint,
                                        measured_bits,
                                        limit_bits: magnitude_bits,
                                        locus,
                                    });
                                }
                            }
                            // Every present bound is within B, so each pair
                            // compares as finite exact work.
                            let mut equal = true;
                            for (expected, actual) in [
                                (expected.min(), actual.min()),
                                (expected.max(), actual.max()),
                            ] {
                                let (Some(expected), Some(actual)) = (expected, actual) else {
                                    continue;
                                };
                                poll()?;
                                if expected.magnitude() != actual.magnitude() {
                                    equal = false;
                                    break;
                                }
                            }
                            poll()?;
                            return Ok(Some(equal));
                        }
                        _ => return Ok(None),
                    };
                    equal
                        .map(Some)
                        .map_err(|stop| stopped::<Cause, Failure<Cause>>(stop, locus))
                },
            },
            &scratch,
            SequenceOccurrences::Admit,
        )
    }

    /// Walk `value` against `expected` under this environment's conformance,
    /// as [`Self::admits`] decides it, emitting a typed event and rooted
    /// locus to `on_event` immediately before each logical action. The
    /// caller roots the walk (`at`) in `arena`.
    pub(super) fn admits_walk<'a, Cause: From<InvalidMembershipCause>>(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        on_event: &mut impl FnMut(
            MembershipEvent,
            MembershipLocus,
        ) -> Result<(), SuppliedAdmissionError<Cause>>,
        scratch: &Scratch<'_>,
        occurrences: SequenceOccurrences,
    ) -> Result<(), SuppliedAdmissionError<Cause>> {
        self.admits_walk_observed(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                MembershipBoundary::Event(event, locus) => on_event(event, locus),
                MembershipBoundary::AfterHelper(..)
                | MembershipBoundary::RequiresQualification(..) => Ok(()),
            },
            scratch,
            occurrences,
        )
    }

    /// Internal walk retaining both event requests and post-helper response
    /// boundaries for the caller-owned cancellation handle.
    #[implements("FR-106-AC-17")]
    pub(super) fn admits_walk_observed<
        'a,
        Cause: From<InvalidMembershipCause>,
        Error: From<SuppliedAdmissionError<Cause>>,
    >(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        on_boundary: &mut impl FnMut(MembershipBoundary) -> Result<(), Error>,
        scratch: &Scratch<'_>,
        occurrences: SequenceOccurrences,
    ) -> Result<(), Error> {
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            on_boundary,
            &mut NumericChecks {
                cause: leaf_cause,
                value: &mut |_, _, _| Ok(None),
                type_link: &mut |_, _, _| Ok(None),
            },
            scratch,
            occurrences,
        )
    }

    /// The closure route: membership of one attribute or field value, which
    /// polls once per item and reports a stop unchanged.
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub(super) fn admits_walk_for_closure<'a>(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        scratch: &Scratch<'_>,
    ) -> Result<(), SlotRefusal> {
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                MembershipBoundary::Event(_, locus) => scratch
                    .poll()
                    .map_err(|stop| stopped::<InvalidMembershipCause, SlotRefusal>(stop, locus)),
                MembershipBoundary::AfterHelper(..)
                | MembershipBoundary::RequiresQualification(..) => Ok(()),
            },
            // Closure construction retains only its field's TypeMismatch,
            // so it does not compute a discarded unit/payload diagnostic.
            &mut NumericChecks {
                cause: |_, _| InvalidMembershipCause::Kind,
                value: &mut |_, _, _| Ok(None),
                type_link: &mut |_, _, _| Ok(None),
            },
            scratch,
            SequenceOccurrences::Refuse,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the walk carries the caller's bounds and storage beside its own cursor"
    )]
    fn admits_walk_core<
        'a,
        Cause: From<InvalidMembershipCause>,
        Error: From<SuppliedAdmissionError<Cause>>,
    >(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        on_boundary: &mut impl FnMut(MembershipBoundary) -> Result<(), Error>,
        numeric: &mut NumericChecks<'_, Error>,
        scratch: &Scratch<'_>,
        occurrences: SequenceOccurrences,
    ) -> Result<(), Error> {
        if arena.resolve(at).is_none() {
            return Err(invalid(InvalidMembershipCause::ForeignPath, at).into());
        }
        let mut frontier = Frontier {
            arena,
            pending: Vec::new(),
            scratch,
            occurrences,
        };
        let mut next = Some((expected, value, at.path));
        loop {
            scratch
                .poll()
                .map_err(|stop| stopped::<Cause, Error>(stop, at))?;
            let Some((expected, value, path)) = next.take().or_else(|| frontier.pending.pop())
            else {
                break;
            };
            let here = MembershipLocus {
                path,
                part: MembershipPart::Value,
            };
            on_boundary(MembershipBoundary::Event(MembershipEvent::ValueVisit, here))?;
            self.admit_occurrence::<Cause, Error>(
                expected,
                value,
                path,
                &mut frontier,
                on_boundary,
                numeric,
                scratch,
            )?;
        }
        Ok(())
    }

    #[implements("FR-106-AC-17")]
    fn admit_occurrence<
        'a,
        Cause: From<InvalidMembershipCause>,
        Error: From<SuppliedAdmissionError<Cause>>,
    >(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        path: PathToken,
        frontier: &mut Frontier<'_, 'a>,
        on_boundary: &mut Callback<'_, Error>,
        numeric: &mut NumericChecks<'_, Error>,
        scratch: &Scratch<'_>,
    ) -> Result<(), Error> {
        let here = MembershipLocus {
            path,
            part: MembershipPart::Value,
        };
        let query = MembershipLocus {
            path,
            part: MembershipPart::Descriptor(0),
        };
        let poll = || {
            scratch
                .poll()
                .map_err(|stop| stopped::<Cause, Error>(stop, query))
        };
        match (expected, value) {
            (ValueType::Reference(declared), Value::Reference(reference)) => {
                on_boundary(MembershipBoundary::Event(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                let conforms = self.conforms_ref_with_comparison(
                    reference.object_type(),
                    declared,
                    &mut || poll(),
                    &mut |left, right| {
                        metadata_compare::<Cause, Error, _>(scratch, left, right, query)
                    },
                )?;
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                if !conforms {
                    return Err(invalid(InvalidMembershipCause::ReferenceConformance, query).into());
                }
            }
            (ValueType::Composite(declared), Value::Composite(composite)) => {
                on_boundary(MembershipBoundary::Event(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                let conforms = self.composite_conforms_ref_with_comparison(
                    composite.declaration(),
                    declared,
                    &mut || poll(),
                    &mut |left, right| {
                        metadata_compare::<Cause, Error, _>(scratch, left, right, query)
                    },
                )?;
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                if !conforms {
                    return Err(invalid(InvalidMembershipCause::CompositeConformance, query).into());
                }
            }
            (ValueType::Enum(_), Value::Enum(_)) => {
                on_boundary(MembershipBoundary::Event(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                let admitted = match (numeric.value)(expected, value, here)? {
                    Some(admitted) => admitted,
                    None => expected
                        .admits(value, scratch.bounds(), scratch.storage())
                        .map_err(|stop| stopped::<Cause, Error>(stop, query))?,
                };
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                if !admitted {
                    return Err(invalid(InvalidMembershipCause::Member, query).into());
                }
            }
            (ValueType::Composite(declared), Value::Union(union)) => {
                on_boundary(MembershipBoundary::Event(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                let node = |left: &filament_exact::NodeKey, right: &filament_exact::NodeKey| {
                    metadata_compare::<Cause, Error, _>(scratch, left, right, query)
                };
                let expected_handle = self
                    .union_handles
                    .get_with_comparison(declared, &mut || poll(), &mut |l, r| node(l, r))?
                    .unwrap_or(declared);
                let union_shape = matches!(
                    self.composites
                        .get_with_comparison(expected_handle, &mut || poll(), &mut |l, r| node(
                            l, r
                        ))?
                        .map(|declaration| &declaration.shape),
                    Some(CompositeShape::Union(_))
                );
                let final_key = self.union_keys.get_with_comparison(
                    expected_handle,
                    &mut || poll(),
                    &mut |l, r| node(l, r),
                )?;
                poll()?;
                let same_declaration = match final_key {
                    Some(key) => node(key, union.declaration())?.is_eq(),
                    None => false,
                };
                let member = if same_declaration {
                    self.union_member_ref_with_comparison(
                        expected_handle,
                        union.variant(),
                        &mut || poll(),
                        &mut |l, r| node(l, r),
                        &mut |left, right| {
                            metadata_compare::<Cause, Error, _>(scratch, left, right, query)
                        },
                    )?
                    .map(|(_, member)| member)
                } else {
                    None
                };
                poll()?;
                let positions = match member {
                    Some(member) => match member.member() {
                        Some(binding)
                            if metadata_equal::<Cause, Error>(
                                scratch,
                                binding,
                                union.member(),
                                query,
                            )? =>
                        {
                            Some(member.positions())
                        }
                        _ => None,
                    },
                    None => None,
                };
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::DescriptorQuery,
                    query,
                ))?;
                if !union_shape {
                    return Err(invalid(InvalidMembershipCause::UnsupportedUnion, here).into());
                }
                let Some(positions) = positions else {
                    return Err(invalid(InvalidMembershipCause::Member, query).into());
                };
                if positions.len() != union.payload().len() {
                    return Err(invalid(InvalidMembershipCause::Payload, query).into());
                }
                if let Some(last) = union.payload().len().checked_sub(1) {
                    frontier.reserve::<Cause, Error>(
                        union.payload().len(),
                        path,
                        PathStep::UnionPayload(last),
                        on_boundary,
                    )?;
                }
                for (position, (ty, payload)) in
                    positions.iter().zip(union.payload()).enumerate().rev()
                {
                    frontier.schedule::<Cause, Error>(
                        path,
                        PathStep::UnionPayload(position),
                        (ty, payload),
                        on_boundary,
                    )?;
                }
            }
            (ValueType::Option(payload), Value::Option(option)) => {
                same_type_walk::<Cause, Error>(
                    self,
                    scratch,
                    option.payload_type(),
                    payload,
                    path,
                    0,
                    on_boundary,
                    numeric.type_link,
                )?;
                if let Some(present) = option.payload() {
                    frontier.reserve::<Cause, Error>(
                        1,
                        path,
                        PathStep::OptionPayload,
                        on_boundary,
                    )?;
                    frontier.schedule::<Cause, Error>(
                        path,
                        PathStep::OptionPayload,
                        (payload, present),
                        on_boundary,
                    )?;
                }
            }
            (ValueType::Collection(declared), Value::Collection(collection)) => {
                let actual = collection.collection_type();
                let pair = MembershipLocus {
                    path,
                    part: MembershipPart::TypeLink(0),
                };
                on_boundary(MembershipBoundary::Event(
                    MembershipEvent::TypeLinkComparison,
                    pair,
                ))?;
                let matching =
                    actual.kind() == declared.kind() && actual.bound() == declared.bound();
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::TypeLinkComparison,
                    pair,
                ))?;
                if !matching {
                    return Err(invalid(InvalidMembershipCause::Type, pair).into());
                }
                same_type_walk::<Cause, Error>(
                    self,
                    scratch,
                    actual.element(),
                    declared.element(),
                    path,
                    1,
                    on_boundary,
                    numeric.type_link,
                )?;
                let elements = collection.elements();
                if let Some(last) = elements.len().checked_sub(1) {
                    frontier.reserve::<Cause, Error>(
                        elements.len(),
                        path,
                        PathStep::CollectionElement(last),
                        on_boundary,
                    )?;
                }
                for (index, element) in elements.iter().enumerate().rev() {
                    // An unavailable occurrence carries a position and no value, so
                    // only a sequence has a slot to hold one; it has no element type
                    // to compare. Every other kind and position refuses it as a
                    // wrong-kind value through the ordinary comparison.
                    if frontier.occurrences == SequenceOccurrences::Admit
                        && declared.kind() == CollectionKind::Sequence
                        && matches!(element, Value::UnavailableSequenceOccurrence)
                    {
                        continue;
                    }
                    frontier.schedule::<Cause, Error>(
                        path,
                        PathStep::CollectionElement(index),
                        (declared.element(), element),
                        on_boundary,
                    )?;
                }
            }
            _ => {
                let numeric_admitted = (numeric.value)(expected, value, here)?;
                if numeric_admitted.is_none()
                    && matches!(
                        (expected, value),
                        (ValueType::Decimal(_), Value::Decimal(_))
                    )
                {
                    on_boundary(MembershipBoundary::RequiresQualification(
                        UnsupportedHelperFamily::DecimalDomain,
                        MembershipEvent::ValueVisit,
                        here,
                    ))?;
                }
                if numeric_admitted.is_none()
                    && matches!(
                        (expected, value),
                        (ValueType::Int(_), Value::Integer(_))
                            | (ValueType::Rational(_), Value::Rational(_))
                    )
                {
                    on_boundary(MembershipBoundary::RequiresQualification(
                        UnsupportedHelperFamily::NumericDomain,
                        MembershipEvent::ValueVisit,
                        here,
                    ))?;
                }
                let admitted = match numeric_admitted {
                    Some(admitted) => admitted,
                    None => match (expected, value) {
                        (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) => {
                            carried_quantity_admits(carried, quantity, scratch)
                        }
                        _ => expected.admits(value, scratch.bounds(), scratch.storage()),
                    }
                    .map_err(|stop| stopped::<Cause, Error>(stop, here))?,
                };
                on_boundary(MembershipBoundary::AfterHelper(
                    MembershipEvent::ValueVisit,
                    here,
                ))?;
                if !admitted {
                    return Err(invalid((numeric.cause)(expected, value), here).into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use filament_exact::{
        form, Bounds, Cancel, CancelCause, CollectionKind, CollectionType, Integer,
        IntegerInterval, Needed, Outcome, PhysicalStop, Stop, StorageBudget, StorageClass,
        ValueLimits,
    };
    use ix_trace_rs::trace;

    use super::*;
    use crate::declaration::TypeEnvironmentLimits;
    use crate::supplied_membership::SuppliedMembershipBudget;

    type Failure = SuppliedAdmissionError<InvalidMembershipCause>;

    fn limits() -> ValueLimits {
        ValueLimits {
            integer_bits: 4096,
            decimal_digits: 4096,
            scale_expansion: 4096,
            text_input_bytes: 4096,
            text_scalars: 4096,
            normalized_scalars: 4096,
            unit_edges: 4096,
            value_occurrences: 4096,
        }
    }

    fn bounds(cancel: &Cancel) -> Bounds {
        Bounds::new(limits(), cancel.clone())
    }

    fn storage(bytes: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bytes)
    }

    /// Unlimited bounds over a handle nothing cancels, for building fixtures.
    fn bounds_for_build() -> Bounds {
        bounds(&Cancel::new())
    }

    fn environment(bounds: &Bounds, storage: &StorageBudget) -> TypeEnvironment {
        TypeEnvironment::bounded(
            Vec::new(),
            Vec::new(),
            TypeEnvironmentLimits::default(),
            bounds,
            storage,
        )
        .expect("an empty environment admits")
    }

    fn integer(n: i64) -> Value {
        Value::Integer(Integer::from(n))
    }

    /// `Sequence<Integer>` holding `0..count`, with its type.
    fn sequence(count: i64, bounds: &Bounds, storage: &StorageBudget) -> (ValueType, Value) {
        let collection = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let value = match form(
            &collection,
            (0..count).map(integer).collect(),
            bounds,
            storage,
        ) {
            Outcome::Completed(value) => value,
            Outcome::Stopped(stop) => panic!("sequence forms: {stop:?}"),
        };
        let expected =
            ValueType::collection(collection, bounds, storage).expect("collection type forms");
        (expected, value)
    }

    struct Walk {
        result: Result<(), Failure>,
        events: Vec<MembershipEvent>,
    }

    /// Walk with `on_event` seeing every event before it is performed.
    fn walk(
        expected: &ValueType,
        value: &Value,
        bounds: &Bounds,
        storage: &StorageBudget,
        mut on_event: impl FnMut(usize),
    ) -> Walk {
        let types = environment(&bounds_for_build(), storage);
        let mut arena = MembershipPathArena::new().expect("a fresh arena id");
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let mut events = Vec::new();
        let result = types.admits_walk::<InvalidMembershipCause>(
            expected,
            value,
            &mut arena,
            at,
            &mut |event, _| {
                on_event(events.len());
                events.push(event);
                Ok(())
            },
            &Scratch::new(bounds, storage),
            SequenceOccurrences::Admit,
        );
        Walk { result, events }
    }

    fn stopped(walk: &Walk) -> &Stop {
        match &walk.result {
            Err(SuppliedAdmissionError::Stopped { stop, .. }) => stop,
            other => panic!("expected a stop, got {other:?}"),
        }
    }

    /// Every actual step fires one event: a visit per occurrence, one type
    /// link per element type pair and one scheduling per child.
    #[trace("FR-109-AC-1")]
    #[test]
    fn a_sequence_fires_one_event_per_step() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 20));
        let bounds = bounds(&cancel);
        let (expected, value) = sequence(2, &bounds, &storage);
        let walked = walk(&expected, &value, &bounds, &storage, |_| {});
        assert_eq!(walked.result, Ok(()));
        let count = |kind| walked.events.iter().filter(|event| **event == kind).count();
        assert_eq!(count(MembershipEvent::ValueVisit), 3);
        assert_eq!(count(MembershipEvent::ChildScheduling), 2);
        assert!(count(MembershipEvent::TypeLinkComparison) >= 1);
    }

    /// A mismatch is a typed invalid result at the occurrence, not a stop.
    #[trace("FR-109-AC-3")]
    #[test]
    fn a_mismatch_is_invalid_not_a_stop() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 20));
        let bounds = bounds(&cancel);
        let walked = walk(
            &ValueType::Integer,
            &Value::Boolean(true),
            &bounds,
            &storage,
            |_| {},
        );
        assert!(matches!(
            walked.result,
            Err(SuppliedAdmissionError::Invalid {
                cause: InvalidMembershipCause::Kind,
                ..
            })
        ));
    }

    /// The stage count denies the event after its ceiling and spends nothing
    /// on the denied one.
    #[trace("FR-109-AC-2")]
    #[test]
    fn the_stage_budget_denies_the_event_past_its_ceiling() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 20));
        let bounds = bounds(&cancel);
        let (expected, value) = sequence(2, &bounds, &storage);
        let types = environment(&bounds, &storage);
        let run = |ceiling: u64| {
            let mut arena = MembershipPathArena::new().expect("a fresh arena id");
            let at = MembershipLocus {
                path: arena.root(0),
                part: MembershipPart::Value,
            };
            let mut budget = SuppliedMembershipBudget::new(ceiling);
            let result = types.admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &bounds,
                &storage,
            );
            (result, budget.spent())
        };
        let (done, spent) = run(u64::MAX);
        assert_eq!(done, Ok(()));
        let (exact, _) = run(spent);
        assert_eq!(exact, Ok(()));
        let (denied, spent_at_denial) = run(spent - 1);
        assert!(matches!(denied, Err(SuppliedAdmissionError::Limit { .. })));
        assert_eq!(spent_at_denial, spent - 1);
    }

    /// A handle cancelled before entry yields the handle's own cause, for
    /// both causes, and is never a value limit.
    #[trace("FR-137-AC-5")]
    #[test]
    fn a_pre_cancelled_handle_reports_its_cause() {
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let (cancel, storage) = (Cancel::new(), storage(1 << 20));
            let bounds = bounds(&cancel);
            let (expected, value) = sequence(2, &bounds, &storage);
            cancel.cancel(cause);
            let walked = walk(&expected, &value, &bounds, &storage, |_| {});
            assert_eq!(stopped(&walked), &Stop::Cancelled { cause });
            assert!(walked.events.len() < 6);
        }
    }

    /// Cancelling from inside the event callback stops the walk before its
    /// next item, with the cause unchanged.
    #[trace("FR-137-AC-5")]
    #[test]
    fn cancelling_inside_the_callback_stops_the_walk() {
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let (cancel, storage) = (Cancel::new(), storage(1 << 20));
            let bounds = bounds(&cancel);
            let (expected, value) = sequence(3, &bounds, &storage);
            let full = walk(&expected, &value, &bounds, &storage, |_| {})
                .events
                .len();
            let walked = walk(&expected, &value, &bounds, &storage, |index| {
                if index == 1 {
                    cancel.cancel(cause);
                }
            });
            assert_eq!(stopped(&walked), &Stop::Cancelled { cause });
            assert!(walked.events.len() < full);
        }
    }

    /// The worklist reserves its bytes before it grows: the smallest passing
    /// budget passes, one byte less is a workspace limit naming bytes, and
    /// nothing stays leased after either.
    #[trace("FR-137-AC-4")]
    #[test]
    fn the_worklist_reserves_bytes_from_the_storage_budget() {
        let cancel = Cancel::new();
        let setup = storage(1 << 20);
        let bounds = bounds(&cancel);
        let (expected, value) = sequence(4, &bounds, &setup);
        let attempt = |bytes: u64| {
            let storage = storage(bytes);
            let walked = walk(&expected, &value, &bounds, &storage, |_| {});
            assert_eq!(storage.live(), 0);
            walked
        };
        let fit = (0..4096_u64)
            .find(|bytes| attempt(*bytes).result.is_ok())
            .expect("a small budget suffices");
        assert!(fit > 0);
        let short = attempt(fit - 1);
        match stopped(&short) {
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound, requested, ..
            }) => {
                assert_eq!(*bound, fit - 1);
                assert!(matches!(requested, Needed::Exact(bytes) if *bytes > fit - 1));
            }
            other => panic!("expected a workspace limit, got {other:?}"),
        }
    }

    /// The shared interval check of carried integer quantities and equality
    /// operands charges only the value to the caller's `integer_bits`: a
    /// value of at most L bits is decided against endpoints of more than L
    /// bits, a value of L + 1 bits stops on `integer_bits`, and a cancelled
    /// handle reports its own cause.
    #[trace("FR-109-AC-12", "TC-908")]
    #[test]
    fn interval_membership_charges_only_the_value() {
        let at = |bits: u64, cancel: &Cancel| {
            Bounds::new(
                ValueLimits {
                    integer_bits: bits,
                    ..limits()
                },
                cancel.clone(),
            )
        };
        let interval = |lower: i64, upper: i64| {
            IntegerInterval::construct(
                Integer::from(lower),
                Integer::from(upper),
                &bounds_for_build(),
                &storage(1 << 20),
            )
            .expect("interval forms")
        };
        let cancel = Cancel::new();
        let bounds = at(3, &cancel);
        let wide = interval(-256, 256);
        assert_eq!(
            interval_contains(&wide, &Integer::from(-5_i64), &bounds),
            Ok(true)
        );
        assert_eq!(
            interval_contains(&interval(8, 256), &Integer::from(7_i64), &bounds),
            Ok(false)
        );
        assert_eq!(
            interval_contains(&wide, &Integer::from(9_i64), &bounds),
            Err(Stop::ValueLimit {
                limit: filament_exact::LimitKind::IntegerBits,
                bound: 3,
                needed: Needed::Exact(4),
            })
        );
        cancel.cancel(CancelCause::Requested);
        assert_eq!(
            interval_contains(&wide, &Integer::from(9_i64), &bounds),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }

    /// A value at the caller's magnitude ceiling is admitted; one bit over is
    /// a numeric size stop, and the original handle's cancellation is
    /// reported unchanged.
    #[trace("FR-127-AC-1")]
    #[test]
    fn bounded_numeric_membership_checks_the_magnitude_ceiling() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 20));
        let bounds = bounds(&cancel);
        let interval = IntegerInterval::construct(
            Integer::from(0_i64),
            Integer::from(100_i64),
            &bounds,
            &storage,
        )
        .expect("interval forms");
        let expected = ValueType::Int(interval);
        let value = integer(5);
        let types = environment(&bounds, &storage);
        let run = |magnitude_bits: u64| {
            let mut arena = MembershipPathArena::new().expect("a fresh arena id");
            let at = MembershipLocus {
                path: arena.root(0),
                part: MembershipPart::Value,
            };
            let mut budget = SuppliedMembershipBudget::new(u64::MAX);
            types.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &bounds,
                &storage,
                magnitude_bits,
            )
        };
        assert_eq!(run(7), Ok(()));
        assert!(matches!(
            run(6),
            Err(BoundedSuppliedAdmissionError::NumericSize { .. })
        ));
        cancel.cancel(CancelCause::Deadline);
        assert!(matches!(
            run(7),
            Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::Stopped {
                    stop: Stop::Cancelled {
                        cause: CancelCause::Deadline
                    },
                    ..
                }
            ))
        ));
    }
}
