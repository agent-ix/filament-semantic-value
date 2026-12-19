// SPDX-License-Identifier: AGPL-3.0-or-later
//! Evaluation loss records: the information one
//! completed operation discarded ([`ValueLoss`]) and the expression that
//! produced it ([`LocatedLoss`]). A completed evaluation reports them in
//! evaluation order.

use filament_exact::{DecimalLoss, IeeeExactLoss, IeeeFlags};

use crate::location::ExpressionLocation;

/// Information one completed operation discarded.
#[allow(
    clippy::large_enum_variant,
    reason = "a loss record is built once per rounded result"
)]
#[derive(Debug, Eq, PartialEq)]
pub enum ValueLoss {
    /// A rounded decimal operation or conversion (QSpec FR-140).
    Decimal(DecimalLoss),
    /// An IEEE-to-exact conversion (QSpec FR-148).
    IeeeExact(IeeeExactLoss),
    /// The non-empty flag set an IEEE operation raised (QSpec FR-148).
    IeeeFlags(IeeeFlags),
}

/// A loss record and the expression that produced it.
#[derive(Debug, Eq, PartialEq)]
pub struct LocatedLoss {
    /// The producing expression.
    pub location: ExpressionLocation,
    /// What was discarded.
    pub loss: ValueLoss,
}
