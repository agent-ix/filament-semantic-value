// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed incomplete outcomes whose cause is not a denied kernel charge.
//!
//! The kernel's [`filament_exact::Incomplete`] represents only a denied
//! charge. Evaluation families also need to preserve incomplete evidence that
//! comes from the meaning of a value, while leaving source-specific location
//! with the evaluator that owns it.

use alloc::collections::BTreeMap;
use alloc::string::String;

use crate::catalog::{CatalogCode, Category};
use ix_trace_rs::implements;

/// A family-owned incomplete cause (ADR-013 O-16/O-17).
///
/// Unlike [`crate::catalog::CatalogCoded`], this trait does not describe a
/// refusal. Implementations always map to [`Category::Incomplete`]; callers
/// must not turn them into a kernel meter record.
pub trait IncompleteCoded: core::fmt::Debug + Send + Sync + 'static {
    /// This cause's catalog code and cause pair.
    fn catalog_code(&self) -> CatalogCode;

    /// Structured payload required by the catalog row, excluding location.
    /// `None` means the cause has no non-location fields.
    fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>>;

    /// The zero-based occurrence index when this cause identifies an
    /// unavailable sequence occurrence. The source-owned value path remains
    /// with the evaluator; callers append this index to that path.
    #[must_use]
    fn occurrence_index(&self) -> Option<usize> {
        None
    }
}

/// An unavailable sequence occurrence stopped a collection operation.
///
/// The evaluator supplies the source value path; this provider retains the
/// zero-based occurrence index so that path can end at the exact unavailable
/// element.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnavailableObservation {
    index: usize,
}

impl UnavailableObservation {
    /// The unavailable occurrence at `index`.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self { index }
    }

    /// The unavailable occurrence's zero-based sequence index.
    #[implements("FSpec-FR-145-AC-15")]
    #[must_use]
    pub const fn index(self) -> usize {
        self.index
    }

    /// The result category for this cause.
    #[implements("FSpec-FR-145-AC-15")]
    #[must_use]
    pub const fn category(self) -> Category {
        Category::Incomplete
    }
}

impl IncompleteCoded for UnavailableObservation {
    #[implements("FSpec-FR-145-AC-15")]
    fn catalog_code(&self) -> CatalogCode {
        CatalogCode::new("unavailable_observation", "missing-required-valuation")
    }

    fn catalog_fields(&self) -> Option<BTreeMap<&'static str, String>> {
        None
    }

    #[implements("FSpec-FR-145-AC-15")]
    fn occurrence_index(&self) -> Option<usize> {
        Some(self.index())
    }
}

#[cfg(test)]
mod tests {
    use super::{IncompleteCoded, UnavailableObservation};
    use crate::catalog::{CatalogCode, Category};
    use ix_trace_rs::trace;

    /// Trace: FSpec-FR-145-AC-15.
    #[trace("FSpec-FR-145-AC-15")]
    #[test]
    fn unavailable_occurrence_has_the_incomplete_catalog_cause_and_index() {
        let incomplete = UnavailableObservation::new(1);
        let cause: &dyn IncompleteCoded = &incomplete;

        assert_eq!(incomplete.category(), Category::Incomplete);
        assert_eq!(incomplete.index(), 1);
        assert_eq!(
            cause.catalog_code(),
            CatalogCode::new("unavailable_observation", "missing-required-valuation")
        );
        assert_eq!(cause.catalog_fields(), None);
        assert_eq!(cause.occurrence_index(), Some(1));
    }
}
