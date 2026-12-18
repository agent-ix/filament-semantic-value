// SPDX-License-Identifier: AGPL-3.0-or-later
//! Semantic owners' access to the caller's existing Exact accounting stream.

use filament_exact::accounting_v2::{
    AdmissionResult, CancellationStatus, Cursor, EventDescriptor, GrantRequest, InvalidRequest,
    PaidSnapshot, PreflightOutcome, PreflightStop,
};

/// A stopped Exact accounting request, retaining the pending descriptor and
/// the paid prefix even for a cancellation or malformed request.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GrantStop {
    /// The cancel, descriptor or semantic-size preflight failed.
    #[error("accounting preflight stopped: {stop:?}")]
    Preflight {
        /// Exact's original typed stop.
        stop: PreflightStop,
        /// The fixed pending slot when the stop was observed.
        pending: EventDescriptor,
        /// Previously committed counters.
        paid: PaidSnapshot,
    },
    /// The commit did not grant the reached event.
    #[error("accounting commit stopped: {result:?}")]
    Commit {
        /// Exact's original typed commit result.
        result: AdmissionResult,
        /// The fixed pending slot when the stop was observed.
        pending: EventDescriptor,
        /// Previously committed counters.
        paid: PaidSnapshot,
    },
    /// A semantic size or cumulative increment cannot be represented in the
    /// ledger's counter type.
    #[error("unrepresentable accounting amount at {event:?}")]
    AmountOverflow {
        /// The reached event for the unrepresentable request.
        event: EventDescriptor,
        /// The fixed pending slot.
        pending: EventDescriptor,
        /// Previously committed counters.
        paid: PaidSnapshot,
    },
}

/// Observe cancellation at the fixed pending slot without adding a debit.
pub fn check_cancellation(cursor: &mut Cursor<'_>) -> Result<(), GrantStop> {
    if let Some(record) = cursor.observe_cancellation() {
        return Err(GrantStop::Preflight {
            stop: PreflightStop::Cancelled(CancellationStatus {
                policy: record.policy,
                cause: record.cause,
                paid: record.paid.clone(),
            }),
            pending: record.pending.clone(),
            paid: record.paid,
        });
    }
    Ok(())
}

/// Admit one event where this owner has no additional route gate between
/// preflight and commit. Neither step creates a fresh account.
pub fn grant(cursor: &mut Cursor<'_>, request: GrantRequest) -> Result<(), GrantStop> {
    let token = match cursor.preflight(request) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => {
            return Err(GrantStop::Preflight {
                stop,
                pending: cursor.pending().clone(),
                paid: cursor.snapshot(),
            });
        }
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        result => Err(GrantStop::Commit {
            result,
            pending: cursor.pending().clone(),
            paid: cursor.snapshot(),
        }),
    }
}

pub(crate) fn next_ordinal(cursor: &mut Cursor<'_>) -> Result<u64, GrantStop> {
    check_cancellation(cursor)?;
    cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or_else(|| GrantStop::Preflight {
            stop: PreflightStop::Invalid(InvalidRequest::OrdinalOverflow),
            pending: cursor.pending().clone(),
            paid: cursor.snapshot(),
        })
}
