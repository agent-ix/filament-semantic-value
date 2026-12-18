// SPDX-License-Identifier: AGPL-3.0-or-later
//! The typed-event membership walk behind [`TypeEnvironment::admits`].
//!
//! The walk is an explicit worklist. The caller's `on_event` callback
//! receives one typed event and its rooted locus immediately before each
//! logical action (a value visit, a type-link comparison, a child
//! scheduling or a descriptor query), and an `Err` from it stops the walk
//! unchanged before the action is performed. A membership failure is a
//! typed [`SuppliedAdmissionError::Invalid`] at the failing locus, separate
//! from the callback's own stops, and a refused worklist reservation is
//! [`SuppliedAdmissionError::Allocation`] or
//! [`SuppliedAdmissionError::Capacity`] with the exact native request.

use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use ix_trace_rs::implements;

use filament_exact::{
    Cancel, CollectionKind, DecimalMembershipFailure, NumericMembershipFailure,
    NumericTypeEqualityFailure, QuantityCarrier, Value, ValueType,
};

use super::{
    reserve_elements, CompositeShape, GlobalReservations, ReservationPolicy, SlotFundingRefusal,
    StorageFailure, StorageRequest, TypeEnvironment,
};
use crate::native_funding::{FundingFailure, NativeFunding, NativeKey};
use crate::supplied_membership::{
    BoundedSuppliedAdmissionError, DecimalMembershipOperand, InvalidMembershipCause,
    MembershipEvent, MembershipLocus, MembershipPart, MembershipPathArena, PathAppendError,
    PathStep, PathToken, QuantityBoundEndpoint, SuppliedAdmissionError, SuppliedMembershipBudget,
    UnsupportedHelperFamily,
};

/// A logical event request or a response boundary after its indivisible
/// helper. Only the former spends a work unit.
pub(super) enum MembershipBoundary {
    /// Charge one logical event before its action.
    Event(MembershipEvent, MembershipLocus),
    /// Poll cancellation after an indivisible helper without another charge.
    AfterHelper(MembershipEvent, MembershipLocus),
    /// Refuse an unqualified helper in supplied admission before calling it.
    RequiresQualification(UnsupportedHelperFamily, MembershipEvent, MembershipLocus),
    /// Native descriptor comparison work, separate from supplied logical events.
    NativeWork(usize),
}

type Callback<'f, Error> = dyn FnMut(MembershipBoundary) -> Result<(), Error> + 'f;

type ValueNumericCallback<'f, Error> =
    dyn FnMut(&ValueType, &Value, MembershipLocus) -> Result<Option<bool>, Error> + 'f;
type TypeNumericCallback<'f, Error> =
    dyn FnMut(&ValueType, &ValueType, MembershipLocus) -> Result<Option<bool>, Error> + 'f;

struct NumericChecks<'f, Error> {
    native: &'f mut dyn FnMut(filament_exact::ValueFundingRequest) -> Result<(), Error>,
    value: &'f mut ValueNumericCallback<'f, Error>,
    type_link: &'f mut TypeNumericCallback<'f, Error>,
    cause: fn(&ValueType, &Value) -> InvalidMembershipCause,
}

#[implements("FR-106-AC-17", "FR-137-AC-5")]
fn metadata_compare<Cause, Error: From<SuppliedAdmissionError<Cause>>, K: NativeKey + ?Sized>(
    left: &K,
    right: &K,
    native: &mut dyn FnMut(filament_exact::ValueFundingRequest) -> Result<(), Error>,
    locus: MembershipLocus,
) -> Result<core::cmp::Ordering, Error> {
    NativeFunding::new(native)
        .compare(left, right)
        .map_err(|failure| match failure {
            FundingFailure::Caller(error) => error,
            FundingFailure::Storage(failure) => storage(failure, locus).into(),
        })
}

#[implements("FR-106-AC-17", "FR-137-AC-5")]
fn metadata_equal<Cause, Error: From<SuppliedAdmissionError<Cause>>>(
    left: &filament_exact::UnionMember,
    right: &filament_exact::UnionMember,
    native: &mut dyn FnMut(filament_exact::ValueFundingRequest) -> Result<(), Error>,
    locus: MembershipLocus,
) -> Result<bool, Error> {
    left.same_with_funding(right, &mut |request| native(request))
        .map_err(|failure| match failure {
            filament_exact::ValueFundingError::Policy(error) => error,
            filament_exact::ValueFundingError::Capacity { requested } => storage(
                StorageFailure::Capacity(StorageRequest::new(requested, super::StorageUnit::Bytes)),
                locus,
            )
            .into(),
            filament_exact::ValueFundingError::Allocation { requested } => storage(
                StorageFailure::Allocation(StorageRequest::new(
                    requested,
                    super::StorageUnit::Bytes,
                )),
                locus,
            )
            .into(),
        })
}

struct BoundedNumericControls<'a, R> {
    budget: &'a mut SuppliedMembershipBudget,
    cancel: &'a Cancel,
    magnitude_bits: u64,
    reservation: &'a R,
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
struct Frontier<'w, 'a, R> {
    arena: &'w mut MembershipPathArena,
    pending: Vec<Pending<'a>>,
    reservation: &'w R,
    occurrences: SequenceOccurrences,
}

impl<'a, R: ReservationPolicy> Frontier<'_, 'a, R> {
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
        let request = StorageRequest::new(additional, super::StorageUnit::AdditionalElements);
        // Preserve the original pending-length/layout refusal, including its
        // element unit, before asking for initialization of a valid batch.
        super::native_growth::<Pending<'a>>(
            self.pending.len(),
            self.pending.capacity(),
            additional,
            request,
        )
        .map_err(|failure| Error::from(storage(failure, locus)))?;
        let bytes = core::alloc::Layout::array::<Pending<'a>>(additional)
            .map_err(|_| Error::from(storage(StorageFailure::Capacity(request), locus)))?
            .size();
        if bytes != 0 {
            self.reservation
                .initialize_payload(filament_exact::ValueRetention::Temporary, bytes)
                .map_err(|failure| Error::from(storage(failure, locus)))?;
        }
        reserve_elements(&mut self.pending, additional, self.reservation)
            .map_err(|failure| Error::from(storage(failure, locus)))?;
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
        let at = MembershipLocus {
            path: parent,
            part: MembershipPart::Child(step),
        };
        on_boundary(MembershipBoundary::Event(
            MembershipEvent::ChildScheduling,
            at,
        ))?;
        let path = self
            .arena
            .append_child_with_reservations::<Cause>(parent, step, self.reservation)
            .map_err(|failure| {
                Error::from(match failure {
                    PathAppendError::ForeignParent => {
                        invalid(InvalidMembershipCause::ForeignPath, at)
                    }
                    PathAppendError::Admission(stop) => stop,
                })
            })?;
        on_boundary(MembershipBoundary::AfterHelper(
            MembershipEvent::ChildScheduling,
            at,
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

/// A carried quantity value must already be a member of the carrier grid;
/// the carrier's rounding mode applies when producing values, not when
/// admitting a retained `Value::Quantity`.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn carried_quantity_admits(
    carried: &filament_exact::CarriedQuantityType,
    quantity: &filament_exact::Quantity,
) -> bool {
    crate::native_funding::permitting(|funding| {
        carried_quantity_admits_native(carried, quantity, funding)
    })
}

#[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
fn carried_quantity_admits_native<E>(
    carried: &filament_exact::CarriedQuantityType,
    quantity: &filament_exact::Quantity,
    funding: &NativeFunding<'_, E>,
) -> Result<bool, FundingFailure<E>> {
    if !quantity
        .unit()
        .same_with_funding(carried.unit(), &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
    {
        return Ok(false);
    }
    let admitted = match carried.carrier() {
        QuantityCarrier::Integer { domain, .. } => {
            funding.work(1)?;
            // Canonical positive denominators fit u64 only through the
            // native fixed-width view. This tests one without creating a
            // temporary Integer or scanning a large denominator.
            if quantity.magnitude().denominator().to_u64() != Some(1) {
                return Ok(false);
            }
            domain.contains_with_funding(quantity.magnitude().numerator(), &mut |request| {
                funding.request(request)
            })
        }
        QuantityCarrier::Decimal(domain) => domain
            .contains_rational_exact_with_funding(quantity.magnitude(), &mut |request| {
                funding.request(request)
            }),
        QuantityCarrier::Rational(domain) => domain
            .contains_with_funding(quantity.magnitude(), &mut |request| {
                funding.request(request)
            }),
    };
    admitted.map_err(NativeFunding::native_failure)
}

pub(super) fn admits_leaf_native<E>(
    expected: &ValueType,
    value: &Value,
    funding: &NativeFunding<'_, E>,
) -> Result<bool, FundingFailure<E>> {
    match (expected, value) {
        (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) => {
            carried_quantity_admits_native(carried, quantity, funding)
        }
        _ => funding.admits(expected, value),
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

/// Project the exact helper's completed membership or typed stop into the
/// supplied caller without admitting a result on a stopped helper.
fn decimal_value_result<Cause>(
    result: Result<bool, DecimalMembershipFailure>,
    locus: MembershipLocus,
    spent: u64,
) -> Result<Option<bool>, BoundedSuppliedAdmissionError<Cause>> {
    result.map(Some).map_err(|failure| match failure {
        DecimalMembershipFailure::Capacity { magnitude_bits } => {
            BoundedSuppliedAdmissionError::DecimalCapacity {
                magnitude_bits,
                locus,
            }
        }
        DecimalMembershipFailure::Allocation {
            additional_elements,
            element_width,
            layout_bytes,
        } => BoundedSuppliedAdmissionError::DecimalAllocation {
            additional_elements,
            element_width,
            layout_bytes,
            locus,
        },
        DecimalMembershipFailure::Cancelled(cause) => SuppliedAdmissionError::Cancelled {
            cause,
            spent,
            event: MembershipEvent::ValueVisit,
            locus,
        }
        .into(),
    })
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
        let at = MembershipLocus {
            path,
            part: MembershipPart::TypeLink(ordinal),
        };
        on_boundary(MembershipBoundary::Event(
            MembershipEvent::TypeLinkComparison,
            at,
        ))?;
        let numeric_equal = on_numeric_type(right, left, at)?;
        if numeric_equal.is_none()
            && matches!(
                (left, right),
                (ValueType::Decimal(_), ValueType::Decimal(_))
            )
        {
            on_boundary(MembershipBoundary::RequiresQualification(
                UnsupportedHelperFamily::DecimalDomain,
                MembershipEvent::TypeLinkComparison,
                at,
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
                at,
            ))?;
        }
        if numeric_equal.is_none() && quantity_bounds_remain(left, right) {
            on_boundary(MembershipBoundary::RequiresQualification(
                UnsupportedHelperFamily::NumericDomain,
                MembershipEvent::TypeLinkComparison,
                at,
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
                if environment.same_type_with_work(left, right, &mut || {
                    on_boundary(MembershipBoundary::NativeWork(1))
                })? {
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
            at,
        ))?;
        (left, right) = match step {
            TypeStep::Continue(left, right) => (left, right),
            TypeStep::Equal => return Ok(()),
            TypeStep::Mismatch => return Err(invalid(InvalidMembershipCause::Type, at).into()),
        };
        ordinal = ordinal.saturating_add(1);
    }
}

impl TypeEnvironment {
    /// Check a supplied value with the caller's authenticated maximum magnitude
    /// bit length for numeric VALUE membership. Reuse `budget` and `arena`
    /// across arguments to keep work cumulative and loci rooted. `magnitude_bits`
    /// is explicit; this method supplies no default. The same ceiling applies
    /// to numeric values and retained numeric type links. A Decimal's declared
    /// minimum scale bounds its alignment shift because the normalized scale
    /// is nonnegative; no independent scale allowance is selected here.
    pub fn admit_supplied_bounded_numeric<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        cancel: &Cancel,
        magnitude_bits: u64,
    ) -> Result<(), BoundedSuppliedAdmissionError<Cause>> {
        self.admit_supplied_bounded_numeric_with_policy(
            expected,
            value,
            arena,
            at,
            BoundedNumericControls {
                budget,
                cancel,
                magnitude_bits,
                reservation: &GlobalReservations,
            },
        )
    }

    /// Check bounded numeric membership while observing and optionally
    /// denying each actual supplied-worklist reservation. The callback sees
    /// the measured native request only when storage must grow; returning
    /// false reports a typed supplied allocation failure at its rooted locus.
    /// Decimal helper resource failures retain their separate typed causes.
    #[expect(
        clippy::too_many_arguments,
        reason = "the public reservation seam extends the existing bounded admission inputs"
    )]
    pub fn admit_supplied_bounded_numeric_with_reservation<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        cancel: &Cancel,
        magnitude_bits: u64,
        permit: &impl Fn(StorageRequest) -> bool,
    ) -> Result<(), BoundedSuppliedAdmissionError<Cause>> {
        self.admit_supplied_bounded_numeric_with_policy(
            expected,
            value,
            arena,
            at,
            BoundedNumericControls {
                budget,
                cancel,
                magnitude_bits,
                reservation: permit,
            },
        )
    }

    fn admit_supplied_bounded_numeric_with_policy<
        Cause: From<InvalidMembershipCause>,
        R: ReservationPolicy,
    >(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        controls: BoundedNumericControls<'_, R>,
    ) -> Result<(), BoundedSuppliedAdmissionError<Cause>> {
        let BoundedNumericControls {
            budget,
            cancel,
            magnitude_bits,
            reservation,
        } = controls;
        let spent = Cell::new(budget.spent());
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                MembershipBoundary::Event(event, locus) => {
                    budget.charge(event, locus, cancel)?;
                    spent.set(budget.spent());
                    Ok(())
                }
                MembershipBoundary::AfterHelper(event, locus) => budget
                    .check_cancel(event, locus, cancel)
                    .map_err(Into::into),
                MembershipBoundary::RequiresQualification(family, event, locus) => {
                    budget.check_cancel(event, locus, cancel)?;
                    Err(SuppliedAdmissionError::UnsupportedHelper { family, locus }.into())
                }
                MembershipBoundary::NativeWork(_) => Ok(()),
            },
            &mut NumericChecks {
                native: &mut |_| Ok(()),
                cause: leaf_cause,
                value: &mut |expected, value, locus| {
                    if let (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) =
                        (expected, value)
                    {
                        if quantity.unit() != carried.unit() {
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
                                        SuppliedAdmissionError::Cancelled {
                                            cause,
                                            spent: spent.get(),
                                            event: MembershipEvent::ValueVisit,
                                            locus,
                                        }
                                        .into()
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
                        let _ = cancel.poll();
                        if let Some(cause) = cancel.cause() {
                            return Err(SuppliedAdmissionError::Cancelled {
                                cause,
                                spent: spent.get(),
                                event: MembershipEvent::ValueVisit,
                                locus,
                            }
                            .into());
                        }
                        return Ok(Some(carried_quantity_admits(carried, quantity)));
                    }
                    if let (ValueType::Decimal(domain), Value::Decimal(decimal)) = (expected, value)
                    {
                        // S = min_scale bounds max(normalized_scale, min_scale)
                        // - normalized_scale. The kernel uses only the retained
                        // normalized representation and checks its actual layout.
                        for (operand, position) in [
                            (
                                decimal.normalized().coefficient(),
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
                        return decimal_value_result::<Cause>(
                            domain.try_contains(decimal, cancel),
                            locus,
                            spent.get(),
                        );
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
                            SuppliedAdmissionError::Cancelled {
                                cause,
                                spent: spent.get(),
                                event: MembershipEvent::ValueVisit,
                                locus,
                            }
                            .into()
                        }
                    })
                },
                type_link: &mut |expected, actual, locus| {
                    let equal = match (expected, actual) {
                        (ValueType::Int(expected), ValueType::Int(actual)) => {
                            expected.try_eq_bounded(actual, magnitude_bits, cancel)
                        }
                        (ValueType::Rational(expected), ValueType::Rational(actual)) => {
                            expected.try_eq_bounded(actual, magnitude_bits, cancel)
                        }
                        (ValueType::Decimal(expected), ValueType::Decimal(actual)) => {
                            expected.try_eq_bounded(actual, magnitude_bits, cancel)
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
                            let poll = || -> Result<(), BoundedSuppliedAdmissionError<Cause>> {
                                let _ = cancel.poll();
                                match cancel.cause() {
                                    Some(cause) => Err(SuppliedAdmissionError::Cancelled {
                                        cause,
                                        spent: spent.get(),
                                        event: MembershipEvent::TypeLinkComparison,
                                        locus,
                                    }
                                    .into()),
                                    None => Ok(()),
                                }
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
                    equal.map(Some).map_err(|failure| match failure {
                        NumericTypeEqualityFailure::UnsupportedSize {
                            position,
                            measured_bits,
                            limit_bits,
                        } => BoundedSuppliedAdmissionError::NumericTypeSize {
                            position,
                            measured_bits,
                            limit_bits,
                            locus,
                        },
                        NumericTypeEqualityFailure::Cancelled(cause) => {
                            SuppliedAdmissionError::Cancelled {
                                cause,
                                spent: spent.get(),
                                event: MembershipEvent::TypeLinkComparison,
                                locus,
                            }
                            .into()
                        }
                    })
                },
            },
            reservation,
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
        reservation: &impl ReservationPolicy,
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
                | MembershipBoundary::RequiresQualification(..)
                | MembershipBoundary::NativeWork(_) => Ok(()),
            },
            reservation,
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
        reservation: &impl ReservationPolicy,
        occurrences: SequenceOccurrences,
    ) -> Result<(), Error> {
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            on_boundary,
            &mut NumericChecks {
                native: &mut |_| Ok(()),
                cause: leaf_cause,
                value: &mut |_, _, _| Ok(None),
                type_link: &mut |_, _, _| Ok(None),
            },
            reservation,
            occurrences,
        )
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17", "FR-113-AC-20")]
    pub(super) fn admits_walk_with_closure_funding<'a, E>(
        &'a self,
        expected: &'a ValueType,
        value: &'a Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        funding: &NativeFunding<'_, E>,
        reservation: &impl ReservationPolicy,
        before: &mut impl FnMut(MembershipEvent, MembershipLocus) -> Result<(), E>,
        admits_leaf: &mut impl FnMut(&ValueType, &Value) -> Result<bool, FundingFailure<E>>,
        same_leaf: &mut impl FnMut(&ValueType, &ValueType) -> Result<bool, FundingFailure<E>>,
    ) -> Result<(), SlotFundingRefusal<E>> {
        self.admits_walk_core(
            expected,
            value,
            arena,
            at,
            &mut |boundary| {
                let amount = match boundary {
                    MembershipBoundary::Event(event, locus) => {
                        before(event, locus).map_err(|error| {
                            SlotFundingRefusal::Funding(FundingFailure::Caller(error))
                        })?;
                        1
                    }
                    MembershipBoundary::NativeWork(amount) => amount,
                    MembershipBoundary::AfterHelper(..)
                    | MembershipBoundary::RequiresQualification(..) => 0,
                };
                funding.work(amount).map_err(SlotFundingRefusal::Funding)
            },
            &mut NumericChecks {
                native: &mut |request| {
                    funding
                        .request(request)
                        .map_err(SlotFundingRefusal::Funding)
                },
                value: &mut |expected, value, _| {
                    admits_leaf(expected, value)
                        .map(Some)
                        .map_err(SlotFundingRefusal::Funding)
                },
                type_link: &mut |expected, actual, _| match (expected, actual) {
                    (ValueType::Option(_), ValueType::Option(_))
                    | (ValueType::Collection(_), ValueType::Collection(_))
                    | (ValueType::Map(_), ValueType::Map(_)) => Ok(None),
                    (ValueType::Composite(left), ValueType::Composite(right)) => self
                        .same_composite_with_comparison(
                            left,
                            right,
                            &mut || funding.work(1),
                            &mut |left, right| funding.compare(left, right),
                        )
                        .map(Some)
                        .map_err(SlotFundingRefusal::Funding),
                    _ => same_leaf(expected, actual)
                        .map(Some)
                        .map_err(SlotFundingRefusal::Funding),
                },
                // Closure construction retains only its field's TypeMismatch,
                // so it does not compute a discarded unit/payload diagnostic.
                cause: |_, _| InvalidMembershipCause::Kind,
            },
            reservation,
            SequenceOccurrences::Refuse,
        )
    }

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
        reservation: &impl ReservationPolicy,
        occurrences: SequenceOccurrences,
    ) -> Result<(), Error> {
        if arena.resolve(at).is_none() {
            return Err(invalid(InvalidMembershipCause::ForeignPath, at).into());
        }
        let mut frontier = Frontier {
            arena,
            pending: Vec::new(),
            reservation,
            occurrences,
        };
        let mut next = Some((expected, value, at.path));
        loop {
            on_boundary(MembershipBoundary::NativeWork(1))?;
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
        frontier: &mut Frontier<'_, 'a, impl ReservationPolicy>,
        on_boundary: &mut Callback<'_, Error>,
        numeric: &mut NumericChecks<'_, Error>,
    ) -> Result<(), Error> {
        let here = MembershipLocus {
            path,
            part: MembershipPart::Value,
        };
        let query = MembershipLocus {
            path,
            part: MembershipPart::Descriptor(0),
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
                    &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                    &mut |left, right| {
                        metadata_compare::<Cause, Error, _>(left, right, numeric.native, query)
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
                    &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                    &mut |left, right| {
                        metadata_compare::<Cause, Error, _>(left, right, numeric.native, query)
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
                let admitted = (numeric.value)(expected, value, here)?
                    .unwrap_or_else(|| expected.admits(value));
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
                let native = RefCell::new(&mut *numeric.native);
                let expected_handle = self
                    .union_handles
                    .get_with_comparison(
                        declared,
                        &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                        &mut |left, right| {
                            metadata_compare::<Cause, Error, _>(
                                left,
                                right,
                                &mut **native.borrow_mut(),
                                query,
                            )
                        },
                    )?
                    .unwrap_or(declared);
                let union_shape = matches!(
                    self.composites
                        .get_with_comparison(
                            expected_handle,
                            &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                            &mut |left, right| metadata_compare::<Cause, Error, _>(
                                left,
                                right,
                                &mut **native.borrow_mut(),
                                query
                            )
                        )?
                        .map(|declaration| &declaration.shape),
                    Some(CompositeShape::Union(_))
                );
                let final_key = self.union_keys.get_with_comparison(
                    expected_handle,
                    &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                    &mut |left, right| {
                        metadata_compare::<Cause, Error, _>(
                            left,
                            right,
                            &mut **native.borrow_mut(),
                            query,
                        )
                    },
                )?;
                on_boundary(MembershipBoundary::NativeWork(1))?;
                let same_declaration = match final_key {
                    Some(key) => metadata_compare::<Cause, Error, _>(
                        key,
                        union.declaration(),
                        &mut **native.borrow_mut(),
                        query,
                    )?
                    .is_eq(),
                    None => false,
                };
                let member = if same_declaration {
                    self.union_member_ref_with_comparison(
                        expected_handle,
                        union.variant(),
                        &mut || on_boundary(MembershipBoundary::NativeWork(1)),
                        &mut |left, right| {
                            metadata_compare::<Cause, Error, _>(
                                left,
                                right,
                                &mut **native.borrow_mut(),
                                query,
                            )
                        },
                        &mut |left, right| {
                            metadata_compare::<Cause, Error, _>(
                                left,
                                right,
                                &mut **native.borrow_mut(),
                                query,
                            )
                        },
                    )?
                    .map(|(_, member)| member)
                } else {
                    None
                };
                on_boundary(MembershipBoundary::NativeWork(1))?;
                let positions = match member {
                    Some(member) => match member.member() {
                        Some(binding)
                            if metadata_equal::<Cause, Error>(
                                binding,
                                union.member(),
                                &mut **native.borrow_mut(),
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
                let admitted = numeric_admitted.unwrap_or_else(|| match (expected, value) {
                    (ValueType::CarriedQuantity(carried), Value::Quantity(quantity)) => {
                        carried_quantity_admits(carried, quantity)
                    }
                    _ => expected.admits(value),
                });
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

fn storage<Cause>(
    failure: StorageFailure,
    locus: MembershipLocus,
) -> SuppliedAdmissionError<Cause> {
    match failure {
        StorageFailure::Allocation(request) => {
            SuppliedAdmissionError::Allocation { request, locus }
        }
        StorageFailure::Capacity(request) => SuppliedAdmissionError::Capacity { request, locus },
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};
    use std::time::Instant;

    use filament_exact::{
        from_admitted, Cancel, CancelCause, CollectionKind, CollectionType, Decimal, DecimalType,
        EnumMember, EnumShape, Identifier, Integer, IntegerInterval, ObjectId, ObjectReference,
        OptionValue, Rational, RationalDomain, RoundingMode, UnionMember, UnionValue,
    };
    use ix_trace_rs::trace;

    use super::*;
    use crate::declaration::{
        CompositeDeclaration, CompositeShape, EnvironmentFailure, FieldDeclaration,
        GlobalReservations, ObjectTypeDeclaration, Presence, StoragePhase, StorageRequest,
        StorageUnit, TypeEnvironmentLimits, UnionMemberDeclaration,
    };
    use crate::supplied_membership::SuppliedMembershipBudget;

    type Stop = SuppliedAdmissionError<InvalidMembershipCause>;

    /// One recorded event with its resolved part and leaf-to-root steps.
    type Described = (MembershipEvent, MembershipPart, Vec<PathStep>);

    struct Run {
        result: Result<(), Stop>,
        raw: Vec<(MembershipEvent, MembershipLocus)>,
        arena: MembershipPathArena,
    }

    impl Run {
        fn describe(&self, locus: MembershipLocus) -> (MembershipPart, Vec<PathStep>) {
            let resolved = self
                .arena
                .resolve(locus)
                .expect("locus resolves in its arena");
            (resolved.part(), resolved.steps_from_leaf().collect())
        }

        fn seen(&self) -> Vec<Described> {
            self.raw
                .iter()
                .map(|&(event, locus)| {
                    let (part, steps) = self.describe(locus);
                    (event, part, steps)
                })
                .collect()
        }
    }

    fn environment() -> TypeEnvironment {
        TypeEnvironment::new(
            Vec::<CompositeDeclaration>::new(),
            Vec::<ObjectTypeDeclaration>::new(),
        )
        .expect("an empty environment admits")
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked declaration identities without minting them in production"
    )]
    fn combined_declarations() -> (Vec<CompositeDeclaration>, Vec<ObjectTypeDeclaration>) {
        let record = crate::test_identity::node(1);
        let tuple = crate::test_identity::node(2);
        let union = crate::test_identity::node(3);
        let object = crate::test_identity::effective(4);
        (
            vec![
                CompositeDeclaration::new(
                    record.clone(),
                    "Record",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "flag",
                        ValueType::Boolean,
                        Presence::Required,
                    )]),
                ),
                CompositeDeclaration::new(
                    tuple.clone(),
                    "Tuple",
                    CompositeShape::Tuple(vec![ValueType::Composite(record.clone())]),
                ),
                CompositeDeclaration::new(
                    union.clone(),
                    "Union",
                    CompositeShape::Union(vec![
                        UnionMemberDeclaration::resolved(Identifier::new("Empty").unwrap(), vec![]),
                        UnionMemberDeclaration::resolved(
                            Identifier::new("Value").unwrap(),
                            vec![ValueType::Composite(tuple.clone())],
                        ),
                    ]),
                ),
            ],
            vec![ObjectTypeDeclaration::new(
                object,
                "Object",
                vec![FieldDeclaration::new(
                    "value",
                    ValueType::Composite(union.clone()),
                    Presence::Required,
                )],
            )],
        )
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture checks its authored identities without minting them in production"
    )]
    fn assert_combined_shapes(environment: &TypeEnvironment) {
        let record = crate::test_identity::node(1);
        let tuple = crate::test_identity::node(2);
        let union = crate::test_identity::node(3);
        let object = crate::test_identity::effective(4);
        assert_eq!(
            environment
                .composites()
                .map(CompositeDeclaration::key)
                .collect::<Vec<_>>(),
            vec![record.clone(), tuple.clone(), union.clone()]
        );
        assert_eq!(
            environment
                .object_types()
                .map(ObjectTypeDeclaration::key)
                .collect::<Vec<_>>(),
            vec![object.clone()]
        );
        assert_eq!(
            environment.composite(record.clone()).unwrap().shape(),
            &CompositeShape::Record(vec![FieldDeclaration::new(
                "flag",
                ValueType::Boolean,
                Presence::Required,
            )])
        );
        assert_eq!(
            environment.composite(tuple.clone()).unwrap().shape(),
            &CompositeShape::Tuple(vec![ValueType::Composite(record.clone())])
        );
        assert_eq!(
            environment
                .object_type(object.clone())
                .unwrap()
                .attributes(),
            &[FieldDeclaration::new(
                "value",
                ValueType::Composite(union.clone()),
                Presence::Required,
            )]
        );
        assert_eq!(
            environment
                .union_member_named(union.clone(), "Empty")
                .unwrap()
                .0,
            0
        );
        assert_eq!(
            environment
                .union_member_named(union.clone(), "Value")
                .unwrap()
                .0,
            1
        );
        assert_eq!(
            environment
                .attribute(object.clone(), "value")
                .unwrap()
                .field()
                .value_type(),
            &ValueType::Composite(union.clone())
        );
    }

    struct DenyCombinedPhase {
        target: StoragePhase,
        current: Cell<Option<StoragePhase>>,
        denied: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyCombinedPhase {
        fn phase(&self, phase: StoragePhase) {
            self.current.set(Some(phase));
        }

        fn permit(&self, request: StorageRequest) -> bool {
            if self.current.get() == Some(self.target)
                && request.unit() == StorageUnit::AdditionalElements
                && self.denied.get().is_none()
            {
                self.denied.set(Some(request));
                false
            } else {
                true
            }
        }
    }

    /// Trace: FR-108-AC-1, FR-108-AC-3
    #[trace("TC-907", "FR-108-AC-1", "FR-108-AC-3")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked declaration and Union identities"
    )]
    #[test]
    fn combined_record_tuple_union_object_denial_and_retry_is_atomic() {
        let (composites, objects) = combined_declarations();
        let expected = TypeEnvironment::new(composites, objects).expect("combined fixture admits");
        for target in [
            StoragePhase::Registry,
            StoragePhase::MemberTypes,
            StoragePhase::Traversal,
            StoragePhase::Ancestors,
            StoragePhase::FieldIndex,
        ] {
            let policy = DenyCombinedPhase {
                target,
                current: Cell::new(None),
                denied: Cell::new(None),
            };
            let (composites, objects) = combined_declarations();
            let denied = TypeEnvironment::bounded_with_reservations(
                composites,
                objects,
                TypeEnvironmentLimits::default(),
                None,
                &policy,
            );
            let request = policy.denied.get().expect("selected reservation reached");
            assert!(request.amount() > 0);
            assert_eq!(request.unit(), StorageUnit::AdditionalElements);
            assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
            let (composites, objects) = combined_declarations();
            let retried = TypeEnvironment::new(composites, objects).expect("retry admits");
            assert_eq!(retried, expected);
            assert_combined_shapes(&retried);
        }

        let handle = crate::test_identity::node(3);
        let final_key = crate::test_identity::node(30);
        let bindings = || {
            vec![
                UnionMember::from_admitted(final_key.clone(), "Empty")
                    .expect("fixture union member"),
                UnionMember::from_admitted(final_key.clone(), "Value")
                    .expect("fixture union member"),
            ]
        };
        for target in [StoragePhase::Sealing, StoragePhase::KeyJoin] {
            let mut environment = expected.clone();
            let before = environment.clone();
            let policy = DenyCombinedPhase {
                target,
                current: Cell::new(None),
                denied: Cell::new(None),
            };
            let denied = environment.seal_union_with_reservations(
                handle.clone(),
                final_key.clone(),
                bindings(),
                &policy,
            );
            let request = policy
                .denied
                .get()
                .expect("selected seal reservation reached");
            assert!(request.amount() > 0);
            assert_eq!(request.unit(), StorageUnit::AdditionalElements);
            assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
            assert_eq!(environment, before);
            assert_eq!(environment.union_key(handle.clone()), None);
            assert_eq!(environment.union_handle(final_key.clone()), None);
            environment
                .seal_union_verified(handle.clone(), final_key.clone(), bindings())
                .expect("retry seals all members");
            let mut fresh = expected.clone();
            fresh
                .seal_union_verified(handle.clone(), final_key.clone(), bindings())
                .expect("fresh seal succeeds");
            assert_eq!(environment, fresh);
            assert_combined_shapes(&environment);
            assert_eq!(
                environment.union_key(handle.clone()),
                Some(final_key.clone())
            );
            assert_eq!(
                environment.union_handle(final_key.clone()),
                Some(handle.clone())
            );
            let expected_bindings = bindings();
            for (position, name) in [(0, "Empty"), (1, "Value")] {
                let (actual_position, member) = environment
                    .union_member_named(handle.clone(), name)
                    .unwrap();
                assert_eq!(actual_position, position);
                assert_eq!(member.member(), Some(&expected_bindings[position]));
            }
        }
    }

    /// Walk `value` against `expected`, denying the event at `stop_at` with a
    /// cancellation that carries the event's own position.
    fn run_with(
        expected: &ValueType,
        value: &Value,
        stop_at: Option<usize>,
        reservation: &impl ReservationPolicy,
    ) -> Run {
        run_mode(
            expected,
            value,
            stop_at,
            reservation,
            SequenceOccurrences::Admit,
        )
    }

    fn run_mode(
        expected: &ValueType,
        value: &Value,
        stop_at: Option<usize>,
        reservation: &impl ReservationPolicy,
        occurrences: SequenceOccurrences,
    ) -> Run {
        let mut arena = MembershipPathArena::new().expect("a fresh arena id");
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let mut raw = Vec::new();
        let result = environment().admits_walk::<InvalidMembershipCause>(
            expected,
            value,
            &mut arena,
            at,
            &mut |event, locus| {
                raw.push((event, locus));
                if stop_at == Some(raw.len() - 1) {
                    return Err(Stop::Cancelled {
                        cause: CancelCause::Requested,
                        spent: u64::try_from(raw.len() - 1).expect("small"),
                        event,
                        locus,
                    });
                }
                Ok(())
            },
            reservation,
            occurrences,
        );
        Run { result, raw, arena }
    }

    fn run(expected: &ValueType, value: &Value) -> Run {
        run_with(expected, value, None, &GlobalReservations)
    }

    /// Provenance: QSL-2379, QSL-2242
    #[trace("FR-109-AC-4")]
    #[test]
    fn bytes_are_admitted_only_by_their_leaf_type() {
        let bytes = Value::Bytes(vec![0, 0xff]);
        assert_eq!(run(&ValueType::Bytes, &bytes).result, Ok(()));
        let mismatch = run(&ValueType::JsonObject, &bytes);
        assert_eq!(
            invalid(&mismatch),
            (InvalidMembershipCause::Kind, Occurrence, vec![])
        );
    }

    #[cfg(feature = "json-object")]
    /// Provenance: QSL-2379, QSL-2242
    #[trace("FR-109-AC-4")]
    #[test]
    fn json_objects_are_admitted_only_by_their_leaf_type() {
        let json = Value::JsonObject(
            filament_exact::JsonObject::from_json_text("{\"a\":1}").expect("valid JSON object"),
        );
        assert_eq!(run(&ValueType::JsonObject, &json).result, Ok(()));
        let mismatch = run(&ValueType::Bytes, &json);
        assert_eq!(
            invalid(&mismatch),
            (InvalidMembershipCause::Kind, Occurrence, vec![])
        );
    }

    fn integer(n: i64) -> Value {
        Value::Integer(Integer::from(n))
    }

    fn sequence_of(element: ValueType) -> CollectionType {
        CollectionType::new(CollectionKind::Sequence, element, None)
    }

    /// `Some(Sequence[1, 2])` against `Option<Sequence<Integer>>`.
    fn nested() -> (ValueType, Value) {
        let sequence = sequence_of(ValueType::Integer);
        (
            ValueType::option(ValueType::collection(sequence.clone())),
            OptionValue::from_admitted(
                ValueType::collection(sequence.clone()),
                Some(from_admitted(sequence, vec![integer(1), integer(2)])),
            ),
        )
    }

    use MembershipEvent::{ChildScheduling, TypeLinkComparison, ValueVisit};
    use MembershipPart::{Child, TypeLink, Value as Occurrence};
    use PathStep::{CollectionElement, OptionPayload};

    /// The exact event stream of the nested value: each event fires once per
    /// actual step, the initial type pair has its own event, children are
    /// scheduled in push order with their true ordinal, and visits run forward.
    /// Trace: FR-109-AC-1
    #[trace("TC-908", "FR-109-AC-1")]
    #[test]
    fn event_stream_for_a_nested_value_is_exact() {
        let (expected, value) = nested();
        let walked = run(&expected, &value);
        assert_eq!(walked.result, Ok(()));
        assert_eq!(
            walked.seen(),
            vec![
                (ValueVisit, Occurrence, vec![]),
                (TypeLinkComparison, TypeLink(0), vec![]),
                (TypeLinkComparison, TypeLink(1), vec![]),
                (ChildScheduling, Child(OptionPayload), vec![]),
                (ValueVisit, Occurrence, vec![OptionPayload]),
                (TypeLinkComparison, TypeLink(0), vec![OptionPayload]),
                (TypeLinkComparison, TypeLink(1), vec![OptionPayload]),
                (
                    ChildScheduling,
                    Child(CollectionElement(1)),
                    vec![OptionPayload]
                ),
                (
                    ChildScheduling,
                    Child(CollectionElement(0)),
                    vec![OptionPayload]
                ),
                (
                    ValueVisit,
                    Occurrence,
                    vec![CollectionElement(0), OptionPayload]
                ),
                (
                    ValueVisit,
                    Occurrence,
                    vec![CollectionElement(1), OptionPayload]
                ),
            ]
        );
    }

    /// The initial pair is its own event: a two-link chain is two events and
    /// a one-link chain is one.
    /// Trace: FR-109-AC-1
    #[trace("TC-908", "FR-109-AC-1")]
    #[test]
    fn initial_type_pair_has_its_own_event() {
        let inner = ValueType::option(ValueType::Integer);
        let two = run(
            &ValueType::option(inner.clone()),
            &OptionValue::from_admitted(inner, None),
        );
        let one = run(
            &ValueType::option(ValueType::Integer),
            &OptionValue::from_admitted(ValueType::Integer, None),
        );
        let links = |walked: &Run| {
            walked
                .seen()
                .into_iter()
                .filter(|(event, ..)| *event == TypeLinkComparison)
                .map(|(_, part, _)| part)
                .collect::<Vec<_>>()
        };
        assert_eq!(links(&two), vec![TypeLink(0), TypeLink(1)]);
        assert_eq!(links(&one), vec![TypeLink(0)]);
    }

    /// A denied event at every position of the walk is the last event the
    /// callback sees, is returned unchanged, and nothing after it runs.
    /// Trace: FR-109-AC-1, FR-109-AC-3
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-3")]
    #[test]
    fn denied_event_is_not_performed_and_its_error_is_unchanged() {
        let (expected, value) = nested();
        let full = run(&expected, &value).seen();
        assert_eq!(full.len(), 11);
        for index in 0..full.len() {
            let walked = run_with(&expected, &value, Some(index), &GlobalReservations);
            assert_eq!(walked.seen(), full[..=index], "events up to {index}");
            let Err(Stop::Cancelled {
                cause,
                spent,
                event,
                locus,
            }) = walked.result
            else {
                panic!("event {index} must stop with the callback's own error");
            };
            assert_eq!(cause, CancelCause::Requested);
            assert_eq!(spent, u64::try_from(index).expect("small"));
            assert_eq!(event, full[index].0);
            let (part, steps) = walked.describe(locus);
            assert_eq!((part, steps), (full[index].1, full[index].2.clone()));
        }
    }

    /// Removing the denial yields the walk's full outcome again.
    /// Trace: FR-109-AC-5
    #[trace("TC-908", "FR-109-AC-5")]
    #[test]
    fn retry_after_removing_the_denial_yields_the_same_outcome() {
        let (expected, value) = nested();
        let full = run(&expected, &value);
        let denied = run_with(&expected, &value, Some(8), &GlobalReservations);
        assert!(denied.result.is_err());
        let policy = DenyAll {
            seen: Cell::new(None),
        };
        let reservation_denied = run_with(&expected, &value, None, &policy);
        assert!(matches!(
            reservation_denied.result,
            Err(Stop::Allocation { .. })
        ));
        let retried = run(&expected, &value);
        assert_eq!(retried.result, Ok(()));
        assert_eq!(retried.result, full.result);
        assert_eq!(retried.seen(), full.seen());
    }

    /// A limit stop from the callback also passes through unchanged.
    /// Trace: FR-109-AC-1
    #[trace("TC-908", "FR-109-AC-1")]
    #[test]
    fn limit_stop_is_returned_unchanged() {
        let (expected, value) = nested();
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(3),
            part: MembershipPart::Value,
        };
        let mut calls = 0_u64;
        let result = environment().admits_walk::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            at,
            &mut |event, locus| {
                calls += 1;
                if calls == 4 {
                    return Err(Stop::Limit {
                        ceiling: 3,
                        spent: 3,
                        requested: 1,
                        event,
                        locus,
                    });
                }
                Ok(())
            },
            &GlobalReservations,
            SequenceOccurrences::Refuse,
        );
        assert_eq!(
            result,
            Err(Stop::Limit {
                ceiling: 3,
                spent: 3,
                requested: 1,
                event: ChildScheduling,
                locus: MembershipLocus {
                    path: at.path,
                    part: Child(OptionPayload),
                },
            })
        );
        assert_eq!(calls, 4);
    }

    /// Children are scheduled one event each, never as one batch, and no
    /// event precedes the first value visit.
    /// Trace: FR-109-AC-1
    #[trace("TC-908", "FR-109-AC-1")]
    #[test]
    fn children_are_scheduled_one_event_each() {
        let sequence = sequence_of(ValueType::Integer);
        let value = from_admitted(sequence.clone(), (0..5).map(integer).collect());
        let expected = ValueType::collection(sequence);
        let walked = run(&expected, &value);
        let seen = walked.seen();
        assert_eq!(seen[0].0, ValueVisit);
        let scheduled: Vec<_> = seen
            .iter()
            .filter(|(event, ..)| *event == ChildScheduling)
            .map(|(_, part, _)| *part)
            .collect();
        assert_eq!(
            scheduled,
            (0..5)
                .rev()
                .map(|i| Child(CollectionElement(i)))
                .collect::<Vec<_>>()
        );
        // Accepting three and denying the fourth schedules exactly three.
        let denied = run_with(
            &expected,
            &value,
            Some(
                seen.iter()
                    .position(|e| e.0 == ChildScheduling)
                    .expect("first")
                    + 3,
            ),
            &GlobalReservations,
        );
        let after: Vec<_> = denied.seen();
        assert_eq!(after.iter().filter(|e| e.0 == ChildScheduling).count(), 4);
        assert_eq!(after.iter().filter(|e| e.0 == ValueVisit).count(), 1);
    }

    fn invalid(walked: &Run) -> (InvalidMembershipCause, MembershipPart, Vec<PathStep>) {
        let Err(Stop::Invalid { cause, locus }) = walked.result else {
            panic!("expected an invalid membership, got {:?}", walked.result);
        };
        let (part, steps) = walked.describe(locus);
        (cause, part, steps)
    }

    /// A leaf failure, a payload type failure and a collection-kind failure
    /// each carry their own cause and the actual locus.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[test]
    fn invalid_membership_carries_distinct_cause_and_locus() {
        let sequence = sequence_of(ValueType::Integer);
        let leaf = run(
            &ValueType::collection(sequence.clone()),
            &from_admitted(sequence.clone(), vec![integer(1), Value::Boolean(true)]),
        );
        assert_eq!(
            invalid(&leaf),
            (
                InvalidMembershipCause::Kind,
                Occurrence,
                vec![CollectionElement(1)]
            )
        );
        let payload = run(
            &ValueType::option(ValueType::Integer),
            &OptionValue::from_admitted(ValueType::Boolean, None),
        );
        assert_eq!(
            invalid(&payload),
            (InvalidMembershipCause::Type, TypeLink(0), vec![])
        );
        let set = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
        let kind = run(
            &ValueType::collection(sequence),
            &from_admitted(set, vec![integer(1)]),
        );
        assert_eq!(
            invalid(&kind),
            (InvalidMembershipCause::Type, TypeLink(0), vec![])
        );
    }

    const OCCURRENCE: Value = Value::UnavailableSequenceOccurrence;

    /// Provenance: QSL-2806
    #[trace("FR-109-AC-10")]
    #[test]
    fn sequence_admits_unavailable_occurrence_at_any_position() {
        let sequence = sequence_of(ValueType::Integer);
        let expected = ValueType::collection(sequence.clone());
        for elements in [
            vec![OCCURRENCE, integer(1), integer(2)],
            vec![integer(1), OCCURRENCE, integer(2)],
            vec![integer(1), integer(2), OCCURRENCE],
            vec![OCCURRENCE, integer(1), OCCURRENCE, OCCURRENCE],
            vec![OCCURRENCE],
        ] {
            let value = from_admitted(sequence.clone(), elements);
            assert_eq!(run(&expected, &value).result, Ok(()));
        }
    }

    /// Provenance: QSL-2806
    #[trace("FR-109-AC-10")]
    #[test]
    fn unavailable_occurrence_is_refused_outside_a_sequence() {
        let set = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
        let in_set = run(
            &ValueType::collection(set.clone()),
            &from_admitted(set, vec![integer(1), OCCURRENCE]),
        );
        assert_eq!(
            invalid(&in_set),
            (
                InvalidMembershipCause::Kind,
                Occurrence,
                vec![CollectionElement(1)]
            )
        );
        let root = run(&ValueType::Integer, &OCCURRENCE);
        assert_eq!(
            invalid(&root),
            (InvalidMembershipCause::Kind, Occurrence, vec![])
        );
        let sequence = sequence_of(ValueType::Integer);
        let nested = run(
            &ValueType::option(ValueType::collection(sequence.clone())),
            &OptionValue::from_admitted(ValueType::collection(sequence), Some(OCCURRENCE)),
        );
        assert_eq!(
            invalid(&nested),
            (
                InvalidMembershipCause::Kind,
                Occurrence,
                vec![OptionPayload]
            )
        );
    }

    /// The closure-attribute route walks with `Refuse`: a sequence holding an
    /// unavailable occurrence is a wrong-kind element there.
    /// Provenance: QSL-2806
    #[trace("FR-109-AC-10", "FR-106-AC-15")]
    #[test]
    fn refusing_walk_does_not_admit_unavailable_occurrence_in_a_sequence() {
        let sequence = sequence_of(ValueType::Integer);
        let value = from_admitted(sequence.clone(), vec![integer(1), OCCURRENCE]);
        let refused = run_mode(
            &ValueType::collection(sequence),
            &value,
            None,
            &GlobalReservations,
            SequenceOccurrences::Refuse,
        );
        assert_eq!(
            invalid(&refused),
            (
                InvalidMembershipCause::Kind,
                Occurrence,
                vec![CollectionElement(1)]
            )
        );
    }

    /// Provenance: QSL-2806
    #[trace("FR-109-AC-10")]
    #[test]
    fn sequence_still_refuses_mismatched_ordinary_elements() {
        let sequence = sequence_of(ValueType::Integer);
        let value = from_admitted(
            sequence.clone(),
            vec![OCCURRENCE, integer(1), Value::Boolean(true)],
        );
        let mismatch = run(&ValueType::collection(sequence), &value);
        assert_eq!(
            invalid(&mismatch),
            (
                InvalidMembershipCause::Kind,
                Occurrence,
                vec![CollectionElement(2)]
            )
        );
    }

    struct DenyAll {
        seen: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyAll {
        fn permit(&self, request: StorageRequest) -> bool {
            self.seen.set(Some(request));
            false
        }
    }

    /// A refused worklist reservation reports its exact native request before
    /// any child event.
    /// Trace: FR-109-AC-5
    #[trace("TC-908", "FR-109-AC-5")]
    #[test]
    fn worklist_reservation_failures_are_distinct_and_precede_child_events() {
        let sequence = sequence_of(ValueType::Integer);
        let value = from_admitted(sequence.clone(), vec![integer(1), integer(2), integer(3)]);
        let policy = DenyAll {
            seen: Cell::new(None),
        };
        let walked = run_with(&ValueType::collection(sequence), &value, None, &policy);
        let request = StorageRequest::new(3, StorageUnit::AdditionalElements);
        let Err(Stop::Allocation {
            request: seen,
            locus,
        }) = walked.result
        else {
            panic!("expected an allocation failure, got {:?}", walked.result);
        };
        assert_eq!(seen, request);
        assert_eq!(policy.seen.get(), Some(request));
        assert_eq!(walked.describe(locus).0, Child(CollectionElement(2)));
        assert!(walked.seen().iter().all(|event| event.0 != ChildScheduling));
    }

    /// Union payload growth reports the actual worklist request at the first
    /// scheduled position and leaves the shared arena available for a retry.
    /// Trace: FR-109-AC-5, FR-115-AC-3
    #[trace("TC-908", "TC-915", "FR-109-AC-5", "FR-115-AC-3")]
    #[allow(
        clippy::disallowed_methods,
        reason = "fixture supplies checked union identities without minting them in production"
    )]
    #[test]
    fn union_payload_worklist_denial_is_typed_and_retry_succeeds() {
        let declaration = crate::test_identity::node(41);
        let binding =
            UnionMember::from_admitted(declaration.clone(), "Pair").expect("fixture union member");
        let env = TypeEnvironment::new(
            [CompositeDeclaration::new(
                declaration.clone(),
                "Pair",
                CompositeShape::Union(vec![UnionMemberDeclaration::from_verified(
                    binding.clone(),
                    vec![ValueType::Integer, ValueType::Integer],
                )]),
            )],
            [],
        )
        .expect("union declaration");
        let expected = ValueType::Composite(declaration.clone());
        let value = UnionValue::from_admitted(binding, vec![integer(1), integer(2)]);
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(3),
            part: Occurrence,
        };
        let policy = DenyAll {
            seen: Cell::new(None),
        };
        let mut events = Vec::new();
        let result = env.admits_walk::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            at,
            &mut |event, _| {
                events.push(event);
                Ok(())
            },
            &policy,
            SequenceOccurrences::Refuse,
        );
        let Err(Stop::Allocation { request, locus }) = result else {
            panic!("expected union worklist allocation denial: {result:?}");
        };
        assert_eq!(Some(request), policy.seen.get());
        assert_eq!(events, vec![ValueVisit, MembershipEvent::DescriptorQuery]);
        let resolved = arena.resolve(locus).expect("rooted denial locus");
        assert_eq!(resolved.argument(), 3);
        assert_eq!(resolved.part(), Child(PathStep::UnionPayload(1)));
        assert_eq!(resolved.steps_from_leaf().count(), 0);
        assert_eq!(
            env.admits_walk::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut |_, _| Ok(()),
                &GlobalReservations,
                SequenceOccurrences::Refuse,
            ),
            Ok(())
        );
    }

    /// The actual pending-worklist reserve rejects size overflow before a
    /// child can be scheduled or a reservation policy can run. A synthetic
    /// child count reaches this checked boundary without allocating it.
    /// Trace: FR-109-AC-5
    #[trace("TC-908", "FR-109-AC-5")]
    #[test]
    fn worklist_checked_size_overflow_is_typed_capacity() {
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(0);
        let expected = ValueType::Integer;
        let value = integer(1);
        let pending = vec![(&expected, &value, root)];
        let policy = DenyAll {
            seen: Cell::new(None),
        };
        let mut frontier = Frontier {
            arena: &mut arena,
            pending,
            reservation: &policy,
            occurrences: SequenceOccurrences::Refuse,
        };
        let mut after_reservation = false;
        let result = frontier.reserve::<InvalidMembershipCause, Stop>(
            usize::MAX,
            root,
            PathStep::CollectionElement(0),
            &mut |_| {
                after_reservation = true;
                Ok(())
            },
        );
        let request = StorageRequest::new(usize::MAX, StorageUnit::AdditionalElements);
        let locus = MembershipLocus {
            path: root,
            part: Child(CollectionElement(0)),
        };
        assert_eq!(result, Err(Stop::Capacity { request, locus }));
        assert!(!after_reservation);
        assert_eq!(policy.seen.get(), None);
        assert_eq!(frontier.pending.len(), 1);
        assert_eq!(
            arena.resolve(locus).expect("root remains valid").argument(),
            0
        );
    }

    /// A starting locus from another arena is an invalid membership, never a
    /// panic, and no event fires.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[test]
    fn foreign_arena_locus_is_refused_without_events() {
        let other = MembershipPathArena::new().expect("arena");
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: other.root(0),
            part: MembershipPart::Value,
        };
        let mut fired = 0;
        let result = environment().admits_walk::<InvalidMembershipCause>(
            &ValueType::Integer,
            &integer(1),
            &mut arena,
            at,
            &mut |_, _| {
                fired += 1;
                Ok(())
            },
            &GlobalReservations,
            SequenceOccurrences::Refuse,
        );
        assert_eq!(
            result,
            Err(Stop::Invalid {
                cause: InvalidMembershipCause::ForeignPath,
                locus: at,
            })
        );
        assert_eq!(fired, 0);
    }

    /// A supported option/collection/reference fixture has an outer visit,
    /// two nested retained-type links, and a terminal descriptor query.
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked type identities without minting them in production"
    )]
    fn nested_reference() -> (TypeEnvironment, ValueType, Value) {
        let object_type = crate::test_identity::effective(1);
        let universe = crate::test_identity::universe(2);
        let reference_type = ValueType::Reference(object_type.clone());
        let collection = sequence_of(reference_type.clone());
        let expected = ValueType::option(ValueType::collection(collection.clone()));
        let reference = Value::Reference(ObjectReference::new(
            universe,
            object_type.clone(),
            ObjectId::new("item").expect("nonempty fixture id"),
        ));
        let value = OptionValue::from_admitted(
            ValueType::collection(collection.clone()),
            Some(from_admitted(collection, vec![reference])),
        );
        let environment = TypeEnvironment::new(
            Vec::<CompositeDeclaration>::new(),
            [ObjectTypeDeclaration::new(
                object_type.clone(),
                "Item",
                vec![],
            )],
        )
        .expect("fixture declaration admits");
        (environment, expected, value)
    }

    /// The source-enumerated fixture has ten events: outer visit; two payload
    /// type links; payload scheduling and visit; two element type links;
    /// element scheduling and visit; descriptor query.
    /// Trace: FR-109-AC-1
    #[trace("TC-908", "FR-109-AC-1")]
    #[test]
    fn supplied_api_denies_zero_and_one_less_at_the_real_event() {
        let (environment, expected, value) = nested_reference();
        let cancel = Cancel::new();
        for ceiling in [0, 9, 10] {
            let mut arena = MembershipPathArena::new().expect("arena");
            let at = MembershipLocus {
                path: arena.root(0),
                part: Occurrence,
            };
            let mut budget = SuppliedMembershipBudget::new(ceiling);
            let result = environment.admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
            );
            if ceiling == 10 {
                assert_eq!(result, Ok(()));
                assert_eq!(budget.spent(), 10);
            } else {
                let Err(Stop::Limit {
                    ceiling: reported,
                    spent,
                    requested,
                    event,
                    locus,
                }) = result
                else {
                    panic!("expected the real denied event, got {result:?}");
                };
                assert_eq!((reported, spent, requested), (ceiling, ceiling, 1));
                let resolved = arena.resolve(locus).expect("denied path resolves");
                if ceiling == 0 {
                    assert_eq!((event, resolved.part()), (ValueVisit, Occurrence));
                    assert_eq!(resolved.steps_from_leaf().count(), 0);
                } else {
                    assert_eq!(
                        (event, resolved.part()),
                        (
                            MembershipEvent::DescriptorQuery,
                            MembershipPart::Descriptor(0)
                        )
                    );
                    assert_eq!(
                        resolved.steps_from_leaf().collect::<Vec<_>>(),
                        vec![CollectionElement(0), OptionPayload]
                    );
                }
                assert_eq!(budget.spent(), ceiling);
            }
        }
    }

    /// Two arguments reuse successful work, including the nested type walk;
    /// the second argument's final descriptor query is denied at total ten.
    /// Trace: FR-109-AC-2
    #[trace("TC-908", "FR-109-AC-2")]
    #[test]
    fn supplied_api_preserves_spend_across_arguments() {
        let (environment, expected, value) = nested_reference();
        let cancel = Cancel::new();
        let mut arena = MembershipPathArena::new().expect("arena");
        let mut budget = SuppliedMembershipBudget::new(10);
        let first = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let second = MembershipLocus {
            path: arena.root(1),
            part: Occurrence,
        };
        assert_eq!(
            environment.admit_supplied::<InvalidMembershipCause>(
                &ValueType::Boolean,
                &Value::Boolean(true),
                &mut arena,
                first,
                &mut budget,
                &cancel
            ),
            Ok(())
        );
        assert_eq!(budget.spent(), 1);
        let Err(Stop::Limit {
            ceiling,
            spent,
            requested,
            event,
            locus,
        }) = environment.admit_supplied::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            second,
            &mut budget,
            &cancel,
        )
        else {
            panic!("second argument should reach its final event");
        };
        assert_eq!(
            (ceiling, spent, requested, event),
            (10, 10, 1, MembershipEvent::DescriptorQuery)
        );
        let resolved = arena.resolve(locus).expect("second path resolves");
        assert_eq!(resolved.argument(), 1);
        assert_eq!(resolved.part(), MembershipPart::Descriptor(0));
        assert_eq!(
            resolved.steps_from_leaf().collect::<Vec<_>>(),
            vec![CollectionElement(0), OptionPayload]
        );
        assert_eq!(budget.spent(), 10);
    }

    /// Invalid membership is a typed refusal after the real root visit,
    /// rather than a successful answer or a fabricated budget stop.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[test]
    fn supplied_api_keeps_invalid_membership_distinct_from_a_stop() {
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(1);
        let result = environment().admit_supplied::<InvalidMembershipCause>(
            &ValueType::Boolean,
            &integer(1),
            &mut arena,
            at,
            &mut budget,
            &Cancel::new(),
        );
        assert_eq!(
            result,
            Err(Stop::Invalid {
                cause: InvalidMembershipCause::Kind,
                locus: at,
            })
        );
        assert_eq!(budget.spent(), 1);
    }

    /// The public supplied API preserves the owning ranked-member cause at
    /// the descriptor query for a member outside its admitted shape.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked enum identities without minting them in production"
    )]
    #[test]
    fn supplied_api_reports_enum_member_failure() {
        let admitted = crate::test_identity::variant(1);
        let missing = crate::test_identity::variant(2);
        let expected = ValueType::Enum(EnumShape::new(false, [admitted]));
        let value = Value::Enum(EnumMember::new(missing, 0));
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        let query = MembershipLocus {
            path: at.path,
            part: MembershipPart::Descriptor(0),
        };
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &Cancel::new(),
            ),
            Err(Stop::Invalid {
                cause: InvalidMembershipCause::Member,
                locus: query,
            })
        );
        assert_eq!(budget.spent(), 2);
        assert_eq!(
            arena.resolve(query).expect("root remains valid").argument(),
            0
        );
    }

    /// The source-enumerated Enum path for a later ranked member is ValueVisit
    /// then one DescriptorQuery. Zero denies the visit, one denies the lookup,
    /// and two admit the member.
    /// Trace: FR-109-AC-1, FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked enum identities without minting them in production"
    )]
    #[test]
    fn supplied_enum_query_has_exact_two_event_boundary() {
        let first = crate::test_identity::variant(1);
        let second = crate::test_identity::variant(2);
        let expected = ValueType::Enum(EnumShape::new(false, [first, second.clone()]));
        let value = Value::Enum(EnumMember::new(second.clone(), 1));
        let cancel = Cancel::new();
        for ceiling in [0, 1, 2] {
            let mut arena = MembershipPathArena::new().expect("arena");
            let at = MembershipLocus {
                path: arena.root(0),
                part: Occurrence,
            };
            let query = MembershipLocus {
                path: at.path,
                part: MembershipPart::Descriptor(0),
            };
            let mut budget = SuppliedMembershipBudget::new(ceiling);
            let result = environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
            );
            let expected_result = match ceiling {
                0 => Err(Stop::Limit {
                    ceiling: 0,
                    spent: 0,
                    requested: 1,
                    event: ValueVisit,
                    locus: at,
                }),
                1 => Err(Stop::Limit {
                    ceiling: 1,
                    spent: 1,
                    requested: 1,
                    event: MembershipEvent::DescriptorQuery,
                    locus: query,
                }),
                2 => Ok(()),
                _ => unreachable!("the fixture has only three ceilings"),
            };
            assert_eq!(result, expected_result);
            assert_eq!(budget.spent(), ceiling);
        }

        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(1),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &Value::Boolean(true),
                &mut arena,
                at,
                &mut budget,
                &cancel,
            ),
            Err(Stop::Invalid {
                cause: InvalidMembershipCause::Kind,
                locus: at,
            })
        );
        assert_eq!(budget.spent(), 1);
    }

    /// Every numeric operand is checked against the explicit bit ceiling
    /// after its value-visit event has been charged.
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-7", "FR-122-AC-3")]
    #[test]
    fn bounded_numeric_value_checks_all_three_integer_and_six_rational_operands() {
        use filament_exact::NumericMembershipOperand as Operand;

        let i = |value: i64| Integer::from(value);
        let interval = |lower, upper| IntegerInterval::spanning(i(lower), i(upper));
        let rational = |numerator, denominator| {
            Rational::new(i(numerator), i(denominator)).expect("positive denominator")
        };
        let domain = |nl, nu, dl, du| {
            RationalDomain::new(interval(nl, nu), interval(dl, du))
                .expect("positive denominator interval")
        };
        let cases = [
            (
                ValueType::Int(interval(0, 1)),
                integer(2),
                Operand::IntegerValue,
            ),
            (
                ValueType::Int(interval(2, 2)),
                integer(1),
                Operand::IntegerLower,
            ),
            (
                ValueType::Int(interval(0, 2)),
                integer(1),
                Operand::IntegerUpper,
            ),
            (
                ValueType::Rational(domain(0, 1, 1, 1)),
                Value::Rational(rational(2, 1)),
                Operand::RationalNumerator,
            ),
            (
                ValueType::Rational(domain(0, 1, 1, 2)),
                Value::Rational(rational(1, 2)),
                Operand::RationalDenominator,
            ),
            (
                ValueType::Rational(domain(2, 2, 1, 1)),
                Value::Rational(rational(1, 1)),
                Operand::RationalNumeratorLower,
            ),
            (
                ValueType::Rational(domain(0, 2, 1, 1)),
                Value::Rational(rational(1, 1)),
                Operand::RationalNumeratorUpper,
            ),
            (
                ValueType::Rational(domain(0, 1, 2, 2)),
                Value::Rational(rational(1, 1)),
                Operand::RationalDenominatorLower,
            ),
            (
                ValueType::Rational(domain(0, 1, 1, 2)),
                Value::Rational(rational(1, 1)),
                Operand::RationalDenominatorUpper,
            ),
        ];
        for (expected, value, operand) in cases {
            let mut arena = MembershipPathArena::new().expect("arena");
            let at = MembershipLocus {
                path: arena.root(4),
                part: MembershipPart::Value,
            };
            let mut budget = SuppliedMembershipBudget::new(1);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &expected,
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::NumericSize {
                    operand,
                    measured_bits: 2,
                    limit_bits: 1,
                    locus: at,
                })
            );
            assert_eq!(budget.spent(), 1);
            assert_eq!(arena.resolve(at).expect("rooted locus").argument(), 4);
        }
    }

    /// The value event precedes the numeric helper, and the same budget covers
    /// later arguments. Zero needs one bit, even when the integer is zero.
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-2", "FR-109-AC-3", "FR-122-AC-3")]
    #[test]
    fn bounded_numeric_respects_event_order_zero_and_original_cancel() {
        let expected = ValueType::Int(IntegerInterval::spanning(Integer::zero(), Integer::one()));
        let value = integer(0);
        let mut arena = MembershipPathArena::new().expect("arena");
        let first = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let second = MembershipLocus {
            path: arena.root(1),
            part: MembershipPart::Value,
        };
        let cancel = Cancel::new();
        let mut budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                first,
                &mut budget,
                &cancel,
                1,
            ),
            Ok(())
        );
        assert_eq!(budget.spent(), 1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut budget,
                &cancel,
                0,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                event: MembershipEvent::ValueVisit,
                locus: second,
            }))
        );
        assert_eq!(budget.spent(), 1);

        let mut zero_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut zero_budget,
                &cancel,
                0,
            ),
            Err(BoundedSuppliedAdmissionError::NumericSize {
                operand: filament_exact::NumericMembershipOperand::IntegerValue,
                measured_bits: 1,
                limit_bits: 0,
                locus: second,
            })
        );
        assert_eq!(zero_budget.spent(), 1);

        cancel.cancel(CancelCause::Requested);
        let mut cancelled_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut cancelled_budget,
                &cancel,
                0,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Requested,
                spent: 0,
                event: MembershipEvent::ValueVisit,
                locus: second,
            }))
        );
        assert_eq!(cancelled_budget.spent(), 0);
        assert_eq!(cancel.tripped(), Some(CancelCause::Requested));
    }

    /// The seventh poll is the first borrowed-limb comparison after the
    /// value event, helper entry, three operand checks, and comparison entry.
    #[trace("TC-908", "FR-109-AC-3", "FR-122-AC-3")]
    #[test]
    fn bounded_numeric_maps_cancellation_during_kernel_comparison() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let cancel = Cancel::observing(move || {
            let ordinal = observed_polls.fetch_add(1, Ordering::SeqCst) + 1;
            if ordinal == 7 {
                observed_trigger
                    .lock()
                    .expect("test cancellation handle lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Deadline);
            }
        });
        *trigger.lock().expect("test cancellation handle lock") = Some(cancel.clone());

        let expected = ValueType::Int(IntegerInterval::spanning(
            Integer::from(10_i64),
            Integer::from(12_i64),
        ));
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(7),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &integer(11),
                &mut arena,
                at,
                &mut budget,
                &cancel,
                4,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 1,
                event: MembershipEvent::ValueVisit,
                locus: at,
            }))
        );
        assert_eq!(budget.spent(), 1);
        assert_eq!(polls.load(Ordering::SeqCst), 7);
        assert_eq!(cancel.tripped(), Some(CancelCause::Deadline));
        assert_eq!(arena.resolve(at).expect("rooted locus").argument(), 7);
    }

    /// The new caller path reports invalid membership and successful bounded
    /// numeric membership while retaining an independent root for each call.
    /// Trace: FR-109-AC-2, FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-2", "FR-109-AC-4")]
    #[test]
    fn bounded_numeric_accepts_at_b_and_rejects_outside_domain() {
        let expected = ValueType::Int(IntegerInterval::spanning(
            Integer::zero(),
            Integer::from(2_i64),
        ));
        let mut arena = MembershipPathArena::new().expect("arena");
        let first = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let second = MembershipLocus {
            path: arena.root(1),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        let cancel = Cancel::new();
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &integer(2),
                &mut arena,
                first,
                &mut budget,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &integer(3),
                &mut arena,
                second,
                &mut budget,
                &cancel,
                2,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                cause: InvalidMembershipCause::Payload,
                locus: second,
            }))
        );
        assert_eq!(budget.spent(), 2);

        let rational =
            Rational::new(Integer::one(), Integer::from(2_i64)).expect("positive denominator");
        let rational_type = ValueType::Rational(
            RationalDomain::new(
                IntegerInterval::spanning(Integer::zero(), Integer::one()),
                IntegerInterval::spanning(Integer::one(), Integer::from(2_i64)),
            )
            .expect("positive denominator interval"),
        );
        let third = MembershipLocus {
            path: arena.root(2),
            part: MembershipPart::Value,
        };
        let mut rational_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &rational_type,
                &Value::Rational(rational),
                &mut arena,
                third,
                &mut rational_budget,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(rational_budget.spent(), 1);
    }

    /// Numeric links use one charged event and report a rooted typed endpoint
    /// stop before comparing any of the four or eight retained operands.
    #[trace("TC-917", "FR-117-AC-1", "FR-117-AC-2", "FR-122-AC-3")]
    #[test]
    fn bounded_numeric_type_links_check_expected_then_actual_endpoints() {
        use filament_exact::NumericTypeEndpoint as Endpoint;

        let i = |n: i64| Integer::from(n);
        let interval = |lower, upper| IntegerInterval::spanning(i(lower), i(upper));
        let domain = |nl, nu, dl, du| {
            RationalDomain::new(interval(nl, nu), interval(dl, du))
                .expect("positive denominator range")
        };
        let int_cases = [
            (
                interval(2, 2),
                interval(0, 1),
                Endpoint::IntegerExpectedLower,
            ),
            (
                interval(0, 2),
                interval(0, 1),
                Endpoint::IntegerExpectedUpper,
            ),
            (interval(0, 1), interval(2, 2), Endpoint::IntegerActualLower),
            (interval(0, 1), interval(0, 2), Endpoint::IntegerActualUpper),
        ];
        let rational_cases = [
            (
                domain(2, 2, 1, 1),
                domain(0, 1, 1, 1),
                Endpoint::RationalExpectedNumeratorLower,
            ),
            (
                domain(0, 2, 1, 1),
                domain(0, 1, 1, 1),
                Endpoint::RationalExpectedNumeratorUpper,
            ),
            (
                domain(0, 1, 2, 2),
                domain(0, 1, 1, 1),
                Endpoint::RationalExpectedDenominatorLower,
            ),
            (
                domain(0, 1, 1, 2),
                domain(0, 1, 1, 1),
                Endpoint::RationalExpectedDenominatorUpper,
            ),
            (
                domain(0, 1, 1, 1),
                domain(2, 2, 1, 1),
                Endpoint::RationalActualNumeratorLower,
            ),
            (
                domain(0, 1, 1, 1),
                domain(0, 2, 1, 1),
                Endpoint::RationalActualNumeratorUpper,
            ),
            (
                domain(0, 1, 1, 1),
                domain(0, 1, 2, 2),
                Endpoint::RationalActualDenominatorLower,
            ),
            (
                domain(0, 1, 1, 1),
                domain(0, 1, 1, 2),
                Endpoint::RationalActualDenominatorUpper,
            ),
        ];
        let cases = int_cases
            .into_iter()
            .map(|(expected, actual, position)| {
                (ValueType::Int(expected), ValueType::Int(actual), position)
            })
            .chain(
                rational_cases
                    .into_iter()
                    .map(|(expected, actual, position)| {
                        (
                            ValueType::Rational(expected),
                            ValueType::Rational(actual),
                            position,
                        )
                    }),
            );
        for (expected, actual, position) in cases {
            let mut arena = MembershipPathArena::new().expect("arena");
            let root = arena.root(9);
            let at = MembershipLocus {
                path: root,
                part: Occurrence,
            };
            let link = MembershipLocus {
                path: root,
                part: TypeLink(0),
            };
            let value = OptionValue::from_admitted(actual, None);
            let mut budget = SuppliedMembershipBudget::new(2);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(expected.clone()),
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                    position,
                    measured_bits: 2,
                    limit_bits: 1,
                    locus: link,
                })
            );
            assert_eq!(budget.spent(), 2);
            assert_eq!(arena.resolve(link).expect("link locus").argument(), 9);
            let mut at_bound_budget = SuppliedMembershipBudget::new(2);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(expected),
                    &value,
                    &mut arena,
                    at,
                    &mut at_bound_budget,
                    &Cancel::new(),
                    2,
                ),
                Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                    cause: InvalidMembershipCause::Type,
                    locus: link,
                }))
            );
            assert_eq!(at_bound_budget.spent(), 2);
        }

        for (numeric, first_position) in [
            (
                ValueType::Int(interval(2, 2)),
                Endpoint::IntegerExpectedLower,
            ),
            (
                ValueType::Rational(domain(2, 2, 1, 1)),
                Endpoint::RationalExpectedNumeratorLower,
            ),
        ] {
            let mut arena = MembershipPathArena::new().expect("arena");
            let root = arena.root(10);
            let at = MembershipLocus {
                path: root,
                part: Occurrence,
            };
            let link = MembershipLocus {
                path: root,
                part: TypeLink(0),
            };
            let value = OptionValue::from_admitted(numeric.clone(), None);
            let mut budget = SuppliedMembershipBudget::new(2);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(numeric),
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                    position: first_position,
                    measured_bits: 2,
                    limit_bits: 1,
                    locus: link,
                })
            );
            assert_eq!(budget.spent(), 2);
            assert_eq!(arena.resolve(link).expect("rooted link").argument(), 10);
        }
    }

    /// The nested collection header and numeric element link spend separately;
    /// a denied link never enters the exact helper.
    /// Trace: FR-117-AC-1, FR-117-AC-2, FR-117-AC-4
    #[trace("TC-917", "FR-117-AC-1", "FR-117-AC-2", "FR-117-AC-4")]
    #[test]
    fn bounded_numeric_type_link_budget_equality_and_zero_boundary() {
        let interval =
            |upper: i64| IntegerInterval::spanning(Integer::zero(), Integer::from(upper));
        let expected = ValueType::collection(sequence_of(ValueType::Int(interval(1))));
        for (actual_upper, ceiling, magnitude_bits, outcome, spent) in [
            (1, 2, 0, 0, 2), // denied link before helper
            (1, 3, 1, 1, 3), // equal at B, including zero lower endpoints
            (2, 3, 2, 2, 3), // unequal after a completed comparison
            (1, 3, 0, 3, 3), // zero needs one bit
        ] {
            let actual_type = sequence_of(ValueType::Int(interval(actual_upper)));
            let value = from_admitted(actual_type, vec![]);
            let mut arena = MembershipPathArena::new().expect("arena");
            let root = arena.root(3);
            let at = MembershipLocus {
                path: root,
                part: Occurrence,
            };
            let link = MembershipLocus {
                path: root,
                part: TypeLink(1),
            };
            let mut budget = SuppliedMembershipBudget::new(ceiling);
            let result = environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &Cancel::new(),
                magnitude_bits,
            );
            match outcome {
                0 => assert_eq!(
                    result,
                    Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                        ceiling,
                        spent: 2,
                        requested: 1,
                        event: TypeLinkComparison,
                        locus: link,
                    }))
                ),
                1 => assert_eq!(result, Ok(())),
                2 => assert_eq!(
                    result,
                    Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                        cause: InvalidMembershipCause::Type,
                        locus: link,
                    }))
                ),
                3 => assert_eq!(
                    result,
                    Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                        position: filament_exact::NumericTypeEndpoint::IntegerExpectedLower,
                        measured_bits: 1,
                        limit_bits: 0,
                        locus: link,
                    })
                ),
                _ => unreachable!("fixed test case"),
            }
            assert_eq!(budget.spent(), spent);
            assert_eq!(arena.resolve(link).expect("link locus").argument(), 3);
        }
    }

    /// The tenth poll is the second borrowed limb step: two charged events,
    /// kernel entry and four endpoint checks precede the first two limbs.
    /// Trace: FR-117-AC-3
    #[trace("TC-917", "FR-117-AC-3")]
    #[test]
    fn bounded_numeric_type_link_preserves_late_kernel_cancellation() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let cancel = Cancel::observing(move || {
            let ordinal = observed_polls.fetch_add(1, Ordering::SeqCst) + 1;
            if ordinal == 10 {
                observed_trigger
                    .lock()
                    .expect("test cancellation handle lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Deadline);
            }
        });
        *trigger.lock().expect("test cancellation handle lock") = Some(cancel.clone());

        let endpoint = Integer::one().shifted_left(63);
        let numeric = ValueType::Int(IntegerInterval::spanning(endpoint.clone(), endpoint));
        let value = OptionValue::from_admitted(numeric.clone(), None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(7);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::option(numeric),
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
                64,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 2,
                event: TypeLinkComparison,
                locus: link,
            }))
        );
        assert_eq!(budget.spent(), 2);
        assert_eq!(polls.load(Ordering::SeqCst), 10);
        assert_eq!(arena.resolve(link).expect("rooted link").argument(), 7);
    }

    /// A pre-cancelled bounded call stops at the original event even when its
    /// numeric type links would exceed B.
    /// Trace: FR-117-AC-3
    #[trace("TC-917", "FR-117-AC-3")]
    #[test]
    fn bounded_numeric_type_link_precancel_beats_oversized_endpoints() {
        let numeric = ValueType::Int(IntegerInterval::spanning(
            Integer::from(2_i64),
            Integer::from(2_i64),
        ));
        let value = OptionValue::from_admitted(numeric.clone(), None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(11),
            part: Occurrence,
        };
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Deadline);
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::option(numeric),
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
                1,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 0,
                event: ValueVisit,
                locus: at,
            }))
        );
        assert_eq!(budget.spent(), 0);
        assert_eq!(arena.resolve(at).expect("rooted occurrence").argument(), 11);
    }

    /// The direct API keeps the numeric helper unqualified. The caller's
    /// original cancellation and event denial retain their earlier priority.
    /// Trace: FR-117-AC-3, FR-117-AC-4
    #[trace("TC-917", "FR-117-AC-3", "FR-117-AC-4")]
    #[test]
    fn numeric_type_link_without_bound_preserves_event_precedence() {
        let numeric = ValueType::Int(IntegerInterval::spanning(Integer::zero(), Integer::one()));
        let value = OptionValue::from_admitted(numeric.clone(), None);
        let expected = ValueType::option(numeric);
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(12);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };

        let mut denied = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut denied,
                &Cancel::new(),
            ),
            Err(Stop::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                event: TypeLinkComparison,
                locus: link,
            })
        );
        assert_eq!(denied.spent(), 1);

        let mut unqualified = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut unqualified,
                &Cancel::new(),
            ),
            Err(Stop::UnsupportedHelper {
                family: UnsupportedHelperFamily::NumericDomain,
                locus: link,
            })
        );
        assert_eq!(unqualified.spent(), 2);

        let cancelled = Cancel::new();
        cancelled.cancel(CancelCause::Requested);
        let mut cancelled_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut cancelled_budget,
                &cancelled,
            ),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested,
                spent: 0,
                event: ValueVisit,
                locus: at,
            })
        );
        assert_eq!(cancelled_budget.spent(), 0);
    }

    /// A bounded Decimal link is admitted after its event; the link budget
    /// still wins before the helper can inspect an oversized endpoint.
    /// Trace: FR-118-AC-1, FR-118-AC-2
    #[trace("TC-918", "FR-118-AC-1", "FR-118-AC-2")]
    #[test]
    fn bounded_decimal_type_link_observes_event_before_size() {
        let decimal = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(2_i64),
                0,
                0,
                RoundingMode::Exact,
            )
            .expect("valid Decimal type"),
        );
        let expected = ValueType::option(decimal.clone());
        let value = OptionValue::from_admitted(decimal, None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(8);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };
        let mut denied = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut denied,
                &Cancel::new(),
                1,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                event: TypeLinkComparison,
                locus: link,
            }))
        );
        assert_eq!(denied.spent(), 1);
        let mut admitted = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut admitted,
                &Cancel::new(),
                1,
            ),
            Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                position: filament_exact::NumericTypeEndpoint::DecimalExpectedUpper,
                measured_bits: 2,
                limit_bits: 1,
                locus: link,
            })
        );
        assert_eq!(admitted.spent(), 2);
        assert_eq!(arena.resolve(link).expect("rooted link").argument(), 8);
    }

    fn decimal_link(lower: i64, upper: i64, min: u64, max: u64, mode: RoundingMode) -> ValueType {
        ValueType::Decimal(
            DecimalType::new(Integer::from(lower), Integer::from(upper), min, max, mode)
                .expect("valid Decimal type"),
        )
    }

    /// A prior argument spends two units; the nested Set/Option Decimal link
    /// is the fourth event of its own argument, at ordinal two.
    /// Trace: FR-118-AC-1
    #[trace("TC-918", "FR-118-AC-1")]
    #[test]
    fn bounded_decimal_nested_set_option_uses_rooted_cumulative_budget() {
        let decimal = decimal_link(-2, 3, 0, 2, RoundingMode::Exact);
        let first_expected = ValueType::option(decimal.clone());
        let first_value = OptionValue::from_admitted(decimal.clone(), None);
        let expected_set = CollectionType::new(
            CollectionKind::Set,
            ValueType::option(decimal.clone()),
            None,
        );
        let expected = ValueType::collection(expected_set.clone());
        let actual_set = CollectionType::new(CollectionKind::Set, ValueType::option(decimal), None);
        let value = from_admitted(actual_set, vec![]);
        let mut arena = MembershipPathArena::new().expect("arena");
        let first = MembershipLocus {
            path: arena.root(4),
            part: Occurrence,
        };
        let root = arena.root(5);
        let second = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(2),
        };
        let cancel = Cancel::new();
        let mut budget = SuppliedMembershipBudget::new(5);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &first_expected,
                &first_value,
                &mut arena,
                first,
                &mut budget,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(budget.spent(), 2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut budget,
                &cancel,
                2,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 5,
                spent: 5,
                requested: 1,
                event: TypeLinkComparison,
                locus: link,
            }))
        );
        assert_eq!(budget.spent(), 5);
        assert_eq!(arena.resolve(link).expect("rooted link").argument(), 5);

        let mut enough = SuppliedMembershipBudget::new(6);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &first_expected,
                &first_value,
                &mut arena,
                first,
                &mut enough,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut enough,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(enough.spent(), 6);

        let different_set = CollectionType::new(
            CollectionKind::Set,
            ValueType::option(decimal_link(-2, 3, 1, 2, RoundingMode::Exact)),
            None,
        );
        let mut unequal = SuppliedMembershipBudget::new(6);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &from_admitted(different_set, vec![]),
                &mut arena,
                second,
                &mut unequal,
                &cancel,
                2,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                cause: InvalidMembershipCause::Type,
                locus: link,
            }))
        );
        assert_eq!(unequal.spent(), 4);

        let sibling_type = ValueType::option(decimal_link(-2, 3, 0, 2, RoundingMode::Exact));
        let sequence = sequence_of(sibling_type.clone());
        let siblings = from_admitted(
            sequence.clone(),
            vec![
                OptionValue::from_admitted(decimal_link(-2, 3, 0, 2, RoundingMode::Exact), None),
                OptionValue::from_admitted(decimal_link(-2, 3, 0, 2, RoundingMode::Exact), None),
            ],
        );
        let mut sibling_budget = SuppliedMembershipBudget::new(10);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::collection(sequence),
                &siblings,
                &mut arena,
                second,
                &mut sibling_budget,
                &cancel,
                2,
            ),
            Ok(())
        );
        assert_eq!(sibling_budget.spent(), 10);

        let mut after_link = SuppliedMembershipBudget::new(4);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::collection(sequence_of(sibling_type)),
                &siblings,
                &mut arena,
                second,
                &mut after_link,
                &cancel,
                2,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 4,
                spent: 4,
                requested: 1,
                event: ChildScheduling,
                locus: MembershipLocus {
                    path: root,
                    part: Child(CollectionElement(1)),
                },
            }))
        );
        assert_eq!(after_link.spent(), 4);
    }

    /// Every coefficient endpoint is checked in expected-first order, even
    /// when a metadata field already differs.
    #[trace("TC-918", "FR-118-AC-2")]
    #[test]
    fn bounded_decimal_type_link_checks_four_endpoints_and_metadata() {
        use filament_exact::NumericTypeEndpoint as Endpoint;

        let small = decimal_link(0, 1, 0, 2, RoundingMode::Exact);
        for (expected, actual, position) in [
            (
                decimal_link(2, 2, 0, 2, RoundingMode::Exact),
                small.clone(),
                Endpoint::DecimalExpectedLower,
            ),
            (
                decimal_link(0, 2, 0, 2, RoundingMode::Exact),
                small.clone(),
                Endpoint::DecimalExpectedUpper,
            ),
            (
                small.clone(),
                decimal_link(2, 2, 0, 2, RoundingMode::Exact),
                Endpoint::DecimalActualLower,
            ),
            (
                small.clone(),
                decimal_link(0, 2, 0, 2, RoundingMode::Exact),
                Endpoint::DecimalActualUpper,
            ),
            (
                decimal_link(2, 2, 0, 2, RoundingMode::Exact),
                decimal_link(2, 2, 0, 2, RoundingMode::Exact),
                Endpoint::DecimalExpectedLower,
            ),
            (
                decimal_link(0, 2, 0, 2, RoundingMode::Exact),
                decimal_link(2, 2, 0, 2, RoundingMode::Exact),
                Endpoint::DecimalExpectedUpper,
            ),
            (
                small.clone(),
                decimal_link(2, 3, 0, 2, RoundingMode::Exact),
                Endpoint::DecimalActualLower,
            ),
        ] {
            let value = OptionValue::from_admitted(actual, None);
            let mut arena = MembershipPathArena::new().expect("arena");
            let root = arena.root(9);
            let at = MembershipLocus {
                path: root,
                part: Occurrence,
            };
            let link = MembershipLocus {
                path: root,
                part: TypeLink(0),
            };
            let mut budget = SuppliedMembershipBudget::new(2);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(expected),
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                    position,
                    measured_bits: 2,
                    limit_bits: 1,
                    locus: link,
                })
            );
            assert_eq!(budget.spent(), 2);
        }

        for actual in [
            decimal_link(0, 1, 1, 2, RoundingMode::Exact),
            decimal_link(0, 1, 0, 1, RoundingMode::Exact),
            decimal_link(0, 1, 0, 2, RoundingMode::TowardZero),
            decimal_link(-1, 1, 0, 2, RoundingMode::Exact),
            decimal_link(0, 0, 0, 2, RoundingMode::Exact),
        ] {
            let mut arena = MembershipPathArena::new().expect("arena");
            let root = arena.root(10);
            let at = MembershipLocus {
                path: root,
                part: Occurrence,
            };
            let link = MembershipLocus {
                path: root,
                part: TypeLink(0),
            };
            let mut budget = SuppliedMembershipBudget::new(2);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(small.clone()),
                    &OptionValue::from_admitted(actual, None),
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                    cause: InvalidMembershipCause::Type,
                    locus: link,
                }))
            );
            assert_eq!(budget.spent(), 2);
        }

        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(11);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::option(decimal_link(0, 1, 0, 2, RoundingMode::Exact)),
                &OptionValue::from_admitted(decimal_link(0, 2, 1, 2, RoundingMode::Exact), None),
                &mut arena,
                at,
                &mut budget,
                &Cancel::new(),
                1,
            ),
            Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                position: Endpoint::DecimalActualUpper,
                measured_bits: 2,
                limit_bits: 1,
                locus: link,
            })
        );

        let mut zero_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::option(decimal_link(0, 0, 0, 0, RoundingMode::Exact)),
                &OptionValue::from_admitted(decimal_link(0, 0, 0, 0, RoundingMode::Exact), None,),
                &mut arena,
                at,
                &mut zero_budget,
                &Cancel::new(),
                0,
            ),
            Err(BoundedSuppliedAdmissionError::NumericTypeSize {
                position: Endpoint::DecimalExpectedLower,
                measured_bits: 1,
                limit_bits: 0,
                locus: link,
            })
        );
        assert_eq!(zero_budget.spent(), 2);

        let mut one_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &ValueType::option(decimal_link(0, 0, 0, 0, RoundingMode::Exact)),
                &OptionValue::from_admitted(decimal_link(0, 0, 0, 0, RoundingMode::Exact), None),
                &mut arena,
                at,
                &mut one_budget,
                &Cancel::new(),
                1,
            ),
            Ok(())
        );
        assert_eq!(one_budget.spent(), 2);
    }

    /// Cancellation observed at the target event keeps prior spend; a late
    /// kernel poll keeps that event and the original cause.
    /// Trace: FR-118-AC-3
    #[trace("TC-918", "FR-118-AC-3")]
    #[test]
    fn bounded_decimal_type_link_retains_pre_and_late_cancellation() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let endpoint = Integer::one().shifted_left(127);
        let decimal = ValueType::Decimal(
            DecimalType::new(endpoint.clone(), endpoint, 0, 0, RoundingMode::Exact)
                .expect("valid Decimal type"),
        );
        let expected = ValueType::option(decimal.clone());
        let value = OptionValue::from_admitted(decimal, None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(14);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let before = Cancel::observing(move || {
            if observed_polls.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                observed_trigger
                    .lock()
                    .expect("test cancellation lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Requested);
            }
        });
        *trigger.lock().expect("test cancellation lock") = Some(before.clone());
        let mut pre_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut pre_budget,
                &before,
                128,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Requested,
                spent: 1,
                event: TypeLinkComparison,
                locus: link,
            }))
        );
        assert_eq!(pre_budget.spent(), 1);
        assert_eq!(polls.load(Ordering::SeqCst), 2);

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let during = Cancel::observing(move || {
            if observed_polls.fetch_add(1, Ordering::SeqCst) + 1 == 11 {
                observed_trigger
                    .lock()
                    .expect("test cancellation lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Deadline);
            }
        });
        *trigger.lock().expect("test cancellation lock") = Some(during.clone());
        let mut late_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut late_budget,
                &during,
                128,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 2,
                event: TypeLinkComparison,
                locus: link,
            }))
        );
        assert_eq!(late_budget.spent(), 2);
        assert_eq!(polls.load(Ordering::SeqCst), 11);
        assert_eq!(arena.resolve(link).expect("rooted link").argument(), 14);
    }

    /// The unbounded API refuses at the charged link, after event denial and
    /// cancellation have had their usual priority.
    /// Trace: FR-118-AC-4
    #[trace("TC-918", "FR-118-AC-4")]
    #[test]
    fn decimal_type_link_without_bound_preserves_event_precedence() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let decimal = decimal_link(0, 1, 0, 0, RoundingMode::Exact);
        let expected = ValueType::option(decimal.clone());
        let value = OptionValue::from_admitted(decimal, None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let root = arena.root(15);
        let at = MembershipLocus {
            path: root,
            part: Occurrence,
        };
        let link = MembershipLocus {
            path: root,
            part: TypeLink(0),
        };

        let mut denied = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut denied,
                &Cancel::new(),
            ),
            Err(Stop::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                event: TypeLinkComparison,
                locus: link,
            })
        );
        assert_eq!(denied.spent(), 1);

        let mut permitted = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut permitted,
                &Cancel::new(),
            ),
            Err(Stop::UnsupportedHelper {
                family: UnsupportedHelperFamily::DecimalDomain,
                locus: link,
            })
        );
        assert_eq!(permitted.spent(), 2);

        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let mut cancelled = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut cancelled,
                &cancel,
            ),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested,
                spent: 0,
                event: ValueVisit,
                locus: at,
            })
        );
        assert_eq!(cancelled.spent(), 0);

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let after_event = Cancel::observing(move || {
            if observed_polls.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
                observed_trigger
                    .lock()
                    .expect("test cancellation lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Deadline);
            }
        });
        *trigger.lock().expect("test cancellation lock") = Some(after_event.clone());
        let mut after_event_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut after_event_budget,
                &after_event,
            ),
            Err(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 2,
                event: TypeLinkComparison,
                locus: link,
            })
        );
        assert_eq!(after_event_budget.spent(), 2);
        assert_eq!(polls.load(Ordering::SeqCst), 3);
    }

    /// A single caller budget and B apply across two argument roots, including
    /// an equal rational type link on the second argument.
    /// Trace: FR-117-AC-1, FR-117-AC-2
    #[trace("TC-917", "FR-117-AC-1", "FR-117-AC-2")]
    #[test]
    fn bounded_numeric_type_links_share_budget_across_arguments() {
        let integer = ValueType::Int(IntegerInterval::spanning(Integer::zero(), Integer::one()));
        let rational = ValueType::Rational(
            RationalDomain::new(
                IntegerInterval::spanning(Integer::zero(), Integer::one()),
                IntegerInterval::spanning(Integer::one(), Integer::one()),
            )
            .expect("positive denominator range"),
        );
        let mut arena = MembershipPathArena::new().expect("arena");
        let first = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let second = MembershipLocus {
            path: arena.root(1),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(4);
        let cancel = Cancel::new();
        for (at, numeric) in [(first, integer), (second, rational)] {
            let value = OptionValue::from_admitted(numeric.clone(), None);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &ValueType::option(numeric),
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &cancel,
                    1,
                ),
                Ok(())
            );
        }
        assert_eq!(budget.spent(), 4);
        assert_eq!(arena.resolve(second).expect("second root").argument(), 1);
    }

    /// Supplied numeric domains stop before unbounded BigInt comparisons,
    /// including those reached through a retained nested type. The plain
    /// Integer kind still has a fixed-time kind check.
    #[trace("TC-908", "FR-109-AC-7", "FR-122-AC-3")]
    #[test]
    fn supplied_api_reports_unqualified_numeric_domain_before_comparison() {
        let interval = IntegerInterval::spanning(Integer::zero(), Integer::from(10_i64));
        let rational = RationalDomain::new(
            interval.clone(),
            IntegerInterval::spanning(Integer::one(), Integer::from(2_i64)),
        )
        .expect("positive denominator range");
        for (expected, value) in [
            (ValueType::Int(interval.clone()), integer(1)),
            (
                ValueType::Rational(rational),
                Value::Rational(Rational::from_integer(Integer::one())),
            ),
        ] {
            let mut arena = MembershipPathArena::new().expect("arena");
            let at = MembershipLocus {
                path: arena.root(0),
                part: Occurrence,
            };
            let mut budget = SuppliedMembershipBudget::new(1);
            assert_eq!(
                environment().admit_supplied::<InvalidMembershipCause>(
                    &expected,
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &Cancel::new(),
                ),
                Err(Stop::UnsupportedHelper {
                    family: UnsupportedHelperFamily::NumericDomain,
                    locus: at,
                })
            );
            assert_eq!(budget.spent(), 1);
        }

        let numeric = ValueType::Int(interval);
        let nested = OptionValue::from_admitted(numeric.clone(), None);
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(1),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &ValueType::option(numeric),
                &nested,
                &mut arena,
                at,
                &mut budget,
                &Cancel::new(),
            ),
            Err(Stop::UnsupportedHelper {
                family: UnsupportedHelperFamily::NumericDomain,
                locus: MembershipLocus {
                    path: at.path,
                    part: TypeLink(0),
                },
            })
        );
        assert_eq!(budget.spent(), 2);

        let mut kind_arena = MembershipPathArena::new().expect("arena");
        let kind_at = MembershipLocus {
            path: kind_arena.root(2),
            part: Occurrence,
        };
        let mut kind_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &ValueType::Integer,
                &integer(1),
                &mut kind_arena,
                kind_at,
                &mut kind_budget,
                &Cancel::new(),
            ),
            Ok(())
        );
        assert_eq!(kind_budget.spent(), 1);
    }

    /// The supplied API stops before the bool-only Decimal domain helper,
    /// both at a direct value and at a retained nested type comparison.
    #[trace("TC-908", "FR-109-AC-7")]
    #[test]
    fn supplied_api_reports_unqualified_decimal_before_the_helper() {
        let decimal_type = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(100_i64),
                2,
                2,
                RoundingMode::Exact,
            )
            .expect("bounded decimal fixture"),
        );
        let decimal = Value::Decimal(Decimal::new(Integer::one(), 0));
        let cancel = Cancel::new();
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(4);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &decimal_type,
                &decimal,
                &mut arena,
                at,
                &mut budget,
                &cancel,
            ),
            Err(Stop::UnsupportedHelper {
                family: UnsupportedHelperFamily::DecimalDomain,
                locus: at,
            })
        );
        assert_eq!(budget.spent(), 1);

        let mut nested_arena = MembershipPathArena::new().expect("arena");
        let nested_at = MembershipLocus {
            path: nested_arena.root(1),
            part: Occurrence,
        };
        let mut nested_budget = SuppliedMembershipBudget::new(4);
        let nested_value = OptionValue::from_admitted(decimal_type.clone(), None);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &ValueType::option(decimal_type),
                &nested_value,
                &mut nested_arena,
                nested_at,
                &mut nested_budget,
                &cancel,
            ),
            Err(Stop::UnsupportedHelper {
                family: UnsupportedHelperFamily::DecimalDomain,
                locus: MembershipLocus {
                    path: nested_at.path,
                    part: MembershipPart::TypeLink(0)
                },
            })
        );
        assert_eq!(nested_budget.spent(), 2);
    }

    /// Two Decimal arguments have exactly two owning value visits. The
    /// declared minimum scale bounds the normalization shift without a
    /// separate helper event or per-limb charge.
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-2", "FR-109-AC-8", "FR-122-AC-2")]
    #[test]
    fn bounded_decimal_uses_cumulative_exact_event_boundary() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let expected = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(100_i64),
                2,
                2,
                RoundingMode::Exact,
            )
            .expect("bounded Decimal declaration"),
        );
        let value = Value::Decimal(Decimal::new(Integer::one(), 0));
        let mut arena = MembershipPathArena::new().expect("arena");
        let first = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let second = MembershipLocus {
            path: arena.root(1),
            part: MembershipPart::Value,
        };
        let cancel = Cancel::new();

        let mut exact = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected, &value, &mut arena, first, &mut exact, &cancel, 7,
            ),
            Ok(())
        );
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected, &value, &mut arena, second, &mut exact, &cancel, 7,
            ),
            Ok(())
        );
        assert_eq!(exact.spent(), 2);

        let mut one_less = SuppliedMembershipBudget::new(1);
        let denied_polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&denied_polls);
        let denied_cancel = Cancel::observing(move || {
            observed_polls.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                first,
                &mut one_less,
                &cancel,
                7,
            ),
            Ok(())
        );
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                second,
                &mut one_less,
                &denied_cancel,
                7,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                event: MembershipEvent::ValueVisit,
                locus: second,
            }))
        );
        assert_eq!(one_less.spent(), 1);
        assert_eq!(denied_polls.load(Ordering::SeqCst), 1);
        assert_eq!(arena.resolve(second).expect("second root").argument(), 1);

        let mut zero = SuppliedMembershipBudget::new(0);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected, &value, &mut arena, first, &mut zero, &cancel, 7,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Limit {
                ceiling: 0,
                spent: 0,
                requested: 1,
                event: MembershipEvent::ValueVisit,
                locus: first,
            }))
        );
        assert_eq!(zero.spent(), 0);
    }

    /// The magnitude premise is checked before invoking the helper; a
    /// completed nonmember is still a typed payload refusal at the same root.
    #[trace("TC-908", "FR-109-AC-4", "FR-109-AC-8", "FR-122-AC-2")]
    #[test]
    fn bounded_decimal_retains_size_and_nonmembership_locus() {
        let expected = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(100_i64),
                2,
                2,
                RoundingMode::Exact,
            )
            .expect("bounded Decimal declaration"),
        );
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(5),
            part: MembershipPart::Value,
        };
        let mut size_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &Value::Decimal(Decimal::new(Integer::one(), 0)),
                &mut arena,
                at,
                &mut size_budget,
                &Cancel::new(),
                6,
            ),
            Err(BoundedSuppliedAdmissionError::DecimalSize {
                operand: DecimalMembershipOperand::Upper,
                measured_bits: 7,
                limit_bits: 6,
                locus: at,
            })
        );
        assert_eq!(size_budget.spent(), 1);

        let mut coefficient_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &Value::Decimal(Decimal::new(Integer::from(128_i64), 0)),
                &mut arena,
                at,
                &mut coefficient_budget,
                &Cancel::new(),
                7,
            ),
            Err(BoundedSuppliedAdmissionError::DecimalSize {
                operand: DecimalMembershipOperand::Coefficient,
                measured_bits: 8,
                limit_bits: 7,
                locus: at,
            })
        );
        assert_eq!(coefficient_budget.spent(), 1);

        let lower_first = ValueType::Decimal(
            DecimalType::new(
                Integer::from(64_i64),
                Integer::from(65_i64),
                0,
                0,
                RoundingMode::Exact,
            )
            .expect("bounded Decimal declaration"),
        );
        let mut lower_budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &lower_first,
                &Value::Decimal(Decimal::new(Integer::one(), 0)),
                &mut arena,
                at,
                &mut lower_budget,
                &Cancel::new(),
                6,
            ),
            Err(BoundedSuppliedAdmissionError::DecimalSize {
                operand: DecimalMembershipOperand::Lower,
                measured_bits: 7,
                limit_bits: 6,
                locus: at,
            })
        );
        assert_eq!(lower_budget.spent(), 1);

        let prior = MembershipLocus {
            path: arena.root(4),
            part: MembershipPart::Value,
        };
        let mut invalid_budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &Value::Decimal(Decimal::new(Integer::one(), 0)),
                &mut arena,
                prior,
                &mut invalid_budget,
                &Cancel::new(),
                7,
            ),
            Ok(())
        );
        assert_eq!(invalid_budget.spent(), 1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &Value::Decimal(Decimal::new(Integer::from(101_i64), 0)),
                &mut arena,
                at,
                &mut invalid_budget,
                &Cancel::new(),
                7,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Invalid {
                cause: InvalidMembershipCause::Payload,
                locus: at,
            }))
        );
        assert_eq!(invalid_budget.spent(), 2);
    }

    /// The FSV projection preserves a constructed kernel resource failure's
    /// actual native request and rooted locus. Exact TC-920 tests the kernel's
    /// production allocation and checked-capacity mechanisms separately.
    #[trace("TC-908", "FR-109-AC-8", "FR-122-AC-2")]
    #[test]
    fn decimal_kernel_resource_failures_project_without_partial_admission() {
        let arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(9),
            part: MembershipPart::Value,
        };
        let capacity: Result<Option<bool>, BoundedSuppliedAdmissionError<InvalidMembershipCause>> =
            decimal_value_result(
                Err(DecimalMembershipFailure::Capacity { magnitude_bits: 65 }),
                at,
                1,
            );
        assert_eq!(
            capacity,
            Err(BoundedSuppliedAdmissionError::DecimalCapacity {
                magnitude_bits: 65,
                locus: at,
            })
        );
        let allocation: Result<
            Option<bool>,
            BoundedSuppliedAdmissionError<InvalidMembershipCause>,
        > = decimal_value_result(
            Err(DecimalMembershipFailure::Allocation {
                additional_elements: 3,
                element_width: 4,
                layout_bytes: 12,
            }),
            at,
            1,
        );
        assert_eq!(
            allocation,
            Err(BoundedSuppliedAdmissionError::DecimalAllocation {
                additional_elements: 3,
                element_width: 4,
                layout_bytes: 12,
                locus: at,
            })
        );
        assert_eq!(arena.resolve(at).expect("resource locus").argument(), 9);
    }

    /// Cancellation observed by the kernel after the owning value event
    /// retains the original handle's cause and the already-spent budget.
    #[trace("TC-908", "FR-109-AC-3", "FR-109-AC-8", "FR-122-AC-2")]
    #[test]
    fn bounded_decimal_maps_original_handle_cancellation_during_helper() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let polls = Arc::new(AtomicUsize::new(0));
        let trigger = Arc::new(Mutex::new(None::<Cancel>));
        let observed_polls = Arc::clone(&polls);
        let observed_trigger = Arc::clone(&trigger);
        let cancel = Cancel::observing(move || {
            if observed_polls.fetch_add(1, Ordering::SeqCst) + 1 == 4 {
                observed_trigger
                    .lock()
                    .expect("test cancellation lock")
                    .take()
                    .expect("test cancellation handle")
                    .cancel(CancelCause::Deadline);
            }
        });
        *trigger.lock().expect("test cancellation lock") = Some(cancel.clone());

        let expected = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(100_i64),
                2,
                2,
                RoundingMode::Exact,
            )
            .expect("bounded Decimal declaration"),
        );
        let value = Value::Decimal(Decimal::new(Integer::one(), 0));
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(8),
            part: MembershipPart::Value,
        };
        let prior = MembershipLocus {
            path: arena.root(7),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                prior,
                &mut budget,
                &Cancel::new(),
                7,
            ),
            Ok(())
        );
        assert_eq!(budget.spent(), 1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
                7,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(Stop::Cancelled {
                cause: CancelCause::Deadline,
                spent: 2,
                event: MembershipEvent::ValueVisit,
                locus: at,
            }))
        );
        assert_eq!(budget.spent(), 2);
        assert_eq!(cancel.tripped(), Some(CancelCause::Deadline));
        assert!(polls.load(Ordering::SeqCst) >= 4);
    }

    /// A union carrier cannot be admitted without a union declaration.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked composite identities without minting them in production"
    )]
    #[test]
    fn supplied_api_refuses_union_without_a_union_declaration() {
        let declaration = crate::test_identity::node(10);
        let value = UnionValue::from_admitted(
            UnionMember::from_admitted(declaration.clone(), "m").expect("fixture union member"),
            vec![integer(1)],
        );
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(2);
        assert_eq!(
            environment().admit_supplied::<InvalidMembershipCause>(
                &ValueType::Composite(declaration.clone()),
                &value,
                &mut arena,
                at,
                &mut budget,
                &Cancel::new(),
            ),
            Err(Stop::Invalid {
                cause: InvalidMembershipCause::UnsupportedUnion,
                locus: at,
            })
        );
        assert_eq!(budget.spent(), 2);
    }

    struct CancelAtReservation<'a> {
        cancel: &'a Cancel,
    }

    impl ReservationPolicy for CancelAtReservation<'_> {
        fn permit(&self, _request: StorageRequest) -> bool {
            self.cancel.cancel(CancelCause::Requested);
            true
        }
    }

    /// Cancellation on the caller's handle during storage reservation is
    /// observed before the next child event; no replacement handle is used.
    /// Trace: FR-109-AC-3
    #[trace("TC-908", "FR-109-AC-3")]
    #[test]
    fn supplied_api_polls_original_handle_after_a_helper_boundary() {
        let (environment, expected, value) = nested_reference();
        let cancel = Cancel::new();
        let mut arena = MembershipPathArena::new().expect("arena");
        arena.probe_growth(1).expect("test observation reserves");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(10);
        let result = environment.admit_supplied_with::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            at,
            &mut budget,
            &cancel,
            &CancelAtReservation { cancel: &cancel },
        );
        assert_eq!(
            result,
            Err(Stop::Cancelled {
                cause: CancelCause::Requested,
                spent: 3,
                event: ChildScheduling,
                locus: MembershipLocus {
                    path: at.path,
                    part: Child(OptionPayload)
                },
            })
        );
        assert_eq!(budget.spent(), 3);
        assert_eq!(cancel.tripped(), Some(CancelCause::Requested));
        assert_eq!(arena.growth_observation().0, 0, "no child was scheduled");
    }

    /// The real pending-vector reservation is denied before any child event;
    /// restoring the reservation yields the same membership result.
    /// Trace: FR-109-AC-5
    #[trace("TC-908", "FR-109-AC-5")]
    #[test]
    fn supplied_api_reports_real_worklist_denial_and_recovers_on_retry() {
        let (environment, expected, value) = nested_reference();
        let cancel = Cancel::new();
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: Occurrence,
        };
        let mut budget = SuppliedMembershipBudget::new(10);
        let policy = DenyAll {
            seen: Cell::new(None),
        };
        let result = environment.admit_supplied_with::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            at,
            &mut budget,
            &cancel,
            &policy,
        );
        let request = StorageRequest::new(1, StorageUnit::AdditionalElements);
        assert_eq!(
            result,
            Err(Stop::Allocation {
                request,
                locus: MembershipLocus {
                    path: at.path,
                    part: Child(OptionPayload)
                },
            })
        );
        assert_eq!(policy.seen.get(), Some(request));
        assert_eq!(budget.spent(), 3);
        let mut retry_arena = MembershipPathArena::new().expect("arena");
        let retry_at = MembershipLocus {
            path: retry_arena.root(0),
            part: Occurrence,
        };
        let mut retry_budget = SuppliedMembershipBudget::new(10);
        assert_eq!(
            environment.admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut retry_arena,
                retry_at,
                &mut retry_budget,
                &cancel,
            ),
            Ok(())
        );
        assert_eq!(retry_budget.spent(), 10);
    }

    struct RecordReservations {
        requests: RefCell<Vec<StorageRequest>>,
        deny_call: Option<usize>,
    }

    impl RecordReservations {
        fn new(max_requests: usize, deny_call: Option<usize>) -> Self {
            let mut requests = Vec::new();
            requests
                .try_reserve_exact(max_requests)
                .expect("test observation reserves");
            Self {
                requests: RefCell::new(requests),
                deny_call,
            }
        }
    }

    impl ReservationPolicy for RecordReservations {
        fn permit(&self, request: StorageRequest) -> bool {
            let mut requests = self.requests.borrow_mut();
            let call = requests.len();
            requests.push(request);
            self.deny_call != Some(call)
        }
    }

    /// An isolated resource probe, outside the default unit-test lane. The
    /// 10k oracle is 1 outer visit + 2 type links + 10k child schedules +
    /// 10k element visits = 20,003, independent of the budget counter.
    /// Trace: FR-109-AC-1, FR-109-AC-5
    #[trace("TC-908", "FR-109-AC-1", "FR-109-AC-5")]
    #[test]
    #[ignore = "resource probe: run alone in the IR-714 performance lane"]
    fn supplied_path_arena_growth_probe_10k() {
        for count in [1_000_usize, 5_000, 10_000] {
            let sequence = sequence_of(ValueType::Integer);
            let value = from_admitted(sequence.clone(), (0..count as i64).map(integer).collect());
            let expected = ValueType::collection(sequence);
            let mut arena = MembershipPathArena::new().expect("arena");
            arena
                .probe_growth(count)
                .expect("test observation reserves");
            let at = MembershipLocus {
                path: arena.root(7),
                part: Occurrence,
            };
            let cancel = Cancel::new();
            let mut budget = SuppliedMembershipBudget::new(2 * count as u64 + 3);
            let policy = RecordReservations::new(count + 1, None);
            let env = environment();
            let started = Instant::now();
            let result = env.admit_supplied_with::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &cancel,
                &policy,
            );
            let elapsed = started.elapsed();
            assert_eq!(result, Ok(()));
            assert_eq!(budget.spent(), 2 * count as u64 + 3);
            let (nodes, probe) = arena.growth_observation();
            assert_eq!(nodes, count);
            assert!(!probe.truncated);
            let requests = policy.requests.borrow();
            assert_eq!(
                requests.first().copied(),
                Some(StorageRequest::new(count, StorageUnit::AdditionalElements))
            );
            assert_eq!(requests.len(), probe.transitions.len() + 1);
            let copied_bound: u128 = probe
                .transitions
                .iter()
                .map(|(before, _)| {
                    (*before as u128) * (MembershipPathArena::path_node_size() as u128)
                })
                .sum();
            let path_requests = &requests[1..];
            let request_sample = &path_requests[..path_requests.len().min(16)];
            let transition_sample = &probe.transitions[..probe.transitions.len().min(16)];
            std::println!(
                "path_arena count={count} events={} nodes={nodes} path_reservations={} first_requests={request_sample:?} last_request={:?} first_transitions={transition_sample:?} last_transition={:?} copied_bound_bytes={copied_bound} elapsed={elapsed:?}",
                budget.spent(),
                path_requests.len(),
                path_requests.last(),
                probe.transitions.last(),
            );
            assert!(
                copied_bound <= (2 * count as u128 * MembershipPathArena::path_node_size() as u128),
                "path arena copying exceeds a linear bound"
            );
            if count == 10_000 {
                assert!(
                    requests.len() >= 3,
                    "probe needs a later actual path-growth boundary"
                );
                let denied_request = requests[2];
                drop(requests);
                let mut denied_arena = MembershipPathArena::new().expect("arena");
                denied_arena
                    .probe_growth(count)
                    .expect("test observation reserves");
                let denied_at = MembershipLocus {
                    path: denied_arena.root(7),
                    part: Occurrence,
                };
                let mut denied_budget = SuppliedMembershipBudget::new(2 * count as u64 + 3);
                let denied_policy = RecordReservations::new(count + 1, Some(2));
                let denied = environment().admit_supplied_with::<InvalidMembershipCause>(
                    &expected,
                    &value,
                    &mut denied_arena,
                    denied_at,
                    &mut denied_budget,
                    &cancel,
                    &denied_policy,
                );
                let Err(Stop::Allocation { request, locus }) = denied else {
                    panic!("expected a path-growth denial, got {denied:?}");
                };
                assert_eq!(request, denied_request);
                assert_eq!(
                    denied_policy.requests.borrow().get(2).copied(),
                    Some(request)
                );
                let (retained, _) = denied_arena.growth_observation();
                assert_eq!(locus.part, Child(CollectionElement(count - 1 - retained)));
                let resolved = denied_arena
                    .resolve(locus)
                    .expect("denied parent path resolves");
                assert_eq!(resolved.argument(), 7);
                assert_eq!(
                    resolved.part(),
                    Child(CollectionElement(count - 1 - retained))
                );
                assert_eq!(resolved.steps_from_leaf().count(), 0);
                assert_eq!(denied_budget.spent(), 3 + retained as u64 + 1);
                let mut retry_arena = MembershipPathArena::new().expect("arena");
                let retry_at = MembershipLocus {
                    path: retry_arena.root(7),
                    part: Occurrence,
                };
                let mut retry_budget = SuppliedMembershipBudget::new(20_003);
                assert_eq!(
                    environment().admit_supplied::<InvalidMembershipCause>(
                        &expected,
                        &value,
                        &mut retry_arena,
                        retry_at,
                        &mut retry_budget,
                        &cancel,
                    ),
                    Ok(())
                );
                assert_eq!(retry_budget.spent(), 20_003);
            }
        }
    }

    /// Carried quantities are retained `Value::Quantity` leaves whose values
    /// must already fit the declared carrier grid, even when that carrier's
    /// conversion mode permits rounding.
    /// Trace: FR-497-AC-6, FR-142-AC-30
    #[trace("TC-1287", "FR-497-AC-6", "FR-142-AC-30")]
    #[test]
    fn carried_quantity_admission_checks_unit_and_carrier_grid() {
        use filament_exact::{CarriedQuantityType, Quantity, QuantityCarrier, UnitId};

        let unit = UnitId::declared(crate::test_identity::node(91));
        let other_unit = UnitId::declared(crate::test_identity::node(92));
        let decimal = DecimalType::new(
            Integer::from(-100_i64),
            Integer::from(100_i64),
            2,
            2,
            RoundingMode::NearestEven,
        )
        .expect("valid carrier");
        let decimal_type = ValueType::carried_quantity(CarriedQuantityType::new(
            unit.clone(),
            QuantityCarrier::Decimal(decimal),
        ));
        let quantity = |numerator: i64, denominator: i64, unit| {
            Value::Quantity(Quantity::new(
                Rational::new(Integer::from(numerator), Integer::from(denominator))
                    .expect("positive denominator"),
                unit,
            ))
        };
        let environment = environment();

        assert!(environment
            .admits(&decimal_type, &quantity(1, 4, unit.clone()))
            .expect("admission"));
        assert!(!environment
            .admits(&decimal_type, &quantity(1, 3, unit.clone()))
            .expect("admission"));
        assert!(!environment
            .admits(&decimal_type, &quantity(1, 4, other_unit))
            .expect("admission"));

        let integer_type = ValueType::carried_quantity(CarriedQuantityType::new(
            unit.clone(),
            QuantityCarrier::Integer {
                domain: IntegerInterval::spanning(Integer::from(-2_i64), Integer::from(2_i64)),
                rounding: RoundingMode::NearestEven,
            },
        ));
        assert!(environment
            .admits(&integer_type, &quantity(2, 1, unit.clone()))
            .expect("admission"));
        assert!(!environment
            .admits(&integer_type, &quantity(5, 2, unit.clone()))
            .expect("admission"));
        assert!(!environment
            .admits(&integer_type, &quantity(3, 1, unit.clone()))
            .expect("admission"));

        let rational_type = ValueType::carried_quantity(CarriedQuantityType::new(
            unit.clone(),
            QuantityCarrier::Rational(
                filament_exact::RationalDomain::new(
                    IntegerInterval::spanning(Integer::from(-3_i64), Integer::from(7_i64)),
                    IntegerInterval::spanning(Integer::one(), Integer::from(12_i64)),
                )
                .expect("valid rational bounds"),
            ),
        ));
        assert!(environment
            .admits(&rational_type, &quantity(1, 4, unit.clone()))
            .expect("rational carrier admits an in-range exact value"));
        assert!(!environment
            .admits(&rational_type, &quantity(8, 1, unit))
            .expect("rational carrier refuses an out-of-range exact value"));
    }

    /// Bounded admission reports oversized integer carrier endpoints before
    /// comparison and gives a foreign-unit value precedence over its size.
    /// Trace: FR-497-AC-6, FR-142-AC-30
    #[trace("TC-1287", "FR-497-AC-6", "FR-142-AC-30")]
    #[test]
    fn bounded_carried_quantity_checks_endpoints_and_unit_first() {
        use filament_exact::NumericMembershipOperand as Operand;
        use filament_exact::{CarriedQuantityType, Quantity, QuantityCarrier, UnitId};

        let unit = UnitId::declared(crate::test_identity::node(93));
        let other_unit = UnitId::declared(crate::test_identity::node(94));
        let oversized = Integer::one().shifted_left(8);
        let value = Value::Quantity(Quantity::new(
            Rational::from_integer(Integer::zero()),
            unit.clone(),
        ));
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(11),
            part: MembershipPart::Value,
        };
        let cancel = Cancel::new();

        for (lower, upper, operand) in [
            (oversized.neg(), Integer::one(), Operand::IntegerLower),
            (
                Integer::one().neg(),
                oversized.clone(),
                Operand::IntegerUpper,
            ),
        ] {
            let expected = ValueType::carried_quantity(CarriedQuantityType::new(
                unit.clone(),
                QuantityCarrier::Integer {
                    domain: IntegerInterval::spanning(lower, upper),
                    rounding: RoundingMode::Exact,
                },
            ));
            let mut budget = SuppliedMembershipBudget::new(1);
            assert_eq!(
                environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                    &expected,
                    &value,
                    &mut arena,
                    at,
                    &mut budget,
                    &cancel,
                    1,
                ),
                Err(BoundedSuppliedAdmissionError::NumericSize {
                    operand,
                    measured_bits: 9,
                    limit_bits: 1,
                    locus: at,
                })
            );
            assert_eq!(budget.spent(), 1);
        }

        let expected = ValueType::carried_quantity(CarriedQuantityType::new(
            unit,
            QuantityCarrier::Decimal(
                filament_exact::DecimalType::new(
                    Integer::from(-100_i64),
                    Integer::from(100_i64),
                    2,
                    2,
                    RoundingMode::Exact,
                )
                .expect("valid Decimal carrier"),
            ),
        ));
        let enormous = Integer::one().shifted_left(128);
        let oversized_quantity = Value::Quantity(Quantity::new(
            Rational::new(enormous.clone(), enormous.add(&Integer::one()))
                .expect("positive denominator"),
            other_unit,
        ));
        let mut budget = SuppliedMembershipBudget::new(1);
        assert_eq!(
            environment().admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                &expected,
                &oversized_quantity,
                &mut arena,
                at,
                &mut budget,
                &cancel,
                1,
            ),
            Err(BoundedSuppliedAdmissionError::Admission(
                SuppliedAdmissionError::Invalid {
                    cause: InvalidMembershipCause::Type,
                    locus: at,
                }
            ))
        );
        assert_eq!(budget.spent(), 1);
    }
}
