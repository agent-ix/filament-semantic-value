// SPDX-License-Identifier: AGPL-3.0-or-later
//! The applied model operation a transition system steps by: [`ModelTransition`].
//!
//! A transition carries the declaration identity text of one operation, its
//! optional receiver and the ordered arguments it was applied to, each already
//! one canonical RFC 8785 document in FSL's typed canonical form. The crate
//! interprets none of them (FR-060): it checks that each text is canonical,
//! yields the transition identity of QSpec FR-181 as RFC 8785 bytes, encodes
//! itself through [`filament_canonical::Encode`] and orders by those bytes.
//!
//! Nothing here recurses once per nesting level of an operation, receiver or
//! argument: texts are read and embedded by `filament-canonical`'s arena reader
//! and its explicit-stack document encoder, and comparison walks the identity
//! bytes without building them.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use filament_canonical::{
    encode_with_reservation, read_with_reservation, to_vec, Encode, Error, InitializedKind, Limits,
    ReadError, Reservation, ReservationDenied, ReservationRequest, Sink, WorkKind, Writer,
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
        Self::construct_with_funding(operation, receiver, arguments, limits, &funding)
    }

    /// Validate each original text through one caller admission context.
    /// Work, initialized lengths and full physical capacity are distinct native
    /// requests. No allowance is created; the callback retains its original
    /// cancellation state and consumed prefix.
    ///
    /// # Errors
    /// Returns the exact first caller error or the original typed text site
    /// and cause. A refused call publishes no transition.
    #[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
    pub fn new_with_admission<E: core::error::Error>(
        operation: String,
        receiver: Option<String>,
        arguments: Vec<String>,
        limits: Limits,
        before: &mut impl FnMut(ReservationRequest) -> Result<(), E>,
    ) -> Result<Self, TransitionFundingRefusal<E>> {
        let funding = TransitionFunding::admitted(before);
        Self::construct_with_funding(operation, receiver, arguments, limits, &funding)
    }

    #[implements("FR-120-AC-20", "FR-120-AC-23")]
    fn construct_with_funding<E: core::error::Error>(
        operation: String,
        receiver: Option<String>,
        arguments: Vec<String>,
        limits: Limits,
        funding: &TransitionFunding<'_, E>,
    ) -> Result<Self, TransitionFundingRefusal<E>> {
        check_with_funding(&operation, limits, funding).map_err(|failure| match failure {
            CheckFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
            CheckFailure::Cause(cause) => {
                TransitionFundingRefusal::Invalid(refusal(TransitionSite::Operation, cause))
            }
        })?;
        if let Some(text) = &receiver {
            check_with_funding(text, limits, funding).map_err(|failure| match failure {
                CheckFailure::Caller(error) => TransitionFundingRefusal::Caller(error),
                CheckFailure::Cause(cause) => {
                    TransitionFundingRefusal::Invalid(refusal(TransitionSite::Receiver, cause))
                }
            })?;
            let is_null =
                same_bytes_with_admission(text.as_bytes(), NULL_DOCUMENT.as_bytes(), &mut || {
                    funding.comparison()
                })
                .map_err(TransitionFundingRefusal::Caller)?;
            if is_null {
                return Err(TransitionFundingRefusal::Invalid(refusal(
                    TransitionSite::Receiver,
                    TransitionCause::NullReceiver,
                )));
            }
        }
        for (index, text) in arguments.iter().enumerate() {
            check_with_funding(text, limits, funding).map_err(|failure| match failure {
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

    /// Borrow the native encoder without reading texts or emitting requests.
    /// Its stored-text reads and document traversal use the supplied writer's
    /// original reservation and sink when `Encode::encode_into` is called.
    #[implements("FR-120-AC-22", "FR-120-AC-23")]
    pub fn encoder(&self) -> &Self {
        self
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
#[implements("FR-120-AC-20", "FR-120-AC-23")]
fn check(text: &str, limits: Limits) -> Result<(), TransitionCause> {
    let mut permit = |_| Ok::<_, core::convert::Infallible>(());
    let funding = TransitionFunding::new(&mut permit);
    check_with_funding(text, limits, &funding).map_err(|failure| match failure {
        CheckFailure::Caller(never) => match never {},
        CheckFailure::Cause(cause) => cause,
    })
}

#[implements("FR-120-AC-20", "FR-120-AC-23")]
fn same_bytes_with_admission<E>(
    left: &[u8],
    right: &[u8],
    before_comparison: &mut impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    before_comparison()?;
    if left.len() != right.len() {
        return Ok(false);
    }
    for offset in 0..left.len() {
        before_comparison()?;
        if left[offset] != right[offset] {
            return Ok(false);
        }
    }
    Ok(true)
}

enum TransitionCallback<'a, E> {
    Growth(&'a mut dyn FnMut(usize) -> Result<(), E>),
    Admission(&'a mut dyn FnMut(ReservationRequest) -> Result<(), E>),
}

struct TransitionFunding<'a, E> {
    before: RefCell<TransitionCallback<'a, E>>,
    refusal: RefCell<Option<E>>,
}

impl<'a, E> TransitionFunding<'a, E> {
    fn new(before_growth: &'a mut impl FnMut(usize) -> Result<(), E>) -> Self {
        Self {
            before: RefCell::new(TransitionCallback::Growth(before_growth)),
            refusal: RefCell::new(None),
        }
    }

    #[implements("FR-120-AC-20", "FR-120-AC-23")]
    fn admitted(before: &'a mut impl FnMut(ReservationRequest) -> Result<(), E>) -> Self {
        Self {
            before: RefCell::new(TransitionCallback::Admission(before)),
            refusal: RefCell::new(None),
        }
    }

    #[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
    fn request(&self, request: ReservationRequest) -> Result<(), ReservationDenied> {
        if self.refusal.borrow().is_some() {
            return Err(ReservationDenied);
        }
        let result = match &mut *self.before.borrow_mut() {
            TransitionCallback::Growth(before) => match request {
                ReservationRequest::Capacity { bytes } => before(bytes),
                _ => Ok(()),
            },
            TransitionCallback::Admission(before) => before(request),
        };
        if let Err(error) = result {
            *self.refusal.borrow_mut() = Some(error);
            return Err(ReservationDenied);
        }
        Ok(())
    }

    #[implements("FR-120-AC-21", "FR-120-AC-23")]
    fn reserve(&self, bytes: usize) -> Result<(), ReservationDenied> {
        self.request(ReservationRequest::Capacity { bytes })
    }

    #[implements("FR-120-AC-20", "FR-120-AC-23")]
    fn comparison(&self) -> Result<(), E> {
        self.request(ReservationRequest::Work {
            kind: WorkKind::InputScan,
            units: 1,
        })
        .map_err(|_| {
            self.take_refusal()
                .expect("a native comparison denial retains its original caller error")
        })
    }

    #[implements("FR-120-AC-21", "FR-120-AC-23")]
    fn admit(&self, request: ReservationRequest) -> Result<(), Error> {
        self.request(request).map_err(|_| match request {
            ReservationRequest::Capacity { bytes } => Error::ReservationDenied { requested: bytes },
            request => Error::AdmissionDenied { request },
        })
    }

    #[implements("FR-120-AC-23")]
    fn take_refusal(&self) -> Option<E> {
        self.refusal.borrow_mut().take()
    }
}

struct FundingProxy<'f, 'a, E>(&'f TransitionFunding<'a, E>);

impl<E> Reservation for FundingProxy<'_, '_, E> {
    #[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.0.reserve(bytes)
    }
    #[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
    fn request(&mut self, request: ReservationRequest) -> Result<(), ReservationDenied> {
        self.0.request(request)
    }
}

enum CheckFailure<E> {
    Caller(E),
    Cause(TransitionCause),
}

#[implements("FR-120-AC-18")]
#[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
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
            ReadError::AdmissionDenied { .. } => CheckFailure::Caller(
                funding
                    .take_refusal()
                    .expect("a native read denial retains its original caller error"),
            ),
            ReadError::Malformed { .. }
            | ReadError::NumberOutOfRange { .. }
            | ReadError::DuplicateName { .. } => {
                CheckFailure::Cause(TransitionCause::NotCanonicalJson)
            }
            _ => CheckFailure::Cause(TransitionCause::NotCanonicalJson),
        })?;
    let canonical = encode_document_with_funding(&document, limits, funding)?;
    let same = same_bytes_with_admission(&canonical, text.as_bytes(), &mut || funding.comparison())
        .map_err(CheckFailure::Caller)?;
    if same {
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

impl<E> ReservedBytes<'_, '_, E> {
    #[implements("FR-120-AC-21", "FR-120-AC-23")]
    fn write_admitted(
        &mut self,
        bytes: &[u8],
        before_copy: &mut impl FnMut(usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let needed = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or(Error::Allocation {
                requested: usize::MAX,
            })?;
        let target = if needed > self.bytes.capacity() {
            Some(needed.max(self.bytes.capacity().saturating_mul(2)).max(4))
        } else {
            None
        };
        if let Some(target) = target {
            if target > isize::MAX as usize {
                return Err(Error::Allocation { requested: target });
            }
        }
        before_copy(bytes.len())?;
        if let Some(target) = target {
            self.funding
                .reserve(target)
                .map_err(|_| Error::ReservationDenied { requested: target })?;
            self.bytes
                .try_reserve_exact(target - self.bytes.len())
                .map_err(|_| Error::Allocation { requested: target })?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

impl<E> Sink for ReservedBytes<'_, '_, E> {
    #[implements("FR-120-AC-21", "FR-120-AC-23")]
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let funding = self.funding;
        self.write_admitted(bytes, &mut |bytes| {
            funding.admit(ReservationRequest::Work {
                kind: WorkKind::WriterVisit,
                units: bytes,
            })?;
            funding.admit(ReservationRequest::Initialized {
                kind: InitializedKind::WriterBuffer,
                bytes,
            })
        })
    }
}

enum EncodeFailure<E> {
    Caller(E),
    Identity(IdentityRefusal),
}

#[implements("FR-120-AC-18")]
#[implements("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
fn encode_document_with_funding<E>(
    document: &filament_canonical::Document,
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
            Error::AdmissionDenied { .. } => CheckFailure::Caller(
                funding
                    .take_refusal()
                    .expect("a native validation encode denial retains its original caller error"),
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

#[implements("FR-120-AC-19")]
#[implements("FR-120-AC-21", "FR-120-AC-23")]
fn encode_transition_with_funding<E>(
    transition: &ModelTransition,
    limits: Limits,
    funding: &TransitionFunding<'_, E>,
) -> Result<Vec<u8>, EncodeFailure<E>> {
    let mut output = ReservedBytes::new(funding);
    let mut reservation = FundingProxy(funding);
    encode_with_reservation(&mut output, transition, limits, &mut reservation).map_err(
        |error| match error {
            Error::ReservationDenied { requested } => funding.take_refusal().map_or_else(
                || EncodeFailure::Identity(IdentityRefusal::Allocation { requested }),
                EncodeFailure::Caller,
            ),
            Error::AdmissionDenied { .. } => EncodeFailure::Caller(
                funding
                    .take_refusal()
                    .expect("a native transition encode denial retains its original caller error"),
            ),
            error => EncodeFailure::Identity(IdentityRefusal::from(error)),
        },
    )?;
    Ok(output.bytes)
}

pub(crate) struct ReaderOnWriter<'w, 's, S: Sink + ?Sized> {
    pub(crate) writer: &'w mut Writer<'s, S>,
    pub(crate) failure: Option<Error>,
}

impl<S: Sink + ?Sized> Reservation for ReaderOnWriter<'_, '_, S> {
    #[implements("FR-120-AC-22", "FR-120-AC-23")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.request(ReservationRequest::Capacity { bytes })
    }
    #[implements("FR-120-AC-22", "FR-120-AC-23")]
    fn request(&mut self, request: ReservationRequest) -> Result<(), ReservationDenied> {
        if self.failure.is_some() {
            return Err(ReservationDenied);
        }
        let result = match request {
            ReservationRequest::Capacity { bytes } => self.writer.reserve(bytes),
            ReservationRequest::Work { kind, units } => self.writer.admit_work(kind, units),
            ReservationRequest::Initialized { kind, bytes } => {
                self.writer.admit_initialized(kind, bytes)
            }
            request => Err(Error::AdmissionDenied { request }),
        };
        result.map_err(|error| {
            self.failure = Some(error);
            ReservationDenied
        })
    }
}

/// Read and embed one stored document through the caller's existing writer.
#[implements("FR-120-AC-22", "FR-120-AC-23")]
fn embed<S: Sink + ?Sized>(writer: &mut Writer<'_, S>, text: &str) -> Result<(), Error> {
    let document = {
        let mut reservation = ReaderOnWriter {
            writer,
            failure: None,
        };
        let result = read_with_reservation(text.as_bytes(), u64::MAX, &mut reservation);
        if let Some(error) = reservation.failure.take() {
            return Err(error);
        }
        result.map_err(|error| match error {
            ReadError::Limit(limit) => Error::Limit(limit),
            ReadError::Allocation { requested } => Error::Allocation { requested },
            ReadError::ReservationDenied { requested } => Error::ReservationDenied { requested },
            ReadError::AdmissionDenied { request } => Error::AdmissionDenied { request },
            _ => Error::Internal {
                invariant: "a stored transition text was admitted as canonical JSON",
            },
        })?
    };
    document.encode_into(writer)
}

impl Encode for ModelTransition {
    /// Push the identity as events. The shape above the stored texts is fixed
    /// (object, array, texts); each text is embedded by `filament-canonical`'s
    /// own explicit-stack encoding, so no step follows a text's nesting.
    #[implements("FR-120-AC-22", "FR-120-AC-23")]
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        encode_transition(writer, self, embed)
    }
}

#[implements("FR-120-AC-9", "FR-120-AC-19")]
#[implements("FR-120-AC-22", "FR-120-AC-23")]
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

    #[trace("FR-120-AC-20", "FR-120-AC-23")]
    #[test]
    fn validation_byte_comparison_stops_at_the_original_declined_byte() {
        let left = b"canonical";
        for stop in 0..=left.len() {
            let mut consumed = 17;
            let mut calls = 0;
            let measured = allocation_counter::measure(|| {
                assert_eq!(
                    same_bytes_with_admission(left, left, &mut || {
                        calls += 1;
                        if consumed == 17 + stop {
                            return Err(CallerStop(consumed));
                        }
                        consumed += 1;
                        Ok(())
                    }),
                    Err(CallerStop(17 + stop))
                );
            });
            assert_eq!(consumed, 17 + stop);
            assert_eq!(calls, stop + 1);
            assert_eq!(measured.count_total, 0);
        }
        let mut calls = 0;
        assert_eq!(
            same_bytes_with_admission(b"true", b"trXe", &mut || {
                calls += 1;
                Ok::<_, CallerStop>(())
            }),
            Ok(false)
        );
        assert_eq!(
            calls, 4,
            "length and the three reached bytes are the entire compared prefix"
        );
        assert_eq!(
            same_bytes_with_admission(b"null", b"null", &mut || Ok::<_, CallerStop>(())),
            Ok(true)
        );
        assert_eq!(
            same_bytes_with_admission(b"[]", b"[ ]", &mut || Ok::<_, CallerStop>(())),
            Ok(false)
        );
    }

    #[trace("FR-120-AC-21", "FR-120-AC-23")]
    #[test]
    fn private_output_copy_admission_precedes_growth_and_spare_capacity_writes() {
        use core::cell::Cell;
        for capacity in [4, 64] {
            let growths = Cell::new(0);
            let mut before_growth = |_| {
                growths.set(growths.get() + 1);
                Ok::<_, CallerStop>(())
            };
            let funding = TransitionFunding::new(&mut before_growth);
            let mut output = ReservedBytes::new(&funding);
            output.bytes.try_reserve_exact(capacity).unwrap();
            output.bytes.extend_from_slice(b"seed");
            let measured = allocation_counter::measure(|| {
                assert!(matches!(
                    output.write_admitted(b"tail", &mut |bytes| {
                        assert_eq!(bytes, 4);
                        assert_eq!(growths.get(), 0);
                        Err(Error::ReservationDenied { requested: 7319 })
                    }),
                    Err(Error::ReservationDenied { requested: 7319 })
                ));
            });
            assert_eq!(measured.count_total, 0);
            assert_eq!(growths.get(), 0);
            assert_eq!(output.bytes, b"seed");
            let mut copied = 0;
            let measured = allocation_counter::measure(|| {
                output
                    .write_admitted(b"tail", &mut |bytes| {
                        copied += bytes;
                        Ok(())
                    })
                    .unwrap();
            });
            assert_eq!(copied, 4);
            assert_eq!(output.bytes, b"seedtail");
            assert_eq!(growths.get(), usize::from(capacity == 4));
            assert_eq!(measured.count_total, u64::from(capacity == 4));
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
    #[error("original caller stopped at prefix {prefix}: {request:?}")]
    struct AdmissionStop {
        request: ReservationRequest,
        prefix: usize,
    }

    fn admitted_inputs() -> (String, Option<String>, Vec<String>) {
        (
            r#"{"aaaaaaaa-long-name":"雪","aaaaaaaa-long-names":[true,{"x":2}]}"#.to_owned(),
            Some(r#"{"owner":"c1"}"#.to_owned()),
            vec![
                "false".to_owned(),
                r#"{"a":[null,{"nested":"text"}],"b":3}"#.to_owned(),
            ],
        )
    }

    #[trace("FR-120-AC-20", "FR-120-AC-21", "FR-120-AC-23")]
    #[test]
    fn original_admission_controls_every_reached_validation_action_and_retains_first_error() {
        let (operation, receiver, arguments) = admitted_inputs();
        let ordinary = ModelTransition::new(
            operation.clone(),
            receiver.clone(),
            arguments.clone(),
            Limits::new(4096),
        )
        .unwrap();
        let mut trace = Vec::new();
        let actual = ModelTransition::new_with_admission(
            operation,
            receiver,
            arguments,
            Limits::new(4096),
            &mut |request| {
                trace.push(request);
                Ok::<_, AdmissionStop>(())
            },
        )
        .unwrap();
        assert_eq!(actual, ordinary);
        for kind in [
            WorkKind::InputScan,
            WorkKind::ReaderNameCompare,
            WorkKind::WriterNameDecode,
            WorkKind::WriterNameCompare,
            WorkKind::DocumentVisit,
        ] {
            assert!(trace.iter().any(|request| matches!(request, ReservationRequest::Work { kind: actual, .. } if *actual == kind)), "the native {kind:?} owner must be reached");
        }
        for kind in [
            InitializedKind::ReaderText,
            InitializedKind::ArenaEntry,
            InitializedKind::EncodeTask,
            InitializedKind::WriterBuffer,
        ] {
            assert!(trace.iter().any(|request| matches!(request, ReservationRequest::Initialized { kind: actual, .. } if *actual == kind)));
        }
        assert!(
            matches!(
                trace.last(),
                Some(ReservationRequest::Work {
                    kind: WorkKind::InputScan,
                    units: 1
                })
            ),
            "the late canonical-byte comparison uses the original caller too"
        );
        for denied_at in 0..trace.len() {
            let (operation, receiver, arguments) = admitted_inputs();
            let mut observed = Vec::new();
            let mut consumed = 17;
            let actual = ModelTransition::new_with_admission(
                operation,
                receiver,
                arguments,
                Limits::new(4096),
                &mut |request| {
                    observed.push(request);
                    if consumed == 17 + denied_at {
                        return Err(AdmissionStop {
                            request,
                            prefix: consumed,
                        });
                    }
                    consumed += 1;
                    Ok(())
                },
            );
            assert_eq!(
                actual,
                Err(TransitionFundingRefusal::Caller(AdmissionStop {
                    request: trace[denied_at],
                    prefix: 17 + denied_at
                }))
            );
            assert_eq!(consumed, 17 + denied_at);
            assert_eq!(
                observed,
                trace[..=denied_at],
                "no action follows original denial/cancellation at {denied_at}"
            );
        }
        let mut calls = 0;
        let result = ModelTransition::new_with_admission(
            "true".to_owned(),
            None,
            Vec::new(),
            Limits::new(3),
            &mut |request| {
                calls += 1;
                Err(AdmissionStop {
                    request,
                    prefix: 17,
                })
            },
        );
        assert!(matches!(
            result,
            Err(TransitionFundingRefusal::Invalid(InvalidModelTransition {
                site: TransitionSite::Operation,
                cause: TransitionCause::InputBytes {
                    bound: 3,
                    required: 4
                }
            }))
        ));
        assert_eq!(calls, 0, "the native input limit precedes any admission");
        for (operation, receiver, arguments) in [
            ("bad", Some("bad"), vec!["bad"]),
            ("true", Some("bad"), vec!["bad"]),
            ("true", Some("null"), vec!["bad"]),
            ("true", None, vec!["true", "{\"b\":1,\"a\":2}", "bad"]),
        ] {
            let ordinary = ModelTransition::new(
                operation.to_owned(),
                receiver.map(ToOwned::to_owned),
                arguments.iter().map(|v| (*v).to_owned()).collect(),
                Limits::new(4096),
            );
            let actual = ModelTransition::new_with_admission(
                operation.to_owned(),
                receiver.map(ToOwned::to_owned),
                arguments.iter().map(|v| (*v).to_owned()).collect(),
                Limits::new(4096),
                &mut |_| Ok::<_, AdmissionStop>(()),
            );
            assert_eq!(actual, ordinary.map_err(TransitionFundingRefusal::Invalid));
        }
    }

    #[trace("FR-120-AC-20", "FR-120-AC-23")]
    #[test]
    fn construction_retains_original_shared_scope_ceiling_and_native_cancel() {
        use crate::accounting::{self, GrantStop};
        use filament_exact::accounting_v2::{AdmissionResult, Counter, Cursor, GrantRequest};
        use filament_exact::{Cancel, CancelCause, LimitKind};
        #[derive(Debug, Eq, PartialEq, thiserror::Error)]
        enum Stop {
            #[error("caller account: {0:?}")]
            Account(GrantStop),
            #[error("original cancellation: {0:?}")]
            Cancelled(CancelCause),
        }
        let work = |cursor: &mut Cursor<'_>, units: u64| {
            let event = cursor.pending().clone();
            let mut next_pending = event.clone();
            next_pending.stream_ordinal += 1;
            accounting::grant(
                cursor,
                GrantRequest {
                    event,
                    next_pending,
                    work: units,
                    results: 0,
                    projection: 0,
                    sizes: Vec::new(),
                },
            )
        };
        // The caller's account allows three W and has already paid two, so
        // the first native work unit fits and the second is the denied one.
        let mut account = crate::test_identity::account(3, 16, 0);
        let mut cursor = account.cursor();
        work(&mut cursor, 2).unwrap();
        let mut visits = 0;
        let actual = ModelTransition::new_with_admission(
            "true".to_owned(),
            None,
            Vec::new(),
            Limits::new(128),
            &mut |request| {
                visits += 1;
                if let ReservationRequest::Work { units, .. } = request {
                    work(&mut cursor, u64::try_from(units).unwrap()).map_err(Stop::Account)?;
                }
                Ok(())
            },
        );
        let Err(TransitionFundingRefusal::Caller(Stop::Account(GrantStop::Commit {
            result: AdmissionResult::Denied(record),
            ..
        }))) = actual
        else {
            panic!("the caller's stricter account must stop native input inspection")
        };
        assert_eq!(record.denied.counter, Counter::Work);
        assert_eq!(
            (
                record.denied.limit,
                record.denied.consumed,
                record.denied.next
            ),
            (3, 3, 1)
        );
        assert_eq!(record.event.stream_ordinal, 2);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3));
        assert_eq!(visits, 2);

        for before_start in [true, false] {
            let cancel = Cancel::new();
            if before_start {
                cancel.cancel(CancelCause::Requested);
            }
            let mut visits = 0;
            let mut cancelled_at = None;
            let (operation, receiver, arguments) = admitted_inputs();
            let actual = ModelTransition::new_with_admission(
                operation,
                receiver,
                arguments,
                Limits::new(4096),
                &mut |request| {
                    visits += 1;
                    if cancel.poll() {
                        return Err(Stop::Cancelled(cancel.cause().unwrap()));
                    }
                    if matches!(
                        request,
                        ReservationRequest::Work {
                            kind: WorkKind::ReaderNameCompare,
                            ..
                        }
                    ) {
                        cancelled_at = Some(visits);
                        cancel.cancel(CancelCause::Deadline);
                    }
                    Ok(())
                },
            );
            assert_eq!(
                actual,
                Err(TransitionFundingRefusal::Caller(Stop::Cancelled(
                    if before_start {
                        CancelCause::Requested
                    } else {
                        CancelCause::Deadline
                    }
                )))
            );
            assert_eq!(
                visits,
                cancelled_at.unwrap_or(0) + 1,
                "the next native action polls the same original handle before acting"
            );
        }
    }

    struct OriginalReservation {
        trace: Vec<ReservationRequest>,
        consumed: usize,
        denied_at: Option<usize>,
        first_error: Option<AdmissionStop>,
    }

    impl OriginalReservation {
        fn request_original(&mut self, request: ReservationRequest) -> Result<(), AdmissionStop> {
            self.trace.push(request);
            if self.denied_at == Some(self.consumed) {
                let stop = AdmissionStop {
                    request,
                    prefix: self.consumed,
                };
                self.first_error = Some(stop);
                return Err(stop);
            }
            self.consumed += 1;
            Ok(())
        }
    }

    impl Reservation for OriginalReservation {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.request(ReservationRequest::Capacity { bytes })
        }
        fn request(&mut self, request: ReservationRequest) -> Result<(), ReservationDenied> {
            self.request_original(request)
                .map_err(|_| ReservationDenied)
        }
    }

    #[derive(Default)]
    struct OriginalSink {
        bytes: Vec<u8>,
        writes: usize,
    }

    impl Sink for OriginalSink {
        fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
            self.writes += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(())
        }
    }

    #[trace("FR-120-AC-20", "FR-120-AC-22", "FR-120-AC-23")]
    #[test]
    fn lazy_encode_reuses_original_writer_reservation_and_sink_after_paid_construction() {
        let mut original = OriginalReservation {
            trace: Vec::new(),
            consumed: 17,
            denied_at: None,
            first_error: None,
        };
        let (operation, receiver, arguments) = admitted_inputs();
        let transition = ModelTransition::new_with_admission(
            operation,
            receiver,
            arguments,
            Limits::new(4096),
            &mut |request| original.request_original(request),
        )
        .unwrap();
        let constructor_prefix = original.consumed;
        let events = original.trace.len();
        let measured = allocation_counter::measure(|| {
            let _unused_recommendation = transition.encoder();
        });
        assert_eq!(measured.count_total, 0);
        assert_eq!(
            original.trace.len(),
            events,
            "binding an unused recommendation performs no native work"
        );
        let expected = transition.canonical_bytes(Limits::new(4096)).unwrap();
        let mut output = OriginalSink::default();
        let mut writer = Writer::with_reservation(&mut output, Limits::new(4096), &mut original);
        transition.encoder().encode_into(&mut writer).unwrap();
        writer.finish().unwrap();
        assert_eq!(output.bytes, expected);
        assert_eq!(
            output.writes, 1,
            "the supplied native sorting writer retains its own publication authority"
        );
        let encoding_trace = original.trace[events..].to_vec();
        assert!(
            encoding_trace.iter().any(|request| matches!(
                request,
                ReservationRequest::Work {
                    kind: WorkKind::InputScan,
                    ..
                }
            )),
            "stored receiver/argument rereads use the supplied writer's ledger"
        );
        assert!(encoding_trace.iter().any(|request| matches!(
            request,
            ReservationRequest::Initialized {
                kind: InitializedKind::EncodeTask,
                ..
            }
        )));
        for denied_at in 0..encoding_trace.len() {
            let mut original = OriginalReservation {
                trace: Vec::new(),
                consumed: constructor_prefix,
                denied_at: Some(constructor_prefix + denied_at),
                first_error: None,
            };
            let mut output = OriginalSink::default();
            let mut writer =
                Writer::with_reservation(&mut output, Limits::new(4096), &mut original);
            let error = transition.encoder().encode_into(&mut writer).unwrap_err();
            match encoding_trace[denied_at] {
                ReservationRequest::Capacity { bytes } => assert!(
                    matches!(error, Error::ReservationDenied { requested } if requested == bytes)
                ),
                request => assert!(
                    matches!(error, Error::AdmissionDenied { request: actual } if actual == request)
                ),
            }
            assert!(writer.null().is_err());
            drop(writer);
            assert_eq!(
                original.first_error,
                Some(AdmissionStop {
                    request: encoding_trace[denied_at],
                    prefix: constructor_prefix + denied_at
                })
            );
            assert_eq!(original.consumed, constructor_prefix + denied_at);
            assert_eq!(original.trace, encoding_trace[..=denied_at]);
            assert_eq!(
                output.writes, 0,
                "the original writer publishes no denied identity"
            );
            assert!(output.bytes.is_empty());
        }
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
