// SPDX-License-Identifier: AGPL-3.0-or-later
//! Object-safe native family projection through the original caller's policy.

use alloc::string::String;
use core::fmt::{self, Write};
use filament_exact::{Bounds, Integer, Stop, StorageBudget};
use ix_trace_rs::implements;

use super::{CatalogCoded, UndefinedCoded, UndefinedReason};
use crate::declaration::{native_growth, ExistingEntry, OrderedIndex, StorageFailure};
use crate::incomplete::IncompleteCoded;
use crate::scratch::Scratch;

/// The family has not supplied a native controlled projection implementation.
/// Its legacy allocating method has not been invoked.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("native family projection capability unavailable")]
pub struct ProjectionUnavailable;

/// The caller's allocation callback refused a request. The caller's own error
/// stays with the entry that owns the callback; this marker only erases it
/// across the object-safe family hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the caller denied a projection allocation")]
pub struct ReservationDenied;

/// The object-safe family hook's first stop. Generic public entries restore
/// the original caller error from the erased [`ReservationDenied`] marker.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProjectionFailure {
    /// The original family has no controlled projection implementation.
    #[error(transparent)]
    Unavailable(#[from] ProjectionUnavailable),
    /// The caller's allocation callback refused.
    #[error(transparent)]
    Denied(#[from] ReservationDenied),
    /// The operation stopped: cancellation, a storage bound or an allocator
    /// denial, in bytes.
    #[error("native family projection stopped: {0:?}")]
    Stopped(Stop),
}

impl From<Stop> for ProjectionFailure {
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<StorageFailure> for ProjectionFailure {
    fn from(failure: StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

/// Why a projection entry produced no result: the caller's own allocation
/// error, unchanged, or the kernel stop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectionError<E> {
    /// The caller's allocation callback refused with this error.
    Caller(E),
    /// The projection stopped.
    Stopped(Stop),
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

type Grant<'a> = &'a mut dyn FnMut(usize) -> Result<(), ReservationDenied>;

/// The original family writes its fields through this one controlled owner.
/// A failed child never publishes its parent field; the first failure latches.
pub struct FieldFormatter<'a> {
    before: Grant<'a>,
    scratch: &'a Scratch<'a>,
    fields: ProjectedFields,
    stop: Option<ProjectionFailure>,
}
impl FieldFormatter<'_> {
    /// Materialize one original family field. A repeated name keeps the last
    /// value, as the ordinary map does.
    /// # Errors
    /// The first native/caller failure, before any later write or allocation.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn field(
        &mut self,
        name: &'static str,
        write: &mut dyn FnMut(&mut NativeFormatter<'_>) -> Result<(), ProjectionFailure>,
    ) -> Result<(), ProjectionFailure> {
        if let Some(stop) = &self.stop {
            return Err(stop.clone());
        }
        let mut output = NativeFormatter {
            before: &mut *self.before,
            scratch: self.scratch,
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
            before,
            scratch,
            text,
            stop,
        } = output;
        let inserted = self.fields.entries.insert_controlled(
            name,
            text,
            &mut |_| scratch.poll().map_err(ProjectionFailure::from),
            &mut |left, right| Ok(left.cmp(right)),
            |entries| {
                if let Some((_, bytes)) =
                    native_growth::<(&'static str, String)>(entries.len(), entries.capacity(), 1)?
                {
                    before(bytes)?;
                }
                scratch.reserve(entries, 1).map_err(ProjectionFailure::from)
            },
            ExistingEntry::Replace,
        );
        if let Err(failure) = inserted {
            stop.get_or_insert(failure.clone());
            return Err(failure);
        }
        Ok(())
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
    before: Grant<'a>,
    scratch: &'a Scratch<'a>,
    text: String,
    stop: &'a mut Option<ProjectionFailure>,
}
impl NativeFormatter<'_> {
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn admitted<T>(
        &mut self,
        result: Result<T, ProjectionFailure>,
    ) -> Result<T, ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        result.inspect_err(|failure| {
            self.stop.get_or_insert(failure.clone());
        })
    }
    /// Ask the caller to admit `bytes` of new output storage, then reserve
    /// them from the storage budget.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn grant(&mut self, bytes: usize) -> Result<(), ProjectionFailure> {
        (self.before)(bytes)?;
        self.scratch.allocation(bytes)?;
        Ok(())
    }
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    fn append(&mut self, text: &str) -> Result<(), ProjectionFailure> {
        self.scratch.poll()?;
        if let Some((additional, bytes)) =
            native_growth::<u8>(self.text.len(), self.text.capacity(), text.len())?
        {
            self.grant(bytes)?;
            self.text
                .try_reserve_exact(additional)
                .map_err(|_| StorageFailure::Allocation(bytes))?;
        }
        self.text.push_str(text);
        Ok(())
    }

    /// Append the exact borrowed UTF-8 text after its original native grants.
    /// # Errors
    /// Original first stop; an already failed formatter performs no action.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn text(&mut self, text: &str) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let result = self.append(text);
        self.admitted(result)
    }
    /// Render an arbitrary Integer through Exact's actual decimal owner.
    /// # Errors
    /// Original caller or native decimal allocation/capacity failure.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn integer(&mut self, value: &Integer) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let rendered = self
            .scratch
            .decimal_text(value)
            .map_err(ProjectionFailure::from);
        let text = self.admitted(rendered)?;
        self.text(&text)
    }
    /// Render a native unsigned count; primitive u128 decimal formatting has
    /// at most39 digits and no hidden scalar heap or unbounded native loop.
    /// # Errors
    /// Original first stop.
    #[implements("FR-138-AC-3", "FR-138-AC-4")]
    pub fn unsigned(&mut self, value: u128) -> Result<(), ProjectionFailure> {
        if let Some(stop) = self.stop.as_ref() {
            return Err(stop.clone());
        }
        let poll = self.scratch.poll().map_err(ProjectionFailure::from);
        self.admitted(poll)?;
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
    /// Each input byte visit polls cancellation first, including invalid
    /// prefixes.
    /// # Errors
    /// Original first native/caller stop.
    #[implements("FR-126-AC-6", "FR-138-AC-3", "FR-138-AC-4")]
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
                let poll = self.scratch.poll().map_err(ProjectionFailure::from);
                self.admitted(poll)?;
                let text =
                    core::str::from_utf8(&identity[at..at + width]).expect("validated scalar");
                self.text(text)?;
                at += width;
            }
        } else {
            self.text("identity bytes 0x")?;
            for byte in identity {
                let poll = self.scratch.poll().map_err(ProjectionFailure::from);
                self.admitted(poll)?;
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
            let poll = self.scratch.poll().map_err(ProjectionFailure::from);
            self.admitted(poll)?;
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

/// Settle the erased hook result: the caller's own error wins, then the first
/// stop, then the family's missing capability.
fn settle<E, T>(
    original: Option<E>,
    result: Result<T, ProjectionFailure>,
) -> Result<Result<T, ProjectionUnavailable>, ProjectionError<E>> {
    if let Some(error) = original {
        return Err(ProjectionError::Caller(error));
    }
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(ProjectionFailure::Unavailable(error)) => Ok(Err(error)),
        Err(ProjectionFailure::Stopped(stop)) => Err(ProjectionError::Stopped(stop)),
        Err(ProjectionFailure::Denied(_)) => {
            unreachable!("a denial marker is created only with the original caller error")
        }
    }
}

#[implements("FR-138-AC-3", "FR-138-AC-4")]
fn run<E, T>(
    scratch: &Scratch<'_>,
    before: &mut impl FnMut(usize) -> Result<(), E>,
    operation: impl FnOnce(&mut FieldFormatter<'_>) -> Result<T, ProjectionFailure>,
) -> Result<Result<(T, ProjectedFields), ProjectionUnavailable>, ProjectionError<E>> {
    let mut original = None;
    let (result, fields, stop) = {
        let mut erased = |bytes| {
            if original.is_some() {
                return Err(ReservationDenied);
            }
            before(bytes).map_err(|error| {
                original = Some(error);
                ReservationDenied
            })
        };
        let mut output = FieldFormatter {
            before: &mut erased,
            scratch,
            fields: ProjectedFields::default(),
            stop: None,
        };
        let start = scratch.poll().map_err(ProjectionFailure::from);
        let result = start.and_then(|()| operation(&mut output));
        (result, output.fields, output.stop)
    };
    let result = match stop {
        Some(stop) => Err(stop),
        None => result,
    };
    settle(original, result.map(|value| (value, fields)))
}

/// Project an opaque native refusal without invoking an unadmitted legacy map.
/// `before` is asked to admit every allocation, in bytes, before it is made.
/// # Errors
/// Original caller error, or the kernel stop; typed missing native capability
/// is the inner error.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn catalog_fields<E>(
    cause: &dyn CatalogCoded,
    bounds: &Bounds,
    storage: &StorageBudget,
    before: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Result<Option<ProjectedFields>, ProjectionUnavailable>, ProjectionError<E>> {
    run(&Scratch::new(bounds, storage), before, |out| {
        cause.project_catalog_fields(out)
    })
    .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project semantic-incomplete catalog fields under the original diagnostic
/// owner's allocation policy.
/// # Errors
/// Original caller error, or the kernel stop; typed missing projection
/// capability is the inner error.
#[implements("FSpec-FR-331-AC-87")]
pub fn incomplete_fields<E>(
    cause: &dyn IncompleteCoded,
    bounds: &Bounds,
    storage: &StorageBudget,
    before: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Result<Option<ProjectedFields>, ProjectionUnavailable>, ProjectionError<E>> {
    run(&Scratch::new(bounds, storage), before, |out| {
        cause.project_incomplete_fields(out)
    })
    .map(|result| result.map(|(present, fields)| present.map(|()| fields)))
}

/// Project the original opaque undefined reason and its native fields.
/// # Errors
/// Original caller error, or the kernel stop; typed missing native capability
/// is the inner error.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn undefined_record<E>(
    cause: &dyn UndefinedCoded,
    bounds: &Bounds,
    storage: &StorageBudget,
    before: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Result<ProjectedUndefinedRecord, ProjectionUnavailable>, ProjectionError<E>> {
    run(&Scratch::new(bounds, storage), before, |out| {
        cause.project_undefined_record(out)
    })
    .map(|result| result.map(|(reason, fields)| ProjectedUndefinedRecord { reason, fields }))
}

/// Materialize the native undefined record, then its unchanged default
/// prefix/reason spelling, under the same original caller policy.
/// # Errors
/// Original caller error, or the kernel stop; typed missing native capability
/// is the inner error.
#[implements("FR-138-AC-3", "FR-138-AC-4")]
pub fn undefined_catalog_code<E>(
    cause: &dyn UndefinedCoded,
    bounds: &Bounds,
    storage: &StorageBudget,
    before: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Result<String, ProjectionUnavailable>, ProjectionError<E>> {
    let reason = match undefined_record(cause, bounds, storage, before)? {
        Ok(record) => record.reason,
        Err(error) => return Ok(Err(error)),
    };
    let scratch = Scratch::new(bounds, storage);
    let mut stop = None;
    let mut original = None;
    let result = {
        let mut erased = |bytes| {
            before(bytes).map_err(|error| {
                original = Some(error);
                ReservationDenied
            })
        };
        let mut output = NativeFormatter {
            before: &mut erased,
            scratch: &scratch,
            text: String::new(),
            stop: &mut stop,
        };
        code_into(&mut output, cause.catalog_prefix(), reason).map(|()| output.text)
    };
    settle(original, result)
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
pub(super) fn legacy_code(prefix: Option<&str>, reason: UndefinedReason) -> String {
    let mut text = String::new();
    if let Some(prefix) = prefix {
        text.push_str(prefix);
        text.push('/');
    }
    text.push_str(reason.as_str());
    text
}

/// The payload rendering of a member identity, built with the ordinary
/// allocator: valid UTF-8 renders as itself, anything else as lowercase hex.
#[implements("FR-126-AC-6", "FR-138-AC-3")]
pub(super) fn legacy_identity(identity: &[u8]) -> String {
    match core::str::from_utf8(identity) {
        Ok(text) => String::from(text),
        Err(_) => {
            let mut rendered = String::from("identity bytes 0x");
            for byte in identity {
                write!(rendered, "{byte:02x}").expect("a String sink never fails");
            }
            rendered.push_str(" (not UTF-8)");
            rendered
        }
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
        for length in [usize::MAX, isize::MAX as usize] {
            assert_eq!(
                native_growth::<u8>(length, length, 1),
                Err(StorageFailure::Capacity)
            );
        }
    }
}
