// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source-independent protocol premises and node kinds.

use alloc::string::String;

/// A channel's delivery policy, an authored premise.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelDelivery {
    /// Delivery count is unknown.
    Unknown,
    /// At most one delivery per send.
    AtMostOnce,
    /// At least one delivery per send.
    AtLeastOnce,
    /// Exactly once is an authored premise.
    ExactlyOncePremise,
    /// Inclusive lower and upper delivery bounds.
    Between {
        /// Least deliveries for one send.
        lower: u64,
        /// Greatest deliveries for one send.
        upper: u64,
    },
}

/// A channel capacity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChannelCapacity {
    /// Literal count.
    Literal(u64),
    /// Unresolved symbolic name.
    Symbolic(String),
}

/// Which queued message is dropped under loss overflow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LossSelector {
    /// Drop oldest queued message.
    Head,
    /// Drop newest queued message.
    Tail,
    /// Drop arriving message.
    New,
}

/// A channel's overflow policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelOverflow {
    /// Reject when full.
    Reject,
    /// Block when full.
    Block,
    /// Drop a selected message when full.
    Loss(LossSelector),
}

/// An attempt or fence's memory ordering.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum AccessOrdering {
    /// Relaxed ordering.
    Relaxed,
    /// Acquire ordering.
    Acquire,
    /// Release ordering.
    Release,
    /// Acquire and release ordering.
    AcqRel,
    /// Sequentially consistent ordering.
    SeqCst,
}

impl AccessOrdering {
    /// The ordering's spelling in source.
    pub fn label(self) -> &'static str {
        match self {
            Self::Relaxed => "relaxed",
            Self::Acquire => "acquire",
            Self::Release => "release",
            Self::AcqRel => "acq_rel",
            Self::SeqCst => "seq_cst",
        }
    }
}

/// Kind of a static protocol node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolNodeKind {
    /// Send event node.
    Send,
    /// Receive event node.
    Receive,
    /// Attempt event node.
    Attempt,
    /// Effect event node.
    Effect,
    /// Event node.
    Event,
    /// Bare commit node.
    Commit,
    /// Protocol finish node.
    Finish,
    /// Compensation template.
    CompensateTemplate,
    /// Sequence control.
    Sequence,
    /// Choice control.
    Choice,
    /// Parallel control.
    Parallel,
    /// Repeat control.
    Repeat,
    /// Parallel branch.
    Branch,
    /// Choice case.
    Case,
    /// Await control.
    Await,
    /// Check control.
    Check,
    /// Fence control.
    Fence,
}

impl ProtocolNodeKind {
    /// The construct's keyword.
    pub fn label(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Receive => "receive",
            Self::Attempt => "attempt",
            Self::Effect => "effect",
            Self::Event => "event",
            Self::Commit => "commit",
            Self::Finish => "finish",
            Self::CompensateTemplate => "compensate",
            Self::Sequence => "sequence",
            Self::Choice => "choice",
            Self::Parallel => "parallel",
            Self::Repeat => "repeat",
            Self::Branch => "branch",
            Self::Case => "case",
            Self::Await => "await",
            Self::Check => "check",
            Self::Fence => "fence",
        }
    }
}
