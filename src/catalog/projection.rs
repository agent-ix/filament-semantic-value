// SPDX-License-Identifier: AGPL-3.0-or-later
//! Object-safe native family projection through the original caller's policy.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt::{self, Write};
use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind, GrantRequest};
use filament_exact::{
    Integer, IntegerDecimalError, ReservationDenied, ValueFundingError, ValueFundingRequest,
};
use ix_trace_rs::implements;

use super::{CatalogCoded, UndefinedCoded, UndefinedReason};
use crate::accounting::{self, GrantStop};
use crate::declaration::{OrderedIndex, StorageFailure, StorageRequest, StorageUnit};
use crate::incomplete::IncompleteCoded;
use crate::native_funding::{FundingFailure, NativeFunding};

/// The family has not supplied a native controlled projection implementation.
/// Its legacy allocating method has not been invoked.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("native family projection capability unavailable")]
pub struct ProjectionUnavailable;

/// The object-safe family hook's native first stop. Generic public entries
/// restore the original caller error from the erased reservation token.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProjectionFailure {
    /// The original family has no controlled projection implementation.
    #[error(transparent)]
    Unavailable(#[from] ProjectionUnavailable),
    /// The caller or native storage owner stopped materialization.
    #[error("native family projection stopped: {0:?}")]
    Funding(ValueFundingError<ReservationDenied>),
}
impl From<FundingFailure<ReservationDenied>> for ProjectionFailure {
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn from(failure: FundingFailure<ReservationDenied>) -> Self {
        Self::Funding(failure.into_value())
    }
}

/// The actual controlled field storage, in the native lexical field order.
/// Separately owned strings and newly occupied slots have their own admission.
#[derive(Clone, Eq, PartialEq, Default)]
pub struct ProjectedFields {
    entries: OrderedIndex<&'static str, String>,
}
impl fmt::Debug for ProjectedFields {
    #[implements("FR-138-AC-3")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.entries.debug_as_map().fmt(formatter)
    }
}
impl ProjectedFields {
    /// Borrow all materialized fields without allocating or copying payloads.
    #[implements("FR-138-AC-3")]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&'static str, &str)> + '_ {
        self.entries
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
    }
    /// Borrow one materialized value. Later reads have their own caller policy.
    #[implements("FR-138-AC-3")]
    pub fn get(&self, name: &'static str) -> Option<&str> {
        self.entries.get(&name).map(String::as_str)
    }
    /// Number of actual materialized fields.
    #[implements("FR-138-AC-3")]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether no field was materialized.
    #[implements("FR-138-AC-3")]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The native controlled counterpart of the family's undefined record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectedUndefinedRecord {
    /// The original closed undefined reason.
    pub reason: UndefinedReason,
    /// The actual materialized native fields.
    pub fields: ProjectedFields,
}

/// The logical copy owned by the runtime projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionReservation {
    /// The complete canonical UTF-8 bytes of a named projected field's value.
    FieldString(&'static str),
}

/// A reached projection reservation or the fixed continuation it establishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionCheckpoint {
    /// The next logical field retention, before copying its staged value.
    Reserve {
        /// Zero-based ordinal of the reached logical copy.
        index: u64,
        /// The field owning this request.
        reservation: ProjectionReservation,
        /// Exact UTF-8 bytes requested by the logical copy.
        bytes: usize,
    },
    /// Static continuation after the preceding grant.
    Resume {
        /// Zero-based ordinal of that retained storage request.
        after: u64,
        /// Its owning field.
        reservation: ProjectionReservation,
    },
}

/// The runtime cursor and the original native admission hooks retain their
/// own failure types in a projection stop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectionAdmission<E> {
    /// The original Exact logical stop.
    Accounting(GrantStop),
    /// The original native or output-stage caller refusal.
    Native(E),
}

type RetainedReserve<'a> =
    dyn FnMut(ProjectionReservation, usize) -> Result<(), ReservationDenied> + 'a;

/// The original family writes its fields through this one controlled owner.
/// A failed child never publishes its parent field; the first failure latches.
pub struct FieldFormatter<'a> {
    before: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), ReservationDenied>,
    retained: &'a mut RetainedReserve<'a>,
    poll: &'a mut dyn FnMut() -> Result<(), ReservationDenied>,
    field_retention: filament_exact::ValueRetention,
    fields: ProjectedFields,
    stop: Option<ProjectionFailure>,
}
impl FieldFormatter<'_> {
    /// Materialize one original family field. A repeated name keeps the last
    /// value, as the ordinary map does, without rebilling an initialized slot.
    /// # Errors
    /// The first native/caller failure, before any later write or allocation.
    #[implements("FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
    pub fn field(
        &mut self,
        name: &'static str,
        write: &mut dyn FnMut(&mut NativeFormatter<'_>) -> Result<(), ProjectionFailure>,
    ) -> Result<(), ProjectionFailure> {
        if let Some(stop) = &self.stop {
            return Err(stop.clone());
        }
        let mut output = NativeFormatter {
            funding: NativeFunding::new(&mut *self.before),
            poll: &mut *self.poll,
            retention: self.field_retention,
            text: String::new(),
            stop: &mut self.stop,
        };
        let written = write(&mut output);
        if let Err(stop) = written {
            output.stop.get_or_insert(stop.clone());
            return Err(stop);
        }
        if let Some(stop) = output.stop.as_ref() {
            return Err(stop.clone());
        }
        let NativeFormatter {
            funding,
            poll,
            retention,
            text,
            stop,
        } = output;
        // Runtime projection formats once into temporary workspace. Admit
        // the complete logical field before making its retained copy. Native
        // temporary and retained allocations keep their original admission
        // requests, independently of P and the formatter's fragments.
        let (funding, text, stop) =
            if retention == filament_exact::ValueRetention::Temporary && !text.is_empty() {
                if let Err(error) =
                    (self.retained)(ProjectionReservation::FieldString(name), text.len())
                {
                    let failure = ProjectionFailure::from(FundingFailure::Caller(error));
                    stop.get_or_insert(failure.clone());
                    return Err(failure);
                }
                let mut kept = NativeFormatter {
                    funding,
                    poll,
                    retention: filament_exact::ValueRetention::Kept,
                    text: String::new(),
                    stop,
                };
                kept.text(&text)?;
                let NativeFormatter {
                    funding,
                    text,
                    stop,
                    ..
                } = kept;
                (funding, text, stop)
            } else {
                (funding, text, stop)
            };
        if let Err(failure) = funding.insert(&mut self.fields.entries, name, text) {
            let failure = ProjectionFailure::from(failure);
            stop.get_or_insert(failure.clone());
            return Err(failure);
        }
        Ok(())
    }

    /// Admit `units` of the family's own traversal work, such as acquiring an
    /// iterator or advancing it, through the original caller before the step.
    /// # Errors
    /// The first original native/caller stop; later calls perform no action.
    #[implements("FR-139-AC-1", "FR-139-AC-2", "FR-139-AC-3", "FR-139-AC-4")]
    pub fn work(&mut self, units: usize) -> Result<(), ProjectionFailure> {
        if let Some(stop) = &self.stop {
            return Err(stop.clone());
        }
        let admitted = NativeFunding::new(&mut *self.before).work(units);
        admitted.map_err(|failure| {
            let failure = ProjectionFailure::from(failure);
            self.stop.get_or_insert(failure.clone());
            failure
        })
    }

    /// Materialize one borrowed text field through the native formatter.
    /// # Errors
    /// The first original native/caller stop.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn text(&mut self, name: &'static str, value: &str) -> Result<(), ProjectionFailure> {
        self.field(name, &mut |out| out.text(value))
    }
}

/// The one native text/scalar output buffer used by family projection.
/// It accepts actual borrowed text or bounded native primitives; it does not
/// treat an arbitrary opaque Display implementation as funded scalar work.
pub struct NativeFormatter<'a> {
    funding: NativeFunding<'a, ReservationDenied>,
    poll: &'a mut dyn FnMut() -> Result<(), ReservationDenied>,
    retention: filament_exact::ValueRetention,
    text: String,
    stop: &'a mut Option<ProjectionFailure>,
}
impl NativeFormatter<'_> {
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn admitted<T>(
        &mut self,
        result: Result<T, FundingFailure<ReservationDenied>>,
    ) -> Result<T, ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        result.map_err(|failure| {
            let failure = ProjectionFailure::from(failure);
            self.stop.get_or_insert(failure.clone());
            failure
        })
    }
    #[implements("FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
    fn append(&mut self, text: &str) -> Result<(), FundingFailure<ReservationDenied>> {
        let needed = self
            .text
            .len()
            .checked_add(text.len())
            .ok_or(StorageFailure::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::Bytes,
            )))?;
        let growth = crate::declaration::native_growth::<u8>(
            self.text.len(),
            self.text.capacity(),
            text.len(),
            StorageRequest::new(usize::MAX, StorageUnit::Bytes),
        )?;
        self.funding.work(text.len())?;
        self.funding.initialize(self.retention, text.len())?;
        if let Some((additional, bytes)) = growth {
            self.funding.work(self.text.len())?;
            self.funding.allocation(bytes)?;
            self.text.try_reserve_exact(additional).map_err(|_| {
                StorageFailure::Allocation(StorageRequest::new(bytes, StorageUnit::Bytes))
            })?;
        }
        debug_assert!(needed <= self.text.capacity());
        // Physical cancellation observations do not add any P or W grants.
        // Split only at valid UTF-8 boundaries so each staging copy is bounded.
        let mut remaining = text;
        while !remaining.is_empty() {
            (self.poll)().map_err(FundingFailure::Caller)?;
            let mut end = remaining.len().min(256);
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (chunk, rest) = remaining.split_at(end);
            self.text.push_str(chunk);
            remaining = rest;
        }
        Ok(())
    }

    /// Admit `units` of the family's own traversal work, such as one path step,
    /// through the original caller before the step.
    /// # Errors
    /// Original first stop; an already failed formatter performs no action.
    #[implements("FR-139-AC-1", "FR-139-AC-2", "FR-139-AC-3", "FR-139-AC-4")]
    pub fn work(&mut self, units: usize) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let result = self.funding.work(units);
        self.admitted(result)
    }

    /// Append the exact borrowed UTF-8 text after its original native grants.
    /// # Errors
    /// Original first stop; an already failed formatter performs no action.
    #[implements("FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
    pub fn text(&mut self, text: &str) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let result = self.append(text);
        self.admitted(result)
    }
    /// Render an arbitrary Integer through Exact's actual decimal owner.
    /// No semantic accounting or replacement integer evaluator is introduced.
    /// # Errors
    /// Original caller or native decimal allocation/capacity failure.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn integer(&mut self, value: &Integer) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let rendered = self.funding.decimal_text(value, usize::MAX);
        let rendered = self.admitted(rendered)?;
        let text = match rendered {
            Ok(text) => text,
            Err(IntegerDecimalError::Allocation { requested }) => {
                return self.admitted(Err(FundingFailure::Storage(StorageFailure::Allocation(
                    StorageRequest::new(requested, StorageUnit::Bytes),
                ))))
            }
            Err(IntegerDecimalError::ByteLimit { required, .. }) => {
                return self.admitted(Err(FundingFailure::Storage(StorageFailure::Capacity(
                    StorageRequest::new(required, StorageUnit::Bytes),
                ))))
            }
            Err(IntegerDecimalError::OutputSizeOverflow) => {
                return self.admitted(Err(FundingFailure::Storage(StorageFailure::Capacity(
                    StorageRequest::new(usize::MAX, StorageUnit::Bytes),
                ))))
            }
        };
        self.text(&text)
    }
    /// Render a native unsigned count; primitive u128 decimal formatting has
    /// at most39 digits and no hidden scalar heap or unbounded native loop.
    /// # Errors
    /// Original first funding/storage stop.
    #[implements("FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
    pub fn unsigned(&mut self, value: u128) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let work = self.funding.work(1);
        self.admitted(work)?;
        let result = write!(self, "{value}");
        self.formatted(result)
    }
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn formatted(&self, result: fmt::Result) -> Result<(), ProjectionFailure> {
        match self.stop.as_ref() {
            Some(stop) => Err(stop.clone()),
            None => {
                result.expect("primitive formatting only fails through the native sink");
                Ok(())
            }
        }
    }
    /// Render the original identity bytes with the shared UTF-8/hex owner.
    /// Native UTF-8 validation is delegated only on at-most-four-byte slices;
    /// each input-byte visit has prior admission, including invalid prefixes.
    /// # Errors
    /// Original first native/caller stop.
    #[implements("FR-126-AC-6", "FR-138-AC-3", "FR-138-AC-4", "FR-138-AC-7")]
    pub fn identity(&mut self, identity: &[u8]) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        if self.valid_identity(identity)? {
            let mut at = 0;
            while at < identity.len() {
                let Some(width) = self.identity_scalar(identity, at)? else {
                    unreachable!("the same original bytes were validated")
                };
                // Validation remains a bounded core operation; no unchecked
                // conversion or repeated whole-input scan is used.
                let work = self.funding.work(1);
                self.admitted(work)?;
                let text =
                    core::str::from_utf8(&identity[at..at + width]).expect("validated scalar");
                self.text(text)?;
                at += width;
            }
        } else {
            self.text("identity bytes 0x")?;
            let mut bytes = identity.iter();
            loop {
                let work = self.funding.work(1);
                self.admitted(work)?;
                let Some(byte) = bytes.next() else { break };
                let result = write!(self, "{byte:02x}");
                self.formatted(result)?;
            }
            self.text(" (not UTF-8)")?;
        }
        Ok(())
    }
    #[implements("FR-126-AC-6", "FR-138-AC-3", "FR-138-AC-4")]
    fn identity_scalar(
        &mut self,
        bytes: &[u8],
        at: usize,
    ) -> Result<Option<usize>, ProjectionFailure> {
        let mut width = 0;
        while width < 4 {
            let work = self.funding.work(1);
            self.admitted(work)?;
            let Some(end) = at.checked_add(width + 1).filter(|end| *end <= bytes.len()) else {
                return Ok(None);
            };
            width += 1;
            match core::str::from_utf8(&bytes[at..end]) {
                Ok(_) => return Ok(Some(width)),
                Err(error) if error.error_len().is_none() => {}
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }
    #[implements("FR-126-AC-6", "FR-138-AC-3", "FR-138-AC-4")]
    fn valid_identity(&mut self, bytes: &[u8]) -> Result<bool, ProjectionFailure> {
        let mut at = 0;
        while at < bytes.len() {
            match self.identity_scalar(bytes, at)? {
                Some(width) => at += width,
                None => return Ok(false),
            }
        }
        Ok(true)
    }
}
impl Write for NativeFormatter<'_> {
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.text(text).map_err(|_| fmt::Error)
    }
}

#[implements("FR-138-AC-3", "FR-138-AC-4")]
fn run<E, T>(
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    operation: impl FnOnce(&mut FieldFormatter<'_>) -> Result<T, ProjectionFailure>,
) -> Result<Result<(T, ProjectedFields), ProjectionUnavailable>, ValueFundingError<E>> {
    run_with_retention(
        before,
        &mut |_, _| Ok(()),
        &mut || Ok(()),
        filament_exact::ValueRetention::Kept,
        operation,
    )
}

#[implements("FR-138-AC-7")]
fn run_with_retention<E, T>(
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    retained: &mut impl FnMut(ProjectionReservation, usize) -> Result<(), E>,
    poll: &mut impl FnMut() -> Result<(), E>,
    field_retention: filament_exact::ValueRetention,
    operation: impl FnOnce(&mut FieldFormatter<'_>) -> Result<T, ProjectionFailure>,
) -> Result<Result<(T, ProjectedFields), ProjectionUnavailable>, ValueFundingError<E>> {
    let original = RefCell::new(None);
    let (result, fields, stop) = {
        let mut erased = |request| {
            if original.borrow().is_some() {
                return Err(ReservationDenied);
            }
            before(request).map_err(|error| {
                *original.borrow_mut() = Some(error);
                ReservationDenied
            })
        };
        let mut erased_retained = |reservation, bytes| {
            if original.borrow().is_some() {
                return Err(ReservationDenied);
            }
            retained(reservation, bytes).map_err(|error| {
                *original.borrow_mut() = Some(error);
                ReservationDenied
            })
        };
        let mut erased_poll = || {
            if original.borrow().is_some() {
                return Err(ReservationDenied);
            }
            poll().map_err(|error| {
                *original.borrow_mut() = Some(error);
                ReservationDenied
            })
        };
        let mut output = FieldFormatter {
            before: &mut erased,
            retained: &mut erased_retained,
            poll: &mut erased_poll,
            field_retention,
            fields: ProjectedFields::default(),
            stop: None,
        };
        let start = NativeFunding::new(&mut *output.before)
            .work(1)
            .map_err(ProjectionFailure::from);
        let result = start.and_then(|()| operation(&mut output));
        (result, output.fields, output.stop)
    };
    if let Some(error) = original.into_inner() {
        return Err(ValueFundingError::Policy(error));
    }
    let result = match stop {
        Some(stop) => Err(stop),
        None => result,
    };
    match result {
        Ok(value) => Ok(Ok((value, fields))),
        Err(ProjectionFailure::Unavailable(error)) => Ok(Err(error)),
        Err(ProjectionFailure::Funding(ValueFundingError::Allocation { requested })) => {
            Err(ValueFundingError::Allocation { requested })
        }
        Err(ProjectionFailure::Funding(ValueFundingError::Capacity { requested })) => {
            Err(ValueFundingError::Capacity { requested })
        }
        Err(ProjectionFailure::Funding(ValueFundingError::Policy(_))) => {
            unreachable!("erased caller failure retains the original error")
        }
    }
}

#[implements("FR-138-AC-7")]
fn retain_projection(
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(ProjectionCheckpoint, u64) -> EventDescriptor,
    index: &mut u64,
    reservation: ProjectionReservation,
    bytes: usize,
) -> Result<(), GrantStop> {
    let ordinal = cursor.pending().stream_ordinal;
    let next = accounting::next_ordinal(cursor)?;
    let mut event = describe(
        ProjectionCheckpoint::Reserve {
            index: *index,
            reservation,
            bytes,
        },
        ordinal,
    );
    event.stream_ordinal = ordinal;
    event.kind = EventKind::ProjectionRetention;
    event.phase_block = None;
    let amount = u64::try_from(bytes).map_err(|_| GrantStop::AmountOverflow {
        event: event.clone(),
        pending: cursor.pending().clone(),
        paid: cursor.snapshot(),
    })?;
    let mut pending = describe(
        ProjectionCheckpoint::Resume {
            after: *index,
            reservation,
        },
        next,
    );
    pending.stream_ordinal = next;
    accounting::grant(
        cursor,
        GrantRequest {
            event,
            next_pending: pending,
            work: 0,
            results: 0,
            projection: amount,
            sizes: Vec::new(),
        },
    )?;
    *index += 1;
    Ok(())
}

fn run_with_cursor<E, T>(
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(ProjectionCheckpoint, u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    operation: impl FnOnce(&mut FieldFormatter<'_>) -> Result<T, ProjectionFailure>,
) -> Result<
    Result<(T, ProjectedFields), ProjectionUnavailable>,
    ValueFundingError<ProjectionAdmission<E>>,
> {
    accounting::check_cancellation(cursor)
        .map_err(|stop| ValueFundingError::Policy(ProjectionAdmission::Accounting(stop)))?;
    let cursor = RefCell::new(cursor);
    let mut index = 0;
    let mut native = |request| {
        accounting::check_cancellation(&mut cursor.borrow_mut())
            .map_err(ProjectionAdmission::Accounting)?;
        before(request).map_err(ProjectionAdmission::Native)
    };
    let mut retained = |reservation, bytes| {
        retain_projection(
            &mut cursor.borrow_mut(),
            describe,
            &mut index,
            reservation,
            bytes,
        )
        .map_err(ProjectionAdmission::Accounting)
    };
    let mut poll = || {
        accounting::check_cancellation(&mut cursor.borrow_mut())
            .map_err(ProjectionAdmission::Accounting)
    };
    run_with_retention(
        &mut native,
        &mut retained,
        &mut poll,
        filament_exact::ValueRetention::Temporary,
        operation,
    )
}

/// Project an opaque native refusal without invoking an unadmitted legacy map.
/// # Errors
/// Original caller/native storage error, or typed missing native capability.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn catalog_fields_with_funding<E>(
    cause: &dyn CatalogCoded,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Option<ProjectedFields>, ProjectionUnavailable>, ValueFundingError<E>> {
    run(before, |out| cause.project_catalog_fields(out))
        .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project runtime catalog fields using the original account for retained
/// projection bytes and the separate native admission callback for work,
/// initialization and storage. No partial map is returned after a stop.
/// # Errors
/// Original logical or native failure, or a missing opaque projection hook.
#[implements("FR-138-AC-7")]
pub fn catalog_fields_with_cursor<E>(
    cause: &dyn CatalogCoded,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(ProjectionCheckpoint, u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<
    Result<Option<ProjectedFields>, ProjectionUnavailable>,
    ValueFundingError<ProjectionAdmission<E>>,
> {
    run_with_cursor(cursor, describe, before, |out| {
        cause.project_catalog_fields(out)
    })
    .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project semantic-incomplete catalog fields under the original diagnostic
/// owner's work and retained-byte policy.
/// # Errors
/// Original caller/native storage error, or typed missing projection capability.
#[implements("FSpec-FR-331-AC-87")]
pub fn incomplete_fields_with_funding<E>(
    cause: &dyn IncompleteCoded,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Option<ProjectedFields>, ProjectionUnavailable>, ValueFundingError<E>> {
    run(before, |out| cause.project_incomplete_fields(out))
        .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project semantic-incomplete fields on the same runtime accounting stream.
/// The opaque family's original reason and locus remain with its owner.
/// # Errors
/// Original logical or native failure, or a missing opaque projection hook.
#[implements("FR-138-AC-7")]
pub fn incomplete_fields_with_cursor<E>(
    cause: &dyn IncompleteCoded,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(ProjectionCheckpoint, u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<
    Result<Option<ProjectedFields>, ProjectionUnavailable>,
    ValueFundingError<ProjectionAdmission<E>>,
> {
    run_with_cursor(cursor, describe, before, |out| {
        cause.project_incomplete_fields(out)
    })
    .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project the original opaque undefined reason and its native fields.
/// # Errors
/// Original caller/native storage error, or typed missing native capability.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn undefined_record_with_funding<E>(
    cause: &dyn UndefinedCoded,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<ProjectedUndefinedRecord, ProjectionUnavailable>, ValueFundingError<E>> {
    run(before, |out| cause.project_undefined_record(out))
        .map(|result| result.map(|(reason, fields)| ProjectedUndefinedRecord { reason, fields }))
}

/// Project the original runtime undefined reason and native fields using its
/// exclusive cursor for retained projection bytes.
/// # Errors
/// Original logical or native failure, or a missing opaque projection hook.
#[implements("FR-138-AC-7")]
pub fn undefined_record_with_cursor<E>(
    cause: &dyn UndefinedCoded,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(ProjectionCheckpoint, u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<
    Result<ProjectedUndefinedRecord, ProjectionUnavailable>,
    ValueFundingError<ProjectionAdmission<E>>,
> {
    run_with_cursor(cursor, describe, before, |out| {
        cause.project_undefined_record(out)
    })
    .map(|result| result.map(|(reason, fields)| ProjectedUndefinedRecord { reason, fields }))
}

/// Materialize the native undefined record, then its unchanged default
/// prefix/reason spelling, under the same original caller prefix.
/// # Errors
/// Original caller/native storage error, or typed missing native capability.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn undefined_catalog_code_with_funding<E>(
    cause: &dyn UndefinedCoded,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<String, ProjectionUnavailable>, ValueFundingError<E>> {
    let reason = match undefined_record_with_funding(cause, before)? {
        Ok(record) => record.reason,
        Err(error) => return Ok(Err(error)),
    };
    let mut stop = None;
    let mut original = None;
    let result = {
        let mut erased = |request| {
            before(request).map_err(|error| {
                original = Some(error);
                ReservationDenied
            })
        };
        let mut no_poll = || Ok(());
        let mut output = NativeFormatter {
            funding: NativeFunding::new(&mut erased),
            poll: &mut no_poll,
            retention: filament_exact::ValueRetention::Kept,
            text: String::new(),
            stop: &mut stop,
        };
        let result = (|| {
            let work = output.funding.work(1);
            output.admitted(work)?;
            code_into(&mut output, cause.catalog_prefix(), reason)
        })();
        result.map(|()| output.text)
    };
    if let Some(error) = original {
        return Err(ValueFundingError::Policy(error));
    }
    match result {
        Ok(text) => Ok(Ok(text)),
        Err(ProjectionFailure::Funding(ValueFundingError::Allocation { requested })) => {
            Err(ValueFundingError::Allocation { requested })
        }
        Err(ProjectionFailure::Funding(ValueFundingError::Capacity { requested })) => {
            Err(ValueFundingError::Capacity { requested })
        }
        Err(ProjectionFailure::Unavailable(error)) => Ok(Err(error)),
        Err(ProjectionFailure::Funding(ValueFundingError::Policy(_))) => {
            unreachable!("erased error retains original cause")
        }
    }
}
#[implements("FR-138-AC-3", "FR-138-AC-4")]
fn code_into(
    output: &mut NativeFormatter<'_>,
    prefix: Option<&str>,
    reason: UndefinedReason,
) -> Result<(), ProjectionFailure> {
    if let Some(prefix) = prefix {
        output.text(prefix)?;
        output.text("/")?;
    }
    output.text(reason.as_str())
}

#[implements("FR-138-AC-3")]
pub(super) fn legacy_identity(identity: &[u8]) -> String {
    legacy_text(|output| output.identity(identity))
}
#[implements("FR-138-AC-3")]
pub(super) fn legacy_code(prefix: Option<&str>, reason: UndefinedReason) -> String {
    legacy_text(|output| code_into(output, prefix, reason))
}
#[implements("FR-138-AC-3")]
fn legacy_text(
    write: impl FnOnce(&mut NativeFormatter<'_>) -> Result<(), ProjectionFailure>,
) -> String {
    let mut permit = |_| Ok(());
    let mut no_poll = || Ok(());
    let mut stop = None;
    let mut output = NativeFormatter {
        funding: NativeFunding::new(&mut permit),
        poll: &mut no_poll,
        retention: filament_exact::ValueRetention::Kept,
        text: String::new(),
        stop: &mut stop,
    };
    match write(&mut output) {
        Ok(()) => output.text,
        Err(ProjectionFailure::Funding(ValueFundingError::Allocation { requested })) => {
            alloc::alloc::handle_alloc_error(
                core::alloc::Layout::array::<u8>(requested)
                    .expect("native layout checked before allocation"),
            )
        }
        Err(ProjectionFailure::Funding(ValueFundingError::Capacity { .. })) => {
            panic!("native catalog output capacity overflow")
        }
        Err(
            ProjectionFailure::Funding(ValueFundingError::Policy(_))
            | ProjectionFailure::Unavailable(_),
        ) => unreachable!("legacy native formatter has no caller refusal or family dispatch"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    /// Capacity refusal is computed before any admission event of a step.
    #[trace("FR-139-AC-4")]
    #[test]
    fn native_growth_refuses_capacity_before_any_event() {
        let request = StorageRequest::new(usize::MAX, StorageUnit::Bytes);
        for length in [usize::MAX, isize::MAX as usize] {
            assert_eq!(
                crate::declaration::native_growth::<u8>(length, length, 1, request),
                Err(StorageFailure::Capacity(request))
            );
        }
    }

    #[trace("FR-138-AC-7")]
    #[test]
    fn long_utf8_staging_copy_observes_stop_between_bounded_chunks() {
        let input = "é".repeat(200);
        let mut native = |_| Ok(());
        let mut polls = 0;
        let mut poll = || {
            polls += 1;
            if polls == 2 {
                Err(ReservationDenied)
            } else {
                Ok(())
            }
        };
        let mut stop = None;
        {
            let mut formatter = NativeFormatter {
                funding: NativeFunding::new(&mut native),
                poll: &mut poll,
                retention: filament_exact::ValueRetention::Temporary,
                text: String::new(),
                stop: &mut stop,
            };
            assert!(matches!(
                formatter.text(&input),
                Err(ProjectionFailure::Funding(ValueFundingError::Policy(_)))
            ));
            // Only the first at-most-256-byte chunk completed. The next failed
            // poll latches before another copy or a retained projection exists.
            assert_eq!(formatter.text, input[..256]);
            assert!(formatter.text("later").is_err());
            assert_eq!(formatter.text.len(), 256);
        }
        assert_eq!(polls, 2);
    }
}
