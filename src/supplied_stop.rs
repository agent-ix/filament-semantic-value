// SPDX-License-Identifier: AGPL-3.0-or-later
//! The supplied-value stop records (FR-277, QSpec FR-323): the phase, event,
//! locus, limit, storage and cause a pre-call stop carries, the failure that
//! wraps them, and the [`SuppliedRun`] that carries both phase budgets and the
//! original cancellation handle through every supplied argument and produces
//! them.
//!
//! The units are logical helper events, not evaluator charges: a pre-call
//! stop reports zero evaluation consumption and has no kernel charge point
//! (FR-277 "Projection into existing FSL carriers"). Membership events are
//! this crate's (`supplied_membership`); a conversion event is charged by the
//! crate that converts supplied JSON values into kernel values, to the same
//! run (FR-098). Each event has exactly one initiating-phase owner.

use alloc::boxed::Box;
use alloc::vec::Vec;

use filament_exact::{
    Bounds, CancelCause, LimitKind, Needed, NumericMembershipOperand, PhysicalStop, Stop,
    StorageBudget, Value, ValueType,
};

use crate::call::InputRefusal;
use crate::catalog::InternalFault;
use crate::declaration::TypeEnvironment;
use crate::supplied_membership::{
    BoundedSuppliedAdmissionError, DecimalMembershipOperand, InvalidMembershipCause,
    MembershipEvent, MembershipLocus, MembershipPart, MembershipPathArena, PathArenaCapacity,
    PathArenaCapacityUnit, PathStep, QuantityBoundEndpoint, SuppliedAdmissionError,
    SuppliedMembershipBudget, UnsupportedHelperFamily,
};

/// The setting name of A, FR-277's caller-owned admission ceiling.
pub const ADMISSION_WORK_UNITS: &str = "supplied.admission_work_units";

/// The setting name of H, FR-277's caller-owned conversion ceiling.
pub const CONVERSION_WORK_UNITS: &str = "supplied.conversion_work_units";

/// The setting name of B, FR-277's caller-owned numeric magnitude bound.
pub const NUMERIC_MAGNITUDE_BITS: &str = "supplied.numeric_magnitude_bits";

/// The phase that initiated a supplied-value event and owns its budget.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SuppliedPhase {
    /// Direct or final checked-call membership, charged to A.
    Admission,
    /// Replay witness conversion, charged to H.
    Conversion,
}

impl SuppliedPhase {
    /// The wire spelling of the phase.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admission => "admission",
            Self::Conversion => "conversion",
        }
    }

    /// The caller field that bounds this phase's helper work.
    #[must_use]
    pub const fn field(self) -> &'static str {
        match self {
            Self::Admission => ADMISSION_WORK_UNITS,
            Self::Conversion => CONVERSION_WORK_UNITS,
        }
    }
}

/// The actual logical event a supplied-phase stop happened at (QSpec FR-323
/// "Pre-call result context").
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SuppliedEvent {
    /// FSV: one runtime occurrence visit.
    ValueVisit,
    /// FSV: one compared pair of type-chain links.
    TypeComparison,
    /// FSV: one child scheduling operation.
    ChildScheduling,
    /// FSV or conversion: one descriptor query.
    DescriptorQuery,
    /// Conversion: reading and locally validating one witness node.
    WitnessPreflight,
    /// Conversion: constructing one converted kernel node.
    WitnessMaterialization,
    /// FR-098's per-argument converted-node counter C.
    ConvertedNode,
    /// The per-argument semantic `value_occurrences` counter.
    ValueOccurrence,
}

impl SuppliedEvent {
    /// The wire spelling of the event.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValueVisit => "value-visit",
            Self::TypeComparison => "type-comparison",
            Self::ChildScheduling => "child-scheduling",
            Self::DescriptorQuery => "descriptor-query",
            Self::WitnessPreflight => "witness-preflight",
            Self::WitnessMaterialization => "witness-materialization",
            Self::ConvertedNode => "converted-node",
            Self::ValueOccurrence => "value-occurrence",
        }
    }
}

/// Where in a supplied argument a stop happened, in its producer's own
/// typed terms. No fabricated empty path is ever carried: an unavailable
/// locus is `None` on the context.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SuppliedLocus {
    /// A membership event: the zero-based supplied argument, the retained
    /// child edges from the current occurrence back to that argument's root
    /// (leaf first), and the local part of the occurrence.
    Membership {
        /// The zero-based supplied argument at the path root.
        argument: usize,
        /// Child edges from the current occurrence to the root.
        steps_from_leaf: Vec<PathStep>,
        /// The final event part.
        part: MembershipPart,
    },
    /// A conversion event: the zero-based argument and the zero-based
    /// preorder position of the witness node within it.
    Witness {
        /// The zero-based supplied argument.
        argument: usize,
        /// The node's preorder position in that argument's witness.
        position: u64,
    },
}

/// Which counter a limit stop denied.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SuppliedLimitKind {
    /// A: cumulative admission helper events.
    AdmissionWorkUnits,
    /// H: cumulative conversion helper events.
    ConversionWorkUnits,
    /// The semantic occurrence count, bounded by `value_occurrences`.
    ValueOccurrences,
    /// A decimal quantity magnitude's power-of-ten expansion, bounded by
    /// `scale_expansion`.
    ScaleExpansion,
    /// B: one numeric operand's bit length, bounded per operand with no
    /// cumulative counter.
    NumericMagnitudeBits,
    /// Another kernel value limit of the caller's bounds, named by the kernel.
    Value(LimitKind),
}

impl SuppliedLimitKind {
    /// The caller field that raises this bound.
    #[must_use]
    pub fn field(self) -> &'static str {
        match self {
            Self::AdmissionWorkUnits => ADMISSION_WORK_UNITS,
            Self::ConversionWorkUnits => CONVERSION_WORK_UNITS,
            Self::ValueOccurrences => "value_occurrences",
            Self::ScaleExpansion => "scale_expansion",
            Self::NumericMagnitudeBits => NUMERIC_MAGNITUDE_BITS,
            Self::Value(kind) => kind.as_str(),
        }
    }
}

/// The checked count a denied event would have reached.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AttemptedCount {
    /// The exact attempted count.
    Count(u64),
    /// The counter's representation overflowed; nothing wrapped.
    Overflow,
}

/// The pre-call limit record (FR-277 "Projection into existing FSL
/// carriers"): the numerical meanings of `Incomplete` without a charge point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SuppliedLimit {
    /// The denied counter.
    pub limit_kind: SuppliedLimitKind,
    /// The configured ceiling.
    pub limit: u64,
    /// The exact denied amount (one for A and H).
    pub next_charge: u64,
    /// The checked attempted count.
    pub counter: AttemptedCount,
    /// The numeric operand B denied; `None` for every other counter.
    pub operand: Option<SuppliedNumericOperand>,
}

/// The numeric operand a B stop names (QSpec FR-323 "Numeric magnitude
/// bound"): a value-in-domain operand, or an endpoint of a compared pair of
/// type-chain links.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuppliedNumericOperand {
    /// An operand of one value-in-domain comparison.
    Value(NumericMembershipOperand),
    /// An operand of one Decimal value-in-domain comparison.
    Decimal(DecimalMembershipOperand),
    /// A bound of one retained `BoundedQuantity` type-link comparison.
    QuantityBound(QuantityBoundEndpoint),
}

impl SuppliedNumericOperand {
    /// The wire spelling of the operand.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Value(operand) => match operand {
                NumericMembershipOperand::IntegerValue => "value",
                NumericMembershipOperand::IntegerLower => "lower",
                NumericMembershipOperand::IntegerUpper => "upper",
                NumericMembershipOperand::RationalNumerator => "value-numerator",
                NumericMembershipOperand::RationalDenominator => "value-denominator",
                NumericMembershipOperand::RationalNumeratorLower => "numerator-lower",
                NumericMembershipOperand::RationalNumeratorUpper => "numerator-upper",
                NumericMembershipOperand::RationalDenominatorLower => "denominator-lower",
                NumericMembershipOperand::RationalDenominatorUpper => "denominator-upper",
            },
            Self::QuantityBound(endpoint) => match endpoint {
                QuantityBoundEndpoint::ExpectedMinimum => "type-link-expected-minimum",
                QuantityBoundEndpoint::ExpectedMaximum => "type-link-expected-maximum",
                QuantityBoundEndpoint::ActualMinimum => "type-link-actual-minimum",
                QuantityBoundEndpoint::ActualMaximum => "type-link-actual-maximum",
            },
            Self::Decimal(operand) => match operand {
                DecimalMembershipOperand::Coefficient => "coefficient",
                DecimalMembershipOperand::Lower => "lower",
                DecimalMembershipOperand::Upper => "upper",
            },
        }
    }
}

impl SuppliedLimit {
    /// The caller field that raises this bound.
    #[must_use]
    pub fn field(&self) -> &'static str {
        self.limit_kind.field()
    }
}

/// The measured unit of a failed reservation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SuppliedStorageUnit {
    /// Native bytes.
    Bytes,
    /// Distinct path-arena identifiers.
    ArenaIdentifiers,
}

/// The measured request of a storage or capacity stop, in its native unit.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SuppliedStorage {
    /// The exact amount submitted to the reservation.
    pub requested: u64,
    /// Its native unit.
    pub unit: SuppliedStorageUnit,
}

/// The five closed causes of a supplied-phase stop (QSpec FR-323).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SuppliedCause {
    /// A helper or counter ceiling denied the next event.
    Limit(SuppliedLimit),
    /// The input failed membership; the original refusal and, where FSV
    /// reported it, the membership cause.
    Input {
        /// The original input refusal.
        refusal: InputRefusal,
        /// FSV's membership cause, when membership found the fault.
        membership: Option<InvalidMembershipCause>,
    },
    /// The original caller [`filament_exact::Cancel`] stopped the phase.
    Cancelled(CancelCause),
    /// A fallible reservation was denied by the allocator.
    Storage(SuppliedStorage),
    /// A reservation size could not be represented.
    Capacity(SuppliedStorage),
}

/// The context every supplied-phase stop carries (QSpec FR-323):
/// `{ phase, parameter, event, locus, consumed, cause }` with the cause in
/// [`SuppliedStop::cause`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuppliedContext {
    /// The actual initiating owner.
    pub phase: SuppliedPhase,
    /// The zero-based declared parameter position, when known.
    pub parameter: Option<usize>,
    /// The actual owning event; `None` for a cancellation outside a
    /// scheduled event.
    pub event: Option<SuppliedEvent>,
    /// The producer's typed locus, when available.
    pub locus: Option<SuppliedLocus>,
    /// The successful prefix of the owning counter: cumulative for A and H,
    /// per argument for C and `value_occurrences`. A denied step is never in
    /// it.
    pub consumed: u64,
}

/// A phase-marked pre-call stop: no evaluation ran, nothing was charged to
/// the evaluator's meter and no partial value exists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuppliedStop {
    /// The phase context.
    pub context: SuppliedContext,
    /// Why the phase stopped.
    pub cause: SuppliedCause,
}

impl SuppliedStop {
    /// The limit record, when a ceiling denied the event.
    #[must_use]
    pub const fn limit(&self) -> Option<&SuppliedLimit> {
        match &self.cause {
            SuppliedCause::Limit(limit) => Some(limit),
            SuppliedCause::Input { .. }
            | SuppliedCause::Cancelled(_)
            | SuppliedCause::Storage(_)
            | SuppliedCause::Capacity(_) => None,
        }
    }
}

/// A supplied-admission walk reached a helper family whose supplied-value
/// contract FSV has not qualified (IR-714): the walk stopped before that
/// helper ran. It is distinct from invalid input, a limit, a cancellation,
/// storage and capacity, and never a [`SuppliedCause`] arm.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsupportedHelperStop {
    /// The phase context at the stop.
    pub context: SuppliedContext,
    /// The helper family that remains an implementation dependency.
    pub family: UnsupportedHelperFamily,
}

/// Why a supplied phase stopped before any call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SuppliedFailure {
    /// A limit, input, cancellation, storage or capacity stop.
    Stop(Box<SuppliedStop>),
    /// An unqualified helper family.
    Unsupported(Box<UnsupportedHelperStop>),
    /// A broken kernel contract: an environment ceiling or declaration
    /// refusal answering a membership query.
    Fault(InternalFault),
}

impl From<SuppliedStop> for SuppliedFailure {
    fn from(stop: SuppliedStop) -> Self {
        Self::Stop(Box::new(stop))
    }
}

/// FR-277: the published default of each supplied helper ceiling.
pub const DEFAULT_SUPPLIED_WORK_UNITS: u64 = 16_777_216;

/// FR-277: the published default of B, the numeric magnitude bound in bits.
pub const DEFAULT_NUMERIC_MAGNITUDE_BITS: u64 = 4096;

/// The typed supplied-value limits (FR-277, QSpec FR-323 `limits.supplied`):
/// two independent caller work ceilings, each defaulting to
/// [`DEFAULT_SUPPLIED_WORK_UNITS`], and the numeric magnitude bound B,
/// defaulting to [`DEFAULT_NUMERIC_MAGNITUDE_BITS`]. They are not
/// setting-table rows and never travel in a replay request's `stage_limits`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SuppliedLimits {
    admission_work_units: u64,
    conversion_work_units: u64,
    numeric_magnitude_bits: u64,
}

impl Default for SuppliedLimits {
    fn default() -> Self {
        Self {
            admission_work_units: DEFAULT_SUPPLIED_WORK_UNITS,
            conversion_work_units: DEFAULT_SUPPLIED_WORK_UNITS,
            numeric_magnitude_bits: DEFAULT_NUMERIC_MAGNITUDE_BITS,
        }
    }
}

impl SuppliedLimits {
    /// These limits with A set to `units`; H is unchanged.
    #[must_use]
    pub const fn with_admission_work_units(mut self, units: u64) -> Self {
        self.admission_work_units = units;
        self
    }

    /// These limits with H set to `units`; A is unchanged.
    #[must_use]
    pub const fn with_conversion_work_units(mut self, units: u64) -> Self {
        self.conversion_work_units = units;
        self
    }

    /// These limits with B set to `bits`; A and H are unchanged.
    #[must_use]
    pub const fn with_numeric_magnitude_bits(mut self, bits: u64) -> Self {
        self.numeric_magnitude_bits = bits;
        self
    }

    /// B: `supplied.numeric_magnitude_bits`.
    #[must_use]
    pub const fn numeric_magnitude_bits(&self) -> u64 {
        self.numeric_magnitude_bits
    }

    /// A: `supplied.admission_work_units`.
    #[must_use]
    pub const fn admission_work_units(&self) -> u64 {
        self.admission_work_units
    }

    /// H: `supplied.conversion_work_units`.
    #[must_use]
    pub const fn conversion_work_units(&self) -> u64 {
        self.conversion_work_units
    }

    /// The ceiling of `phase`'s helper budget.
    #[must_use]
    pub const fn of(&self, phase: SuppliedPhase) -> u64 {
        match phase {
            SuppliedPhase::Admission => self.admission_work_units,
            SuppliedPhase::Conversion => self.conversion_work_units,
        }
    }
}

/// The event a membership event is charged as.
const fn event_of_membership(event: MembershipEvent) -> SuppliedEvent {
    match event {
        MembershipEvent::ValueVisit => SuppliedEvent::ValueVisit,
        MembershipEvent::TypeLinkComparison => SuppliedEvent::TypeComparison,
        MembershipEvent::ChildScheduling => SuppliedEvent::ChildScheduling,
        MembershipEvent::DescriptorQuery => SuppliedEvent::DescriptorQuery,
    }
}

/// The event a membership locus part is charged as.
const fn event_of_part(part: MembershipPart) -> SuppliedEvent {
    match part {
        MembershipPart::Value => SuppliedEvent::ValueVisit,
        MembershipPart::TypeLink(_) => SuppliedEvent::TypeComparison,
        MembershipPart::Child(_) => SuppliedEvent::ChildScheduling,
        MembershipPart::Descriptor(_) => SuppliedEvent::DescriptorQuery,
    }
}

/// A kernel stop as the supplied-phase cause that names it: cancellation
/// keeps its cause, an allocator denial or a live-byte bound is `Storage`
/// with the size in bytes, and an unrepresentable size is `Capacity`. A
/// kernel value limit keeps the limit the kernel named and its needed size.
fn cause_of_stop(stop: Stop, parameter: usize) -> SuppliedCause {
    let amount = |needed: Needed| match needed {
        Needed::Exact(amount) | Needed::AtLeast(amount) => amount,
        Needed::Unrepresentable => u64::MAX,
    };
    let storage = |requested| SuppliedStorage {
        requested,
        unit: SuppliedStorageUnit::Bytes,
    };
    match stop {
        Stop::Cancelled { cause } => SuppliedCause::Cancelled(cause),
        Stop::Physical(PhysicalStop::Allocation { requested_bytes }) => {
            SuppliedCause::Storage(storage(u64::try_from(requested_bytes).unwrap_or(u64::MAX)))
        }
        Stop::Physical(PhysicalStop::WorkspaceLimit { requested, .. }) => {
            SuppliedCause::Storage(storage(amount(requested)))
        }
        Stop::Physical(PhysicalStop::Capacity { requested }) => {
            SuppliedCause::Capacity(storage(amount(requested)))
        }
        Stop::ValueLimit {
            limit,
            bound,
            needed,
        } => SuppliedCause::Limit(SuppliedLimit {
            limit_kind: match limit {
                LimitKind::ValueOccurrences => SuppliedLimitKind::ValueOccurrences,
                LimitKind::ScaleExpansion => SuppliedLimitKind::ScaleExpansion,
                kind => SuppliedLimitKind::Value(kind),
            },
            limit: bound,
            next_charge: amount(needed),
            counter: match needed {
                Needed::Exact(amount) | Needed::AtLeast(amount) => AttemptedCount::Count(amount),
                Needed::Unrepresentable => AttemptedCount::Overflow,
            },
            operand: None,
        }),
        Stop::Semantic(_) => SuppliedCause::Input {
            refusal: InputRefusal::WrongValueKind { parameter },
            membership: None,
        },
    }
}

/// The measured arena-identifier request of an unrepresentable path arena.
fn storage_of_arena(capacity: PathArenaCapacity) -> SuppliedStorage {
    let PathArenaCapacityUnit::ArenaIdentifiers = capacity.unit;
    SuppliedStorage {
        requested: u64::try_from(capacity.requested).unwrap_or(u64::MAX),
        unit: SuppliedStorageUnit::ArenaIdentifiers,
    }
}

/// Both phase budgets, the rooted-path arena and the caller's bounds and
/// storage budget of one supplied invocation (FR-277). One run covers every supplied argument
/// and nested helper: nothing resets between arguments, and the handle is
/// never replaced.
#[derive(Debug)]
pub struct SuppliedRun {
    numeric_magnitude_bits: u64,
    admission: SuppliedMembershipBudget,
    conversion: SuppliedMembershipBudget,
    arena: MembershipPathArena,
    bounds: Bounds,
    storage: StorageBudget,
    stopped: Option<SuppliedFailure>,
}

impl SuppliedRun {
    /// A run at `limits` over the caller's `bounds` and `storage` budget.
    ///
    /// # Errors
    ///
    /// A capacity stop when the process has no path-arena identifier left.
    pub fn new(
        limits: SuppliedLimits,
        bounds: Bounds,
        storage: StorageBudget,
    ) -> Result<Self, Box<SuppliedStop>> {
        Self::with_arena(limits, bounds, storage, MembershipPathArena::new())
    }

    fn with_arena(
        limits: SuppliedLimits,
        bounds: Bounds,
        storage: StorageBudget,
        arena: Result<MembershipPathArena, PathArenaCapacity>,
    ) -> Result<Self, Box<SuppliedStop>> {
        let arena = arena.map_err(|capacity| {
            Box::new(SuppliedStop {
                context: SuppliedContext {
                    phase: SuppliedPhase::Admission,
                    parameter: None,
                    event: None,
                    locus: None,
                    consumed: 0,
                },
                cause: SuppliedCause::Capacity(storage_of_arena(capacity)),
            })
        })?;
        Ok(Self {
            numeric_magnitude_bits: limits.numeric_magnitude_bits,
            admission: SuppliedMembershipBudget::new(limits.admission_work_units),
            conversion: SuppliedMembershipBudget::new(limits.conversion_work_units),
            arena,
            bounds,
            storage,
            stopped: None,
        })
    }

    /// B: the numeric magnitude bound every Integer and Rational operand of
    /// this run is checked against.
    #[must_use]
    pub const fn numeric_magnitude_bits(&self) -> u64 {
        self.numeric_magnitude_bits
    }

    /// The `limit` stop of a numeric operand over B found by a conversion
    /// domain comparison at the witness node `locus`, charged to the
    /// conversion event `event` (FR-277: the stop is on the charged event).
    pub fn conversion_magnitude_stop(
        &mut self,
        parameter: usize,
        event: SuppliedEvent,
        locus: SuppliedLocus,
        operand: NumericMembershipOperand,
        measured_bits: u64,
    ) -> SuppliedFailure {
        let failure = SuppliedStop {
            context: SuppliedContext {
                phase: SuppliedPhase::Conversion,
                parameter: Some(parameter),
                event: Some(event),
                locus: Some(locus),
                consumed: 0,
            },
            cause: SuppliedCause::Limit(SuppliedLimit {
                limit_kind: SuppliedLimitKind::NumericMagnitudeBits,
                limit: self.numeric_magnitude_bits,
                next_charge: measured_bits,
                counter: AttemptedCount::Count(measured_bits),
                operand: Some(SuppliedNumericOperand::Value(operand)),
            }),
        }
        .into();
        self.remember(failure)
    }

    /// The first stop of this run with its full phase context, whichever
    /// cause: the diagnostic context that accompanies the existing
    /// invalid-input and cancellation failures of the checked call, which
    /// keep their own arms (FR-277 "Projection into existing FSL carriers").
    #[must_use]
    pub const fn failure(&self) -> Option<&SuppliedFailure> {
        self.stopped.as_ref()
    }

    fn remember(&mut self, failure: SuppliedFailure) -> SuppliedFailure {
        if self.stopped.is_none() {
            self.stopped = Some(failure.clone());
        }
        failure
    }

    /// The caller's bounds, which carry the original cancellation handle.
    #[must_use]
    pub const fn bounds(&self) -> &Bounds {
        &self.bounds
    }

    /// The caller's storage budget.
    #[must_use]
    pub const fn storage(&self) -> &StorageBudget {
        &self.storage
    }

    /// A's successful cumulative spend.
    #[must_use]
    pub const fn admission_spent(&self) -> u64 {
        self.admission.spent()
    }

    /// H's successful cumulative spend.
    #[must_use]
    pub const fn conversion_spent(&self) -> u64 {
        self.conversion.spent()
    }

    /// The successful cumulative spend of `phase`'s budget.
    #[must_use]
    pub const fn spent(&self, phase: SuppliedPhase) -> u64 {
        match phase {
            SuppliedPhase::Admission => self.admission.spent(),
            SuppliedPhase::Conversion => self.conversion.spent(),
        }
    }

    /// Admit `value` against `expected` for parameter `parameter` under the
    /// initiating `phase`'s cumulative budget, one FSV supplied-membership
    /// event at a time.
    ///
    /// # Errors
    ///
    /// The typed stop of the first denied, cancelled, invalid, unreservable
    /// or unqualified event.
    pub fn admit(
        &mut self,
        phase: SuppliedPhase,
        parameter: usize,
        types: &TypeEnvironment,
        expected: &ValueType,
        value: &Value,
    ) -> Result<(), SuppliedFailure> {
        let at = MembershipLocus {
            path: self.arena.root(parameter),
            part: MembershipPart::Value,
        };
        let result = {
            let Self {
                admission,
                conversion,
                arena,
                numeric_magnitude_bits,
                bounds,
                storage,
                ..
            } = self;
            let numeric_magnitude_bits = *numeric_magnitude_bits;
            let budget = match phase {
                SuppliedPhase::Admission => admission,
                SuppliedPhase::Conversion => conversion,
            };
            types.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
                expected,
                value,
                arena,
                at,
                budget,
                bounds,
                storage,
                numeric_magnitude_bits,
            )
        };
        let outcome = match result {
            Ok(()) => return Ok(()),
            Err(error) => self.bounded_failure_of(phase, parameter, error),
        };
        Err(self.remember(outcome))
    }

    /// The typed stop of one bounded-admission error, every arm named.
    fn bounded_failure_of(
        &self,
        phase: SuppliedPhase,
        parameter: usize,
        error: BoundedSuppliedAdmissionError<InvalidMembershipCause>,
    ) -> SuppliedFailure {
        match error {
            BoundedSuppliedAdmissionError::Admission(error) => {
                self.failure_of(phase, parameter, error)
            }
            BoundedSuppliedAdmissionError::NumericSize {
                operand,
                measured_bits,
                locus,
                ..
            } => self.magnitude_stop(
                phase,
                parameter,
                SuppliedEvent::ValueVisit,
                SuppliedNumericOperand::Value(operand),
                measured_bits,
                locus,
            ),
            BoundedSuppliedAdmissionError::DecimalSize {
                operand,
                measured_bits,
                locus,
                ..
            } => self.magnitude_stop(
                phase,
                parameter,
                SuppliedEvent::ValueVisit,
                SuppliedNumericOperand::Decimal(operand),
                measured_bits,
                locus,
            ),
            BoundedSuppliedAdmissionError::QuantityBoundSize {
                endpoint,
                measured_bits,
                locus,
                ..
            } => self.magnitude_stop(
                phase,
                parameter,
                SuppliedEvent::TypeComparison,
                SuppliedNumericOperand::QuantityBound(endpoint),
                measured_bits,
                locus,
            ),
        }
    }

    /// Charge one FSL-owned conversion event to the conversion budget before
    /// its work, polling the original [`filament_exact::Cancel`].
    ///
    /// # Errors
    ///
    /// The limit or cancellation stop of the event, with `event` and `locus`
    /// as its context.
    pub fn charge_conversion(
        &mut self,
        parameter: usize,
        event: SuppliedEvent,
        locus: SuppliedLocus,
    ) -> Result<(), Box<SuppliedStop>> {
        // FSV's budget is the one counter for conversion work. Its event
        // enum names only FSV's own four events, so a FSL-owned event is
        // charged as a value-visit-shaped unit and named back here: the
        // label is never read from the budget's reply.
        let at = MembershipLocus {
            path: self.arena.root(parameter),
            part: MembershipPart::Value,
        };
        let spent = self.conversion.spent();
        let ceiling = self.conversion.ceiling();
        let context = |consumed| SuppliedContext {
            phase: SuppliedPhase::Conversion,
            parameter: Some(parameter),
            event: Some(event),
            locus: Some(locus.clone()),
            consumed,
        };
        let charged = self
            .conversion
            .charge::<InvalidMembershipCause>(MembershipEvent::ValueVisit, at, &self.bounds)
            .map_err(|error| {
                Box::new(match error {
                    SuppliedAdmissionError::Stopped { stop, .. } => SuppliedStop {
                        context: context(spent),
                        cause: cause_of_stop(stop, parameter),
                    },
                    // `charge` produces only a limit or a cancellation; any
                    // other reply is read as the limit it can only mean.
                    SuppliedAdmissionError::Limit { .. }
                    | SuppliedAdmissionError::Invalid { .. }
                    | SuppliedAdmissionError::UnsupportedHelper { .. } => SuppliedStop {
                        context: context(spent),
                        cause: SuppliedCause::Limit(SuppliedLimit {
                            limit_kind: SuppliedLimitKind::ConversionWorkUnits,
                            limit: ceiling,
                            next_charge: 1,
                            counter: spent
                                .checked_add(1)
                                .map_or(AttemptedCount::Overflow, AttemptedCount::Count),
                            operand: None,
                        }),
                    },
                })
            });
        charged.inspect_err(|stop| {
            self.remember(SuppliedFailure::Stop(stop.clone()));
        })
    }

    /// Stop with the original cancellation cause if the caller cancelled,
    /// outside any scheduled event (so with no event named).
    ///
    /// # Errors
    ///
    /// The cancellation stop of `phase`'s parameter.
    pub fn check_cancelled(
        &mut self,
        phase: SuppliedPhase,
        parameter: usize,
    ) -> Result<(), SuppliedFailure> {
        let Err(stop) = self.bounds.poll() else {
            return Ok(());
        };
        let stop = SuppliedStop {
            context: SuppliedContext {
                phase,
                parameter: Some(parameter),
                event: None,
                locus: None,
                consumed: self.spent(phase),
            },
            cause: cause_of_stop(stop, parameter),
        };
        Err(self.remember(SuppliedFailure::from(stop)))
    }

    /// The owned locus of a membership-event locus.
    fn locus_of(&self, locus: MembershipLocus) -> Option<SuppliedLocus> {
        let resolved = self.arena.resolve(locus)?;
        Some(SuppliedLocus::Membership {
            argument: resolved.argument(),
            steps_from_leaf: resolved.steps_from_leaf().collect(),
            part: resolved.part(),
        })
    }

    /// The `limit` stop of one numeric operand over B: B is a per-operand
    /// bound with no cumulative counter, so the owning counter's successful
    /// prefix is zero and the denied amount is the operand's bit length.
    fn magnitude_stop(
        &self,
        phase: SuppliedPhase,
        parameter: usize,
        event: SuppliedEvent,
        operand: SuppliedNumericOperand,
        measured_bits: u64,
        locus: MembershipLocus,
    ) -> SuppliedFailure {
        SuppliedStop {
            context: SuppliedContext {
                phase,
                parameter: Some(parameter),
                event: Some(event),
                locus: self.locus_of(locus),
                consumed: 0,
            },
            cause: SuppliedCause::Limit(SuppliedLimit {
                limit_kind: SuppliedLimitKind::NumericMagnitudeBits,
                limit: self.numeric_magnitude_bits,
                next_charge: measured_bits,
                counter: AttemptedCount::Count(measured_bits),
                operand: Some(operand),
            }),
        }
        .into()
    }

    fn failure_of(
        &self,
        phase: SuppliedPhase,
        parameter: usize,
        error: SuppliedAdmissionError<InvalidMembershipCause>,
    ) -> SuppliedFailure {
        let spent = self.spent(phase);
        let context =
            |event: Option<SuppliedEvent>, locus: MembershipLocus, consumed: u64| SuppliedContext {
                phase,
                parameter: Some(parameter),
                event,
                locus: self.locus_of(locus),
                consumed,
            };
        match error {
            SuppliedAdmissionError::Invalid { cause, locus } => SuppliedStop {
                context: context(Some(event_of_part(locus.part)), locus, spent),
                cause: SuppliedCause::Input {
                    refusal: InputRefusal::WrongValueKind { parameter },
                    membership: Some(cause),
                },
            }
            .into(),
            SuppliedAdmissionError::UnsupportedHelper { family, locus } => {
                SuppliedFailure::Unsupported(Box::new(UnsupportedHelperStop {
                    context: context(Some(event_of_part(locus.part)), locus, spent),
                    family,
                }))
            }
            SuppliedAdmissionError::Limit {
                ceiling,
                spent,
                requested,
                event,
                locus,
            } => SuppliedStop {
                context: context(Some(event_of_membership(event)), locus, spent),
                cause: SuppliedCause::Limit(SuppliedLimit {
                    limit_kind: match phase {
                        SuppliedPhase::Admission => SuppliedLimitKind::AdmissionWorkUnits,
                        SuppliedPhase::Conversion => SuppliedLimitKind::ConversionWorkUnits,
                    },
                    limit: ceiling,
                    next_charge: requested,
                    counter: spent
                        .checked_add(requested)
                        .map_or(AttemptedCount::Overflow, AttemptedCount::Count),
                    operand: None,
                }),
            }
            .into(),
            SuppliedAdmissionError::Stopped { stop, locus } => SuppliedStop {
                context: context(Some(event_of_part(locus.part)), locus, spent),
                cause: cause_of_stop(stop, parameter),
            }
            .into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use ix_trace_rs::trace;

    fn test_limits() -> filament_exact::ValueLimits {
        filament_exact::ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        }
    }

    fn run() -> SuppliedRun {
        SuppliedRun::new(
            SuppliedLimits::default(),
            Bounds::new(test_limits(), filament_exact::Cancel::new()),
            StorageBudget::new(filament_exact::StorageClass::Workspace, u64::MAX),
        )
        .expect("the run")
    }

    fn locus(run: &SuppliedRun) -> MembershipLocus {
        MembershipLocus {
            path: run.arena.root(0),
            part: MembershipPart::Value,
        }
    }

    fn stop(failure: SuppliedFailure) -> SuppliedStop {
        match failure {
            SuppliedFailure::Stop(stop) => *stop,
            other => panic!("a supplied-phase stop, got {other:?}"),
        }
    }

    /// Trace: FR-109-AC-9
    #[trace("TC-908", "FR-109-AC-9")]
    #[test]
    fn exhausted_path_arena_stops_before_a_supplied_run_or_locus_exists() {
        let counter = AtomicUsize::new(usize::MAX);
        let failure = SuppliedRun::with_arena(
            SuppliedLimits::default(),
            Bounds::new(test_limits(), filament_exact::Cancel::new()),
            StorageBudget::new(filament_exact::StorageClass::Workspace, u64::MAX),
            MembershipPathArena::new_with_test_counter(&counter),
        )
        .expect_err("no supplied run can exist without a path arena");
        assert_eq!(counter.load(Ordering::Relaxed), usize::MAX);
        assert_eq!(
            *failure,
            SuppliedStop {
                context: SuppliedContext {
                    phase: SuppliedPhase::Admission,
                    parameter: None,
                    event: None,
                    locus: None,
                    consumed: 0,
                },
                cause: SuppliedCause::Capacity(SuppliedStorage {
                    requested: 1,
                    unit: SuppliedStorageUnit::ArenaIdentifiers,
                }),
            }
        );
    }

    /// FR-126-AC-9: every storage-bearing kernel stop maps to its own typed
    /// cause in bytes: an allocator denial or a live-byte bound is `Storage`,
    /// a size that cannot be represented is `Capacity`, cancellation keeps
    /// its cause, and none is a type refusal or a limit.
    #[trace("TC-925", "FR-126-AC-9", "FR-109-AC-8")]
    #[test]
    fn storage_and_capacity_stops_map_to_their_own_typed_causes() {
        let run = run();
        let at = locus(&run);
        let bytes = SuppliedStorage {
            requested: 64,
            unit: SuppliedStorageUnit::Bytes,
        };
        let cases = [
            (
                Stop::Physical(PhysicalStop::Allocation {
                    requested_bytes: 64,
                }),
                SuppliedCause::Storage(bytes),
            ),
            (
                Stop::Physical(PhysicalStop::WorkspaceLimit {
                    class: filament_exact::StorageClass::Workspace,
                    bound: 8,
                    requested: Needed::Exact(64),
                }),
                SuppliedCause::Storage(bytes),
            ),
            (
                Stop::Physical(PhysicalStop::Capacity {
                    requested: Needed::Exact(64),
                }),
                SuppliedCause::Capacity(bytes),
            ),
            (
                Stop::Cancelled {
                    cause: CancelCause::Deadline,
                },
                SuppliedCause::Cancelled(CancelCause::Deadline),
            ),
        ];
        for (kernel, expected) in cases {
            let error = BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
                stop: kernel,
                locus: at,
            });
            let stop = stop(run.bounded_failure_of(SuppliedPhase::Admission, 0, error));
            assert_eq!(stop.cause, expected);
            assert!(stop.limit().is_none());
            assert_eq!(stop.context.consumed, 0);
            assert!(
                stop.context.locus.is_some(),
                "the stop keeps the rooted locus of the failed event"
            );
        }
    }

    /// FR-126-AC-10: a kernel value-limit stop keeps the limit the kernel
    /// named, its bound and its needed size; none is reported as B.
    #[trace("TC-925", "FR-126-AC-10")]
    #[test]
    fn kernel_value_limit_stops_name_their_own_limit() {
        let run = run();
        let at = locus(&run);
        let kinds = LimitKind::ALL
            .into_iter()
            .chain([LimitKind::LiveOccurrences]);
        for (index, kind) in kinds.enumerate() {
            let bound = u64::try_from(index).expect("small index");
            for (needed, counter) in [
                (Needed::Exact(bound + 1), AttemptedCount::Count(bound + 1)),
                (Needed::AtLeast(bound + 2), AttemptedCount::Count(bound + 2)),
                (Needed::Unrepresentable, AttemptedCount::Overflow),
            ] {
                let error =
                    BoundedSuppliedAdmissionError::Admission(SuppliedAdmissionError::Stopped {
                        stop: Stop::ValueLimit {
                            limit: kind,
                            bound,
                            needed,
                        },
                        locus: at,
                    });
                let stop = stop(run.bounded_failure_of(SuppliedPhase::Admission, 0, error));
                let limit = stop.limit().expect("a value limit is a limit cause");
                let expected_kind = match kind {
                    LimitKind::ValueOccurrences => SuppliedLimitKind::ValueOccurrences,
                    LimitKind::ScaleExpansion => SuppliedLimitKind::ScaleExpansion,
                    other => SuppliedLimitKind::Value(other),
                };
                assert_eq!(limit.limit_kind, expected_kind, "{kind:?}");
                assert_ne!(limit.limit_kind, SuppliedLimitKind::NumericMagnitudeBits);
                assert_eq!(limit.field(), kind.as_str());
                assert_eq!(limit.limit, bound);
                assert_eq!(limit.counter, counter);
                if let AttemptedCount::Count(amount) = counter {
                    assert_eq!(limit.next_charge, amount);
                }
                assert_eq!(limit.operand, None);
            }
        }
    }

    /// The conversion charge reports a tripped handle as its cancellation
    /// cause, not as the conversion limit.
    #[trace("TC-925", "FR-126-AC-9")]
    #[test]
    fn conversion_charge_reports_cancellation_not_a_limit() {
        let cancel = filament_exact::Cancel::new();
        let mut run = SuppliedRun::new(
            SuppliedLimits::default(),
            Bounds::new(test_limits(), cancel.clone()),
            StorageBudget::new(filament_exact::StorageClass::Workspace, u64::MAX),
        )
        .expect("the run");
        cancel.cancel(CancelCause::Requested);
        let failure = run
            .charge_conversion(
                0,
                SuppliedEvent::ValueVisit,
                SuppliedLocus::Membership {
                    argument: 0,
                    steps_from_leaf: Vec::new(),
                    part: MembershipPart::Value,
                },
            )
            .unwrap_err();
        assert_eq!(
            failure.cause,
            SuppliedCause::Cancelled(CancelCause::Requested)
        );
    }

    /// FR-126-AC-8: the defaults are A = H = 16777216 and B = 4096, and each
    /// builder changes only its own field.
    #[trace("TC-925", "FR-126-AC-8")]
    #[test]
    fn limits_default_and_builders_set_only_their_own_field() {
        let base = SuppliedLimits::default();
        let triple = |l: SuppliedLimits| {
            (
                l.admission_work_units(),
                l.conversion_work_units(),
                l.numeric_magnitude_bits(),
            )
        };
        assert_eq!(triple(base), (16_777_216, 16_777_216, 4096));
        assert_eq!(DEFAULT_SUPPLIED_WORK_UNITS, 16_777_216);
        assert_eq!(DEFAULT_NUMERIC_MAGNITUDE_BITS, 4096);
        assert_eq!(
            triple(base.with_admission_work_units(1)),
            (1, 16_777_216, 4096)
        );
        assert_eq!(
            triple(base.with_conversion_work_units(2)),
            (16_777_216, 2, 4096)
        );
        assert_eq!(
            triple(base.with_numeric_magnitude_bits(3)),
            (16_777_216, 16_777_216, 3)
        );
    }
}
