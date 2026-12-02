// SPDX-License-Identifier: AGPL-3.0-or-later
//! The applied model operation a transition system steps by: [`ModelTransition`].
//!
//! A transition carries the declaration identity text of one operation, its
//! optional receiver and the ordered arguments it was applied to, each already
//! one canonical RFC 8785 document in FSL's typed canonical form. The crate
//! interprets none of them (FR-060): it checks that each text is canonical,
//! yields the transition identity of QSpec FR-181 as RFC 8785 bytes, encodes
//! itself through [`quire_canonical::Encode`] and orders by those bytes.
//!
//! Nothing here recurses once per nesting level of an operation, receiver or
//! argument: texts are read and embedded by `quire-canonical`'s arena reader
//! and its explicit-stack document encoder, and comparison walks the identity
//! bytes without building them.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use quire_canonical::{
    Encode, Error, Limits, ReadError, Reservation, ReservationDenied, Sink, Writer,
    encode_with_reservation, read, read_with_reservation, to_vec,
};

use crate::semantic_node::IdentityRefusal;

/// The `type` member value of every transition identity.
const TRANSITION_TYPE: &str = "transition";

/// One applied model operation: the operation's declaration identity text, its
/// optional receiver and the ordered arguments it was applied to.
///
/// Every text is one canonical RFC 8785 document. Equality is field-wise and
/// agrees with equality of [`ModelTransition::canonical_bytes`]; the order is
/// the unsigned-lexicographic order of those bytes, not a field-wise order.
/// The type holds exactly an operation, a receiver and arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelTransition {
    operation: String,
    receiver: Option<String>,
    arguments: Vec<String>,
}

/// Which text of a [`ModelTransition`] a refusal names.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TransitionSite {
    /// The operation's declaration identity text.
    Operation,
    /// The receiver text.
    Receiver,
    /// The argument at this zero-based index.
    Argument(usize),
}

/// Why a text of a [`ModelTransition`] was refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TransitionCause {
    /// The text is not one JSON value equal to its own RFC 8785 re-encoding.
    NotCanonicalJson,
    /// The receiver document is `null`; an absent receiver is the only `null`
    /// receiver in the identity.
    NullReceiver,
    /// The text, or its re-encoding, exceeds the byte limit.
    InputBytes {
        /// The byte limit the text was read and re-encoded under.
        bound: u64,
        /// The bytes needed when it was refused; always more than `bound`.
        required: u64,
    },
    /// A heap reservation for the text's read tree or re-encoding failed.
    Allocation {
        /// The size in bytes of the reservation that failed.
        requested: usize,
    },
}

/// A [`ModelTransition`] was refused: which text, and why.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("invalid model transition at {site:?}: {cause:?}")]
pub struct InvalidModelTransition {
    site: TransitionSite,
    cause: TransitionCause,
}

/// A caller-funded transition operation stopped by either its original
/// admission callback or the transition's existing typed refusal.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum TransitionFundingRefusal<E: core::error::Error> {
    /// The caller's original funding/admission callback refused a native
    /// growth. The contained error is returned unchanged.
    #[error(transparent)]
    Caller(E),
    /// The transition text was malformed, noncanonical, null as a receiver,
    /// over the input bound, or could not be allocated by the native reader.
    #[error(transparent)]
    Invalid(InvalidModelTransition),
    /// Encoding the transition identity failed under the existing identity
    /// byte limit or native allocation rules.
    #[error(transparent)]
    Identity(IdentityRefusal),
}

impl InvalidModelTransition {
    /// The text that was refused.
    #[must_use]
    pub const fn site(&self) -> TransitionSite {
        self.site
    }

    /// Why it was refused.
    #[must_use]
    pub const fn cause(&self) -> &TransitionCause {
        &self.cause
    }
}

impl ModelTransition {
    /// Retain `operation`, `receiver` and `arguments` verbatim after checking
    /// that each is one canonical RFC 8785 document.
    ///
    /// The operation is checked first, then the receiver when present, then
    /// each argument in order; the first failure is returned. `limits` bounds
    /// each text on its own, as the input bound of its read and the byte bound
    /// of its re-encoding. Arity is not checked.
    ///
    /// # Errors
    ///
    /// [`InvalidModelTransition`] naming the first refused text and its cause.
    pub fn new(
        operation: String,
        receiver: Option<String>,
        arguments: Vec<String>,
        limits: Limits,
    ) -> Result<Self, InvalidModelTransition> {
        check(&operation, limits).map_err(|cause| refusal(TransitionSite::Operation, cause))?;
        if let Some(text) = &receiver {
            check(text, limits).map_err(|cause| refusal(TransitionSite::Receiver, cause))?;
            if text == NULL_DOCUMENT {
                return Err(refusal(
                    TransitionSite::Receiver,
                    TransitionCause::NullReceiver,
                ));
            }
        }
        for (index, text) in arguments.iter().enumerate() {
            check(text, limits).map_err(|cause| refusal(TransitionSite::Argument(index), cause))?;
        }
        Ok(Self {
            operation,
            receiver,
            arguments,
        })
    }

    /// Construct a transition while asking the caller before every native
    /// reader, canonical-validation encoder, and their working storage grows.
    /// `before_growth` receives the requested byte capacity for each
    /// individual native growth, in execution order; it is not a cumulative
    /// byte total. The same callback funds operation, receiver, and arguments
    /// in that order. `Limits` continues to bound each input text independently.
    ///
    /// # Errors
    ///
    /// [`TransitionFundingRefusal::Caller`] returns the callback's original
    /// error; [`TransitionFundingRefusal::Invalid`] names the first refused
    /// text and cause as [`Self::new`] does.
    #[implements("FR-120-AC-18")]
    pub fn new_with_funding<E: core::error::Error>(
        operation: String,
        receiver: Option<String>,
        arguments: Vec<String>,
        limits: Limits,
        before_growth: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Self, TransitionFundingRefusal<E>> {
        let funding = TransitionFunding::new(before_growth);
        check_with_funding(&operation, limits, &funding).map_err(|failure| match failure {
            CheckFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
            CheckFailure::Cause(cause) => {
                TransitionFundingRefusal::Invalid(refusal(TransitionSite::Operation, cause))
            }
        })?;
        if let Some(text) = &receiver {
            check_with_funding(text, limits, &funding).map_err(|failure| match failure {
                CheckFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
                CheckFailure::Cause(cause) => {
                    TransitionFundingRefusal::Invalid(refusal(TransitionSite::Receiver, cause))
                }
            })?;
            if text == NULL_DOCUMENT {
                return Err(TransitionFundingRefusal::Invalid(refusal(
                    TransitionSite::Receiver,
                    TransitionCause::NullReceiver,
                )));
            }
        }
        for (index, text) in arguments.iter().enumerate() {
            check_with_funding(text, limits, &funding).map_err(|failure| match failure {
                CheckFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
                CheckFailure::Cause(cause) => TransitionFundingRefusal::Invalid(refusal(
                    TransitionSite::Argument(index),
                    cause,
                )),
            })?;
        }
        Ok(Self {
            operation,
            receiver,
            arguments,
        })
    }

    /// The operation's declaration identity text.
    #[must_use]
    pub fn operation(&self) -> &str {
        &self.operation
    }

    /// The receiver's canonical text, or `None` for an operation with no
    /// receiver.
    #[must_use]
    pub fn receiver(&self) -> Option<&str> {
        self.receiver.as_deref()
    }

    /// The arguments' canonical texts in parameter declaration order.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// A conservative byte count for heap allocations retained by this
    /// transition's text fields and ordered argument list, including spare
    /// capacity in each string and in the argument vector.
    #[implements("FR-120-AC-17")]
    pub fn retained_bytes(&self) -> usize {
        let argument_slots = self
            .arguments
            .capacity()
            .saturating_mul(core::mem::size_of::<String>());
        let argument_text = self
            .arguments
            .iter()
            .map(String::capacity)
            .fold(0_usize, usize::saturating_add);
        self.operation
            .capacity()
            .saturating_add(self.receiver.as_ref().map_or(0, String::capacity))
            .saturating_add(argument_slots)
            .saturating_add(argument_text)
    }

    /// The RFC 8785 bytes of the transition identity: the object with members
    /// `arguments`, `operation`, `receiver` (`null` when absent) and `type`
    /// (`"transition"`).
    ///
    /// # Errors
    ///
    /// [`IdentityRefusal::InputBytes`] when the identity exceeds
    /// `limits.max_bytes()`, [`IdentityRefusal::Allocation`] when a heap
    /// reservation fails.
    pub fn canonical_bytes(&self, limits: Limits) -> Result<Vec<u8>, IdentityRefusal> {
        Ok(to_vec(self, limits)?)
    }

    /// Encode the identity while funding each native growth through the
    /// caller's callback, including the stored texts' native rereads, writer
    /// scratch and output buffer.
    ///
    /// `before_growth` receives the requested byte capacity for each
    /// individual native growth, in execution order; it is not a cumulative
    /// byte total.
    ///
    /// # Errors
    ///
    /// [`TransitionFundingRefusal::Caller`] returns the callback's original
    /// error; [`TransitionFundingRefusal::Identity`] preserves the existing
    /// identity byte-limit and allocation refusals.
    #[implements("FR-120-AC-19")]
    pub fn canonical_bytes_with_funding<E: core::error::Error>(
        &self,
        limits: Limits,
        before_growth: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Vec<u8>, TransitionFundingRefusal<E>> {
        let funding = TransitionFunding::new(before_growth);
        encode_transition_with_funding(self, limits, &funding).map_err(|failure| match failure {
            EncodeFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
            EncodeFailure::Identity(refusal) => TransitionFundingRefusal::Identity(refusal),
        })
    }

    /// The identity bytes, produced one at a time without allocating. Each
    /// stored text is canonical, so it is embedded as written; only the
    /// operation is escaped, as the JSON string it is.
    fn identity_bytes(&self) -> impl Iterator<Item = u8> + '_ {
        let arguments = self.arguments.iter().enumerate().flat_map(|(index, text)| {
            let separator = (index > 0).then_some(b',');
            separator.into_iter().chain(text.bytes())
        });
        let receiver = self.receiver.as_deref().unwrap_or(NULL_DOCUMENT);
        b"{\"arguments\":["
            .iter()
            .copied()
            .chain(arguments)
            .chain(b"],\"operation\":\"".iter().copied())
            .chain(self.operation.bytes().flat_map(Escaped::new))
            .chain(b"\",\"receiver\":".iter().copied())
            .chain(receiver.bytes())
            .chain(b",\"type\":\"".iter().copied())
            .chain(TRANSITION_TYPE.bytes())
            .chain(b"\"}".iter().copied())
    }
}

/// The only document spelled `null`; also the receiver member of an absent
/// receiver.
const NULL_DOCUMENT: &str = "null";

fn refusal(site: TransitionSite, cause: TransitionCause) -> InvalidModelTransition {
    InvalidModelTransition { site, cause }
}

/// Check that `text` is one JSON value equal to its own RFC 8785 re-encoding.
fn check(text: &str, limits: Limits) -> Result<(), TransitionCause> {
    let document = read(text.as_bytes(), limits.max_bytes()).map_err(|error| match error {
        ReadError::Limit(limit) => TransitionCause::InputBytes {
            bound: limit.bound,
            required: limit.required,
        },
        ReadError::Allocation { requested } => TransitionCause::Allocation { requested },
        ReadError::Malformed { .. } | ReadError::NumberOutOfRange { .. } => {
            TransitionCause::NotCanonicalJson
        }
        // `ReadError` is non-exhaustive, so `_` is required. A refusal added
        // later falls through to `NotCanonicalJson` with no compile signal:
        // check this arm whenever `quire-canonical` is bumped.
        _ => TransitionCause::NotCanonicalJson,
    })?;
    let canonical = to_vec(&document, limits).map_err(|error| match error {
        Error::Limit(limit) => TransitionCause::InputBytes {
            bound: limit.bound,
            required: limit.required,
        },
        Error::Allocation { requested } => TransitionCause::Allocation { requested },
        Error::NonFiniteNumber(_)
        | Error::IntegerMagnitudeAboveMaximum(_)
        | Error::UnsignedIntegerMagnitudeAboveMaximum(_)
        | Error::WideIntegerMagnitudeAboveMaximum(_)
        | Error::NonStringMemberName { .. }
        | Error::DuplicateMemberName { .. }
        | Error::SerdeJsonPrivateToken(_)
        | Error::Serialize(_) => TransitionCause::NotCanonicalJson,
        // Encoder faults, not faults of the text. They are unreachable here:
        // `document` was just read by `read`, and `Document`'s encoder emits a
        // well-ordered event stream (no `Protocol`) and holds its own
        // invariants (no `Internal`). FR-120 deliberately keeps four causes,
        // so these are named, not absorbed by `_`, and reported as
        // `NotCanonicalJson`. A change that makes either reachable (a new
        // text source, or a `quire-canonical` that can fault here) must add a
        // cause to FR-120 and its inventory rather than blame the text.
        Error::Protocol(_) | Error::Internal { .. } => TransitionCause::NotCanonicalJson,
        // `Error` is non-exhaustive, so `_` is required. A refusal added later
        // falls through to `NotCanonicalJson` with no compile signal: check
        // this arm whenever `quire-canonical` is bumped.
        _ => TransitionCause::NotCanonicalJson,
    })?;
    if canonical == text.as_bytes() {
        Ok(())
    } else {
        Err(TransitionCause::NotCanonicalJson)
    }
}

struct TransitionFunding<'a, E> {
    before_growth: RefCell<&'a mut dyn FnMut(usize) -> Result<(), E>>,
    refusal: RefCell<Option<E>>,
}

impl<'a, E> TransitionFunding<'a, E> {
    fn new(before_growth: &'a mut impl FnMut(usize) -> Result<(), E>) -> Self {
        Self {
            before_growth: RefCell::new(before_growth),
            refusal: RefCell::new(None),
        }
    }

    #[implements("FR-120-AC-18", "FR-120-AC-19")]
    fn reserve(&self, bytes: usize) -> Result<(), ReservationDenied> {
        match (self.before_growth.borrow_mut())(bytes) {
            Ok(()) => Ok(()),
            Err(error) => {
                *self.refusal.borrow_mut() = Some(error);
                Err(ReservationDenied)
            }
        }
    }

    fn take_refusal(&self) -> Option<E> {
        self.refusal.borrow_mut().take()
    }
}

struct FundingProxy<'f, 'a, E>(&'f TransitionFunding<'a, E>);

impl<E> Reservation for FundingProxy<'_, '_, E> {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.0.reserve(bytes)
    }
}

enum CheckFailure<E> {
    Caller(E),
    Cause(TransitionCause),
}

#[implements("FR-120-AC-18")]
fn check_with_funding<E>(
    text: &str,
    limits: Limits,
    funding: &TransitionFunding<'_, E>,
) -> Result<(), CheckFailure<E>> {
    let mut reservation = FundingProxy(funding);
    let document = read_with_reservation(text.as_bytes(), limits.max_bytes(), &mut reservation)
        .map_err(|error| match error {
            ReadError::Limit(limit) => CheckFailure::Cause(TransitionCause::InputBytes {
                bound: limit.bound,
                required: limit.required,
            }),
            ReadError::Allocation { requested } => {
                CheckFailure::Cause(TransitionCause::Allocation { requested })
            }
            ReadError::ReservationDenied { requested } => funding.take_refusal().map_or_else(
                || CheckFailure::Cause(TransitionCause::Allocation { requested }),
                CheckFailure::Caller,
            ),
            ReadError::Malformed { .. }
            | ReadError::NumberOutOfRange { .. }
            | ReadError::DuplicateName { .. } => {
                CheckFailure::Cause(TransitionCause::NotCanonicalJson)
            }
            _ => CheckFailure::Cause(TransitionCause::NotCanonicalJson),
        })?;
    let canonical = encode_document_with_funding(&document, limits, funding)?;
    if canonical == text.as_bytes() {
        Ok(())
    } else {
        Err(CheckFailure::Cause(TransitionCause::NotCanonicalJson))
    }
}

struct ReservedBytes<'f, 'a, E> {
    bytes: Vec<u8>,
    funding: &'f TransitionFunding<'a, E>,
}

impl<'f, 'a, E> ReservedBytes<'f, 'a, E> {
    fn new(funding: &'f TransitionFunding<'a, E>) -> Self {
        Self {
            bytes: Vec::new(),
            funding,
        }
    }
}

impl<E> Sink for ReservedBytes<'_, '_, E> {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let needed = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or(Error::Allocation {
                requested: usize::MAX,
            })?;
        if needed > self.bytes.capacity() {
            let target = needed.max(self.bytes.capacity().saturating_mul(2)).max(4);
            if target > isize::MAX as usize {
                return Err(Error::Allocation { requested: target });
            }
            self.funding
                .reserve(target)
                .map_err(|_| Error::ReservationDenied { requested: target })?;
            self.bytes
                .try_reserve_exact(target - self.bytes.len())
                .map_err(|_| Error::Allocation {
                    requested: target.saturating_sub(self.bytes.capacity()),
                })?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

enum EncodeFailure<E> {
    Caller(E),
    Identity(IdentityRefusal),
}

#[implements("FR-120-AC-18")]
fn encode_document_with_funding<E>(
    document: &quire_canonical::Document,
    limits: Limits,
    funding: &TransitionFunding<'_, E>,
) -> Result<Vec<u8>, CheckFailure<E>> {
    let mut output = ReservedBytes::new(funding);
    let mut reservation = FundingProxy(funding);
    encode_with_reservation(&mut output, document, limits, &mut reservation).map_err(|error| {
        match error {
            Error::ReservationDenied { requested } => funding.take_refusal().map_or_else(
                || CheckFailure::Cause(TransitionCause::Allocation { requested }),
                CheckFailure::Caller,
            ),
            Error::Limit(limit) => CheckFailure::Cause(TransitionCause::InputBytes {
                bound: limit.bound,
                required: limit.required,
            }),
            Error::Allocation { requested } => {
                CheckFailure::Cause(TransitionCause::Allocation { requested })
            }
            _ => CheckFailure::Cause(TransitionCause::NotCanonicalJson),
        }
    })?;
    Ok(output.bytes)
}

struct FundedTransition<'t, 'f, 'a, E> {
    transition: &'t ModelTransition,
    funding: &'f TransitionFunding<'a, E>,
}

impl<E> Encode for FundedTransition<'_, '_, '_, E> {
    #[implements("FR-120-AC-19")]
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        encode_transition(writer, self.transition, |writer, text| {
            embed_with_funding(writer, self.funding, text)
        })
    }
}

#[implements("FR-120-AC-19")]
fn embed_with_funding<S: Sink + ?Sized, E>(
    writer: &mut Writer<'_, S>,
    funding: &TransitionFunding<'_, E>,
    text: &str,
) -> Result<(), Error> {
    let mut reservation = FundingProxy(funding);
    let document =
        read_with_reservation(text.as_bytes(), u64::MAX, &mut reservation).map_err(|error| {
            match error {
                ReadError::Limit(limit) => Error::Limit(limit),
                ReadError::Allocation { requested } => Error::Allocation { requested },
                ReadError::ReservationDenied { requested } => {
                    Error::ReservationDenied { requested }
                }
                _ => Error::Internal {
                    invariant: "a stored transition text was admitted as canonical JSON",
                },
            }
        })?;
    document.encode_into(writer)
}

#[implements("FR-120-AC-19")]
fn encode_transition_with_funding<E>(
    transition: &ModelTransition,
    limits: Limits,
    funding: &TransitionFunding<'_, E>,
) -> Result<Vec<u8>, EncodeFailure<E>> {
    let mut output = ReservedBytes::new(funding);
    let mut reservation = FundingProxy(funding);
    let value = FundedTransition {
        transition,
        funding,
    };
    encode_with_reservation(&mut output, &value, limits, &mut reservation).map_err(|error| {
        match error {
            Error::ReservationDenied { requested } => funding.take_refusal().map_or_else(
                || EncodeFailure::Identity(IdentityRefusal::Allocation { requested }),
                EncodeFailure::Caller,
            ),
            error => EncodeFailure::Identity(IdentityRefusal::from(error)),
        }
    })?;
    Ok(output.bytes)
}

/// Read a stored text again and embed its document as one value.
fn embed<S: Sink + ?Sized>(writer: &mut Writer<'_, S>, text: &str) -> Result<(), Error> {
    let document = read(text.as_bytes(), u64::MAX).map_err(|error| match error {
        ReadError::Limit(limit) => Error::Limit(limit),
        ReadError::Allocation { requested } => Error::Allocation { requested },
        _ => Error::Internal {
            invariant: "a stored transition text was admitted as canonical JSON",
        },
    })?;
    document.encode_into(writer)
}

impl Encode for ModelTransition {
    /// Push the identity as events. The shape above the stored texts is fixed
    /// (object, array, texts); each text is embedded by `quire-canonical`'s
    /// own explicit-stack encoding, so no step follows a text's nesting.
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        encode_transition(writer, self, embed)
    }
}

#[implements("FR-120-AC-9", "FR-120-AC-19")]
fn encode_transition<S, F>(
    writer: &mut Writer<'_, S>,
    transition: &ModelTransition,
    mut embed_text: F,
) -> Result<(), Error>
where
    S: Sink + ?Sized,
    F: for<'w> FnMut(&mut Writer<'w, S>, &str) -> Result<(), Error>,
{
    writer.begin_object()?;
    writer.name("arguments")?;
    writer.begin_array()?;
    for text in &transition.arguments {
        embed_text(writer, text)?;
    }
    writer.end_array()?;
    writer.name("operation")?;
    writer.string(&transition.operation)?;
    writer.name("receiver")?;
    match &transition.receiver {
        Some(text) => embed_text(writer, text)?,
        None => writer.null()?,
    }
    writer.name("type")?;
    writer.string(TRANSITION_TYPE)?;
    writer.end_object()
}

impl Ord for ModelTransition {
    /// Ascending unsigned-lexicographic order of [`ModelTransition::canonical_bytes`],
    /// computed without building the bytes: it takes no limits, cannot fail
    /// and allocates nothing.
    fn cmp(&self, other: &Self) -> Ordering {
        self.identity_bytes().cmp(other.identity_bytes())
    }
}

impl PartialOrd for ModelTransition {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One byte of a JSON string body, as RFC 8785 escapes it: up to six bytes.
struct Escaped {
    bytes: [u8; 6],
    next: usize,
    length: usize,
}

impl Escaped {
    fn new(byte: u8) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let (bytes, length) = match byte {
            b'"' => ([b'\\', b'"', 0, 0, 0, 0], 2),
            b'\\' => ([b'\\', b'\\', 0, 0, 0, 0], 2),
            0x08 => ([b'\\', b'b', 0, 0, 0, 0], 2),
            0x09 => ([b'\\', b't', 0, 0, 0, 0], 2),
            0x0a => ([b'\\', b'n', 0, 0, 0, 0], 2),
            0x0c => ([b'\\', b'f', 0, 0, 0, 0], 2),
            0x0d => ([b'\\', b'r', 0, 0, 0, 0], 2),
            0x00..=0x1f => (
                [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[usize::from(byte >> 4)],
                    HEX[usize::from(byte & 0x0f)],
                ],
                6,
            ),
            0x20..=0x21 | 0x23..=0x5b | 0x5d..=0xff => ([byte, 0, 0, 0, 0, 0], 1),
        };
        Self {
            bytes,
            next: 0,
            length,
        }
    }
}

impl Iterator for Escaped {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        if self.next >= self.length {
            return None;
        }
        let byte = self.bytes.get(self.next).copied();
        self.next += 1;
        byte
    }
}

#[cfg(test)]
mod funding_tests {
    use alloc::borrow::ToOwned;
    use alloc::vec;
    use ix_trace_rs::trace;

    use super::*;

    #[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
    #[error("caller stopped after native growth request of {0} bytes")]
    struct CallerStop(usize);

    fn inputs() -> (String, Option<String>, Vec<String>) {
        (
            "{\"operation\":\"counter/increment\"}".to_owned(),
            Some("{\"receiver\":\"c1\"}".to_owned()),
            vec!["true".to_owned(), "{\"nested\":[1,2,3]}".to_owned()],
        )
    }

    #[trace("FR-120-AC-18")]
    #[test]
    fn funded_construction_preserves_identity_and_stops_at_the_denied_growth() {
        let input_values = inputs();
        let mut admitted = Vec::new();
        let funded = ModelTransition::new_with_funding(
            input_values.0.clone(),
            input_values.1.clone(),
            input_values.2.clone(),
            Limits::new(4096),
            &mut |bytes| {
                admitted.push(bytes);
                Ok::<(), CallerStop>(())
            },
        )
        .expect("caller admits every native growth");
        let ordinary = ModelTransition::new(
            input_values.0,
            input_values.1,
            input_values.2,
            Limits::new(4096),
        )
        .expect("ordinary entry accepts the same canonical texts");
        assert_eq!(funded, ordinary);
        assert!(admitted.len() > 3);

        let denied_at = admitted.len() / 2;
        let mut observed = Vec::new();
        let result = ModelTransition::new_with_funding(
            inputs().0,
            inputs().1,
            inputs().2,
            Limits::new(4096),
            &mut |bytes| {
                observed.push(bytes);
                if observed.len() == denied_at + 1 {
                    Err(CallerStop(bytes))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(
            result,
            Err(TransitionFundingRefusal::Caller(CallerStop(
                admitted[denied_at]
            )))
        );
        assert_eq!(observed, admitted[..=denied_at]);

        let boundary = admitted[0];
        for (allowance, succeeds) in [
            (boundary.saturating_sub(1), false),
            (boundary, true),
            (boundary.saturating_add(1), true),
        ] {
            let mut first_request = true;
            let result = ModelTransition::new_with_funding(
                inputs().0,
                inputs().1,
                inputs().2,
                Limits::new(4096),
                &mut |bytes| {
                    if first_request {
                        first_request = false;
                        if bytes > allowance {
                            return Err(CallerStop(bytes));
                        }
                    }
                    Ok::<(), CallerStop>(())
                },
            );
            assert_eq!(result.is_ok(), succeeds);
        }
    }

    #[trace("FR-120-AC-19")]
    #[test]
    fn funded_encoding_reuses_native_embedding_and_preserves_the_first_denial() {
        let transition =
            ModelTransition::new(inputs().0, inputs().1, inputs().2, Limits::new(4096))
                .expect("canonical transition texts");
        let limits = Limits::new(65_536);
        let ordinary = transition
            .canonical_bytes(limits)
            .expect("ordinary identity fits");
        let mut requests = Vec::new();
        let funded = transition
            .canonical_bytes_with_funding(limits, &mut |bytes| {
                requests.push(bytes);
                Ok::<(), CallerStop>(())
            })
            .expect("caller admits rereads, writer scratch and output growth");
        assert_eq!(funded, ordinary);
        assert!(requests.len() > 4);

        let denied_at = requests.len() / 2;
        let mut observed = Vec::new();
        let result = transition.canonical_bytes_with_funding(limits, &mut |bytes| {
            observed.push(bytes);
            if observed.len() == denied_at + 1 {
                Err(CallerStop(bytes))
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(TransitionFundingRefusal::Caller(CallerStop(
                requests[denied_at]
            )))
        );
        assert_eq!(observed, requests[..=denied_at]);

        let boundary_index = requests.len() / 2;
        let boundary = requests[boundary_index];
        for (allowance, succeeds) in [
            (boundary.saturating_sub(1), false),
            (boundary, true),
            (boundary.saturating_add(1), true),
        ] {
            let mut index = 0;
            let result = transition.canonical_bytes_with_funding(limits, &mut |bytes| {
                let current = index;
                index += 1;
                if current == boundary_index && bytes > allowance {
                    Err(CallerStop(bytes))
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_ok(), succeeds);
        }
    }

    #[trace("FR-120-AC-18")]
    #[test]
    fn funded_construction_keeps_input_limit_and_null_receiver_causes() {
        let mut requests = Vec::new();
        let input_limit = ModelTransition::new_with_funding(
            "true".to_owned(),
            None,
            Vec::new(),
            Limits::new(3),
            &mut |bytes| {
                requests.push(bytes);
                Ok::<(), CallerStop>(())
            },
        );
        assert!(matches!(
            input_limit,
            Err(TransitionFundingRefusal::Invalid(InvalidModelTransition {
                site: TransitionSite::Operation,
                cause: TransitionCause::InputBytes {
                    bound: 3,
                    required: 4
                }
            }))
        ));
        assert!(requests.is_empty());

        let bad_order = ModelTransition::new_with_funding(
            "{\"b\":1,\"a\":2}".to_owned(),
            Some("{\"b\":1,\"a\":2}".to_owned()),
            vec!["{\"b\":1,\"a\":2}".to_owned()],
            Limits::new(128),
            &mut |_| Ok::<(), CallerStop>(()),
        );
        assert!(matches!(
            bad_order,
            Err(TransitionFundingRefusal::Invalid(InvalidModelTransition {
                site: TransitionSite::Operation,
                cause: TransitionCause::NotCanonicalJson
            }))
        ));

        let null_receiver = ModelTransition::new_with_funding(
            "true".to_owned(),
            Some("null".to_owned()),
            Vec::new(),
            Limits::new(32),
            &mut |_| Ok::<(), CallerStop>(()),
        );
        assert!(matches!(
            null_receiver,
            Err(TransitionFundingRefusal::Invalid(InvalidModelTransition {
                site: TransitionSite::Receiver,
                cause: TransitionCause::NullReceiver
            }))
        ));
    }
}
