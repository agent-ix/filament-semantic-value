// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared FR-207 runtime value paths used by evaluator diagnostics and witnesses.

use crate::provenance::OccurrenceKey;
use alloc::string::String;
use alloc::vec::Vec;
use filament_exact::{ObjectReference, UniverseId, Value};
use ix_trace_rs::implements;

/// FSpec FR-207's selected observation identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ObservationIdentity {
    /// The authority label.
    pub authority: String,
    /// The observation identity label.
    pub identity: String,
}

/// FSpec FR-323's exact invocation document identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct InvocationDocumentRef {
    /// The authority label.
    pub authority: String,
    /// The document identity label.
    pub identity: String,
    /// The revision namespace label.
    pub revision_namespace: String,
    /// The revision label.
    pub revision: String,
}

impl InvocationDocumentRef {
    /// Whether all four required identity labels are nonempty.
    #[implements("FSpec-FR-323-AC-50")]
    #[must_use]
    pub fn is_named(&self) -> bool {
        !self.authority.is_empty()
            && !self.identity.is_empty()
            && !self.revision_namespace.is_empty()
            && !self.revision.is_empty()
    }
}

/// One of FR-207's authority-qualified invocation identity forms.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum InvocationIdentity {
    /// A two-label invocation identity.
    Observation(ObservationIdentity),
    /// A four-label replay document identity.
    Document(InvocationDocumentRef),
}

/// One invocation binding that can root a runtime value path.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum InvocationBinding {
    /// A parameter, preserving its declared spelling.
    Parameter(String),
    /// The invocation's result.
    Result,
    /// The receiver binding `self`.
    Receiver,
}

/// A typed FR-207 root subject.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ValuePathSubject {
    /// A declared object identity.
    Object(ObjectReference),
    /// A declared or replayed function invocation binding.
    Invocation {
        /// The selected invocation document.
        invocation: InvocationIdentity,
        /// The binding in that document.
        binding: InvocationBinding,
    },
    /// A population in the named universe.
    Population(UniverseId),
    /// A collection built at this expression occurrence.
    Built(OccurrenceKey),
}

/// A typed FR-207 traversal step.
#[derive(Clone, Debug)]
pub enum ValuePathStep {
    /// A declared record field.
    Field(String),
    /// The payload of a present option.
    OptionValue,
    /// A declared model member.
    Member(String),
    /// The zero-based collection position.
    Index(u64),
    /// A typed map key; wire encoding uses the canonical typed-value owner.
    MapKey(Value),
    /// The object reached by following a reference value.
    Reference(ObjectReference),
}

/// FSpec FR-207's complete typed runtime value path.
#[derive(Clone, Debug)]
pub struct RuntimeValuePath {
    /// The observation under which the value is read.
    pub observation: ObservationIdentity,
    /// The typed root subject.
    pub subject: ValuePathSubject,
    /// Ordered traversal steps from the root.
    pub steps: Vec<ValuePathStep>,
}
