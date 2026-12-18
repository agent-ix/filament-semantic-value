// SPDX-License-Identifier: AGPL-3.0-or-later
//! Logical events around the existing native type and membership walks.

use alloc::vec::Vec;
use core::cell::RefCell;

use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind, GrantRequest};
use filament_exact::Value;
use filament_exact::ValueType;
use ix_trace_rs::implements;

use super::{
    AdmissionWorkError, CheckedAccounting, CheckedValueError, SlotFundingRefusal, TypeEnvironment,
};
use crate::accounting::{self, GrantStop};
use crate::native_funding::{FundingFailure, NativeFunding};
use crate::supplied_membership::MembershipEvent;

/// An actual reference step reached by a runtime type or membership query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StructuralVisit {
    /// Compare one pair of type links.
    TypeLink,
    /// Compare one actual ordered-index key pair.
    KeyComparison,
    /// Visit one nested value occurrence.
    ValueOccurrence,
    /// Perform a descriptor query for a reached membership occurrence.
    DescriptorQuery,
}

impl StructuralVisit {
    fn event_kind(self) -> EventKind {
        match self {
            Self::TypeLink | Self::ValueOccurrence => EventKind::CollectionVisit,
            Self::KeyComparison | Self::DescriptorQuery => EventKind::Lookup,
        }
    }
}

/// A query's reached step or its fixed static continuation. The caller binds
/// these to the checked occurrence and the appropriate owning route position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StructuralCheckpoint {
    /// The next actual reached visit.
    Visit {
        /// The zero-based visit ordinal in this query.
        index: u64,
        /// The kind of reference traversal step.
        kind: StructuralVisit,
    },
    /// The static continuation after this visit. Its successor may depend on
    /// the outcome of the native comparison or conformance check.
    Resume {
        /// The visit whose grant establishes this continuation.
        after: u64,
        /// The preceding visit kind.
        kind: StructuralVisit,
    },
}

#[implements("FR-113-AC-20")]
fn visit(
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(StructuralCheckpoint, u64) -> EventDescriptor,
    index: &mut u64,
    kind: StructuralVisit,
) -> Result<(), GrantStop> {
    let ordinal = cursor.pending().stream_ordinal;
    let next = accounting::next_ordinal(cursor)?;
    let mut event = describe(
        StructuralCheckpoint::Visit {
            index: *index,
            kind,
        },
        ordinal,
    );
    event.stream_ordinal = ordinal;
    event.kind = kind.event_kind();
    event.phase_block = None;
    let mut pending = describe(
        StructuralCheckpoint::Resume {
            after: *index,
            kind,
        },
        next,
    );
    pending.stream_ordinal = next;
    accounting::grant(
        cursor,
        GrantRequest {
            event,
            next_pending: pending,
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    )?;
    // The query's number of committed visits is bounded by the stream ordinal.
    *index += 1;
    Ok(())
}

impl TypeEnvironment {
    #[implements("FR-113-AC-20", "FR-137-AC-5")]
    pub(super) fn same_checked_accounted<E>(
        &self,
        left: &ValueType,
        right: &ValueType,
        accounting: &CheckedAccounting<'_, '_, E>,
    ) -> Result<bool, CheckedValueError<E>> {
        Self::same_type_structure(
            left,
            right,
            &mut |kind| accounting.grant(kind.event_kind(), 1, 0, Vec::new()),
            &mut |left, right, before| {
                // Operand conversion compares the stored type identities.
                // The environment's conformance walk resolves sealed union
                // handles separately when admitting an operand.
                before(StructuralVisit::KeyComparison)?;
                Ok(accounting
                    .native(|funding| funding.compare(left, right))?
                    .is_eq())
            },
            &mut |left, right| accounting.same_leaf(left, right),
        )
    }

    #[implements("FR-113-AC-20", "FR-137-AC-5")]
    pub(super) fn admits_checked_accounted<E>(
        &self,
        expected: &ValueType,
        value: &Value,
        accounting: &CheckedAccounting<'_, '_, E>,
    ) -> Result<bool, CheckedValueError<E>> {
        let mut root_pending = true;
        accounting.native(|funding| {
            let mut before = |event, _| {
                let kind = match event {
                    MembershipEvent::ValueVisit if root_pending => {
                        root_pending = false;
                        return Ok(());
                    }
                    MembershipEvent::ValueVisit => StructuralVisit::ValueOccurrence,
                    MembershipEvent::TypeLinkComparison => StructuralVisit::TypeLink,
                    MembershipEvent::DescriptorQuery => StructuralVisit::DescriptorQuery,
                    MembershipEvent::ChildScheduling => return Ok(()),
                };
                accounting.grant(kind.event_kind(), 1, 0, Vec::new())
            };
            match self.admits_for_closure_with_leaves(
                expected,
                value,
                funding,
                &mut before,
                &mut |expected, value| {
                    accounting
                        .admits_leaf(expected, value)
                        .map_err(FundingFailure::Caller)
                },
                &mut |expected, actual| {
                    accounting
                        .same_leaf(expected, actual)
                        .map_err(FundingFailure::Caller)
                },
            ) {
                Ok(()) => Ok(true),
                Err(SlotFundingRefusal::Invalid(_)) => Ok(false),
                Err(SlotFundingRefusal::Funding(error)) => Err(error),
            }
        })
    }

    /// Compare type identity on the original caller's cursor. The native
    /// comparison and sealed union-key resolution are shared with the other
    /// type-environment queries. Every reached type pair and ordered-index key
    /// comparison has a grant before its native action.
    /// # Errors
    /// Original Exact grant/cancellation stop or native storage failure.
    #[implements("FR-113-AC-20")]
    pub fn same_type_with_cursor(
        &self,
        left: &ValueType,
        right: &ValueType,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(StructuralCheckpoint, u64) -> EventDescriptor,
    ) -> Result<bool, AdmissionWorkError<GrantStop>> {
        accounting::check_cancellation(cursor).map_err(AdmissionWorkError::Caller)?;
        let cursor = RefCell::new(cursor);
        let mut native = |_| accounting::check_cancellation(&mut cursor.borrow_mut());
        let funding = NativeFunding::new(&mut native);
        let mut index = 0;
        self.same_type_with_comparison(
            left,
            right,
            &mut |kind| {
                visit(&mut cursor.borrow_mut(), describe, &mut index, kind)
                    .map_err(FundingFailure::Caller)
            },
            &mut |a, b| funding.compare(a, b),
            &mut |a, b| funding.same_type(a, b),
        )
        .map_err(FundingFailure::into_admission)
    }

    /// Decide membership after its root occurrence has been admitted by the
    /// enclosing span or constructor slot. Each reached nested occurrence,
    /// type-link pair and descriptor query has its own grant. Child scheduling
    /// and native physical checks do not spend semantic work.
    /// # Errors
    /// Original Exact grant/cancellation stop or native storage failure. A
    /// semantic mismatch is `Ok(false)`.
    #[implements("FR-113-AC-20")]
    pub fn admits_with_cursor(
        &self,
        expected: &ValueType,
        value: &Value,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(StructuralCheckpoint, u64) -> EventDescriptor,
    ) -> Result<bool, AdmissionWorkError<GrantStop>> {
        accounting::check_cancellation(cursor).map_err(AdmissionWorkError::Caller)?;
        let cursor = RefCell::new(cursor);
        let mut native = |_| accounting::check_cancellation(&mut cursor.borrow_mut());
        let funding = NativeFunding::new(&mut native);
        let mut index = 0;
        let mut root_pending = true;
        let mut before = |event, _| {
            let kind = match event {
                MembershipEvent::ValueVisit if root_pending => {
                    root_pending = false;
                    return Ok(());
                }
                MembershipEvent::ValueVisit => StructuralVisit::ValueOccurrence,
                MembershipEvent::TypeLinkComparison => StructuralVisit::TypeLink,
                MembershipEvent::DescriptorQuery => StructuralVisit::DescriptorQuery,
                MembershipEvent::ChildScheduling => return Ok(()),
            };
            visit(&mut cursor.borrow_mut(), describe, &mut index, kind)
        };
        match self.admits_for_closure_observed(expected, value, &funding, &mut before) {
            Ok(()) => Ok(true),
            Err(SlotFundingRefusal::Invalid(_)) => Ok(false),
            Err(SlotFundingRefusal::Funding(error)) => Err(error.into_admission()),
        }
    }
}
