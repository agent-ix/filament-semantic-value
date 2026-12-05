// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed incomplete outcomes whose cause is not a denied kernel charge.
//!
//! The kernel's [`filament_exact::Incomplete`] represents only a denied
//! charge. Evaluation families also preserve semantic incompleteness with its
//! original cause, source path, and owner-funded catalog projection.

use filament_exact::{IdentityCopyError, ValueFundingError, ValueFundingRequest};
use ix_trace_rs::implements;

use crate::catalog::projection::{FieldFormatter, ProjectionFailure, ProjectionUnavailable};
use crate::catalog::{CatalogCode, Category};
use crate::native_funding::NativeFunding;
use crate::value_path::{RuntimeValuePath, ValuePathStep};

/// A family-owned incomplete cause (ADR-013 O-16/O-17).
///
/// Unlike [`crate::catalog::CatalogCoded`], this trait does not describe a
/// refusal. Implementations always map to [`Category::Incomplete`]; callers
/// must not turn them into a kernel meter record.
pub trait IncompleteCoded: core::fmt::Debug + Send + Sync + 'static {
    /// This cause's catalog code and cause pair.
    fn catalog_code(&self) -> CatalogCode;

    /// The complete typed FR-207 path when the cause identifies one.
    fn value_path(&self) -> Option<&RuntimeValuePath> {
        None
    }

    /// Project this cause's catalog fields through the diagnostic owner's
    /// funded formatter. The default is typed capability absence and never
    /// calls an eager allocation method.
    /// # Errors
    /// The original caller denial or typed projection-capability absence.
    #[implements("FSpec-FR-331-AC-87")]
    fn project_incomplete_fields(
        &self,
        _output: &mut FieldFormatter<'_>,
    ) -> Result<Option<()>, ProjectionFailure> {
        Err(ProjectionUnavailable.into())
    }

    /// The zero-based occurrence index when this cause identifies an
    /// unavailable sequence occurrence.
    fn occurrence_index(&self) -> Option<usize> {
        None
    }
}

/// An unavailable sequence occurrence stopped a collection operation.
#[derive(Clone, Debug)]
pub struct UnavailableObservation {
    index: usize,
    value_path: Option<RuntimeValuePath>,
}

impl UnavailableObservation {
    /// The unavailable occurrence at `index`, before its source path is joined.
    #[implements("FSpec-FR-145-AC-15")]
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self {
            index,
            value_path: None,
        }
    }

    /// The unavailable occurrence's zero-based position in the scanned value.
    #[implements("FSpec-FR-145-AC-15")]
    #[must_use]
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Attach the exact source collection path under the diagnostic owner's
    /// work and retained-byte grants. `source_position` is the original
    /// position after applying the operand's source-position mapping; `index()`
    /// continues to report the native scan position. On denial, the original
    /// cause and unchanged prefix are returned with the original typed denial.
    /// # Errors
    /// The owner's refusal, impossible capacity, or native allocation failure.
    #[implements("FSpec-FR-331-AC-87", "FSpec-FR-145-AC-15")]
    pub fn attach_value_path<E>(
        mut self,
        mut prefix: RuntimeValuePath,
        source_position: usize,
        before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, IncompletePathFailure<E>> {
        let Some(index) = u64::try_from(source_position).ok() else {
            let requested = source_position;
            return Err(IncompletePathFailure {
                cause: self,
                path_prefix: prefix,
                error: IdentityCopyError::Capacity { requested },
            });
        };
        let funding = NativeFunding::new(before);
        if let Err(error) = funding.push(&mut prefix.steps, ValuePathStep::Index(index)) {
            return Err(IncompletePathFailure {
                cause: self,
                path_prefix: prefix,
                error: error.into_value(),
            });
        }
        self.value_path = Some(prefix);
        Ok(self)
    }

    /// Borrow the complete path ending at this unavailable occurrence.
    #[implements("FSpec-FR-331-AC-87", "FSpec-FR-145-AC-15")]
    #[must_use]
    pub fn value_path(&self) -> Option<&RuntimeValuePath> {
        self.value_path.as_ref()
    }

    /// The result category for this cause.
    #[implements("FSpec-FR-145-AC-15")]
    #[must_use]
    pub const fn category(&self) -> Category {
        Category::Incomplete
    }
}

impl IncompleteCoded for UnavailableObservation {
    #[implements("FSpec-FR-145-AC-15")]
    fn catalog_code(&self) -> CatalogCode {
        CatalogCode::new("unavailable_observation", "missing-required-valuation")
    }

    fn value_path(&self) -> Option<&RuntimeValuePath> {
        self.value_path()
    }

    #[implements("FSpec-FR-331-AC-87")]
    fn project_incomplete_fields(
        &self,
        _output: &mut FieldFormatter<'_>,
    ) -> Result<Option<()>, ProjectionFailure> {
        Ok(None)
    }

    #[implements("FSpec-FR-145-AC-15")]
    fn occurrence_index(&self) -> Option<usize> {
        Some(self.index())
    }
}

/// A denied attempt to attach the source path to an unavailable occurrence.
/// It owns the original cause and unchanged path prefix.
#[derive(Debug)]
pub struct IncompletePathFailure<E> {
    cause: UnavailableObservation,
    path_prefix: RuntimeValuePath,
    error: ValueFundingError<E>,
}

impl<E> IncompletePathFailure<E> {
    /// Return the exact cause, untouched prefix and original typed denial.
    #[must_use]
    pub fn into_parts(
        self,
    ) -> (
        UnavailableObservation,
        RuntimeValuePath,
        ValueFundingError<E>,
    ) {
        (self.cause, self.path_prefix, self.error)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use filament_exact::{IdentityCopyError, ValueFundingRequest};
    use ix_trace_rs::trace;

    use super::{IncompleteCoded, UnavailableObservation};
    use crate::catalog::projection::{incomplete_fields_with_funding, ProjectionFailure};
    use crate::catalog::{CatalogCode, Category};
    use crate::value_path::{
        ObservationIdentity, RuntimeValuePath, ValuePathStep, ValuePathSubject,
    };

    fn path() -> RuntimeValuePath {
        RuntimeValuePath {
            observation: ObservationIdentity {
                authority: String::from("native"),
                identity: String::from("run-1"),
            },
            subject: ValuePathSubject::Population(crate::test_identity::universe(1)),
            steps: vec![ValuePathStep::Member(String::from("items"))],
        }
    }

    fn assert_attached_path(path: &RuntimeValuePath, source_position: usize) {
        assert_eq!(path.observation.authority, "native");
        assert_eq!(path.observation.identity, "run-1");
        assert!(matches!(
            &path.subject,
            ValuePathSubject::Population(universe)
                if universe == &crate::test_identity::universe(1)
        ));
        assert_eq!(path.steps.len(), 2);
        assert!(matches!(
            path.steps.first(),
            Some(ValuePathStep::Member(name)) if name == "items"
        ));
        assert!(matches!(
            path.steps.last(),
            Some(ValuePathStep::Index(index))
                if *index == u64::try_from(source_position).expect("fixture index fits u64")
        ));
    }

    fn assert_rich_prefix_preserved(path: &RuntimeValuePath) {
        use crate::value_path::{InvocationBinding, InvocationDocumentRef, InvocationIdentity};

        assert!(matches!(
            &path.subject,
            ValuePathSubject::Invocation {
                invocation: InvocationIdentity::Document(document),
                binding: InvocationBinding::Result,
            } if document.authority == "authority"
                && document.identity == "document"
                && document.revision_namespace == "revision-space"
                && document.revision == "revision"
        ));
        assert!(matches!(path.steps.first(), Some(ValuePathStep::Index(2))));
        assert!(matches!(
            path.steps.get(1),
            Some(ValuePathStep::MapKey(filament_exact::Value::Boolean(true)))
        ));
        assert!(matches!(
            path.steps.get(2),
            Some(ValuePathStep::Member(name)) if name == "items"
        ));
        assert!(matches!(path.steps.get(3), Some(ValuePathStep::Index(3))));
    }

    fn rich_path() -> RuntimeValuePath {
        use crate::value_path::{InvocationBinding, InvocationDocumentRef, InvocationIdentity};

        RuntimeValuePath {
            observation: crate::value_path::ObservationIdentity {
                authority: String::from("native"),
                identity: String::from("run-1"),
            },
            subject: ValuePathSubject::Invocation {
                invocation: InvocationIdentity::Document(InvocationDocumentRef {
                    authority: String::from("authority"),
                    identity: String::from("document"),
                    revision_namespace: String::from("revision-space"),
                    revision: String::from("revision"),
                }),
                binding: InvocationBinding::Result,
            },
            steps: vec![
                ValuePathStep::Index(2),
                ValuePathStep::MapKey(filament_exact::Value::Boolean(true)),
                ValuePathStep::Member(String::from("items")),
            ],
        }
    }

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
        assert!(cause.value_path().is_none());
        assert_eq!(cause.occurrence_index(), Some(1));
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn funded_path_attachment_ends_at_the_exact_unavailable_index() {
        for index in [0, 1, 3] {
            let mut events = Vec::new();
            let mut fund = |event| {
                events.push(event);
                Ok::<(), &'static str>(())
            };
            let incomplete = UnavailableObservation::new(index)
                .attach_value_path(path(), index, &mut fund)
                .expect("owner funds terminal path step");
            assert_eq!(incomplete.index(), index);
            let value_path = incomplete.value_path().expect("path was attached");
            assert_attached_path(value_path, index);
            assert!(matches!(
                events.first(),
                Some(ValueFundingRequest::Work { .. })
            ));
            assert!(events
                .iter()
                .any(|event| matches!(event, ValueFundingRequest::InitializePayload { .. })));
        }
        let mapped = UnavailableObservation::new(1)
            .attach_value_path(path(), 3, &mut |_| Ok::<(), ()>(()))
            .expect("owner funds mapped source position");
        assert_eq!(mapped.index(), 1);
        assert_attached_path(mapped.value_path().expect("mapped path retained"), 3);
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn funded_path_append_uses_one_work_unit_when_capacity_is_already_admitted() {
        let mut prefix = path();
        prefix.steps.reserve(1);
        let mut work_units = 0_u64;
        let mut fund = |event| match event {
            ValueFundingRequest::Work { units } => {
                work_units += units;
                if work_units > 1 {
                    Err("unneeded-work")
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        };
        let incomplete = UnavailableObservation::new(0)
            .attach_value_path(prefix, 0, &mut fund)
            .expect("the already-capacious append needs one work unit");
        assert_eq!(work_units, 1);
        assert_attached_path(incomplete.value_path().expect("path was attached"), 0);
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn funded_path_append_preserves_typed_key_index_and_four_label_root() {
        let incomplete = UnavailableObservation::new(1)
            .attach_value_path(rich_path(), 3, &mut |_| Ok::<(), ()>(()))
            .expect("owner funds terminal path step");
        assert_eq!(incomplete.index(), 1);
        assert_rich_prefix_preserved(incomplete.value_path().expect("path attached"));
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn path_work_or_byte_denial_returns_original_cause_prefix_and_denial() {
        for deny_reserve in [false, true] {
            let original = UnavailableObservation::new(3);
            let mut requests = Vec::new();
            let mut fund = |event| {
                requests.push(event);
                if (deny_reserve && matches!(event, ValueFundingRequest::Reserve { .. }))
                    || (!deny_reserve && matches!(event, ValueFundingRequest::Work { .. }))
                {
                    Err("owner-denied")
                } else {
                    Ok(())
                }
            };
            let failure = original
                .clone()
                .attach_value_path(path(), 3, &mut fund)
                .expect_err("owner denial must retain the cause");
            let (cause, prefix, error) = failure.into_parts();
            assert_eq!(cause.index(), original.index());
            assert!(cause.value_path().is_none());
            let expected = path();
            assert_eq!(prefix.observation, expected.observation);
            assert_eq!(prefix.subject, expected.subject);
            assert_eq!(prefix.steps.len(), expected.steps.len());
            assert!(
                matches!(prefix.steps.first(), Some(ValuePathStep::Member(name)) if name == "items")
            );
            assert_eq!(error, IdentityCopyError::Policy("owner-denied"));
            assert_eq!(
                requests
                    .iter()
                    .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })),
                deny_reserve
            );
        }
    }

    /// Trace: FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-331-AC-87")]
    #[test]
    fn incomplete_fields_are_projected_only_after_owner_admission() {
        let cause = UnavailableObservation::new(1);
        let mut events = Vec::new();
        let mut accept = |event| {
            events.push(event);
            Ok::<(), &'static str>(())
        };
        assert_eq!(
            incomplete_fields_with_funding(&cause, &mut accept),
            Ok(Ok(None))
        );
        assert!(matches!(
            events.first(),
            Some(ValueFundingRequest::Work { units: 1 })
        ));

        let mut deny = |_| Err::<(), _>("diagnostic-owner-denied");
        assert_eq!(
            incomplete_fields_with_funding(&cause, &mut deny),
            Err(IdentityCopyError::Policy("diagnostic-owner-denied"))
        );
        assert_eq!(cause.index(), 1);
    }

    /// Trace: FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-331-AC-87")]
    #[test]
    fn incomplete_field_hook_projects_payload_and_retains_cause_on_denial() {
        #[derive(Debug)]
        struct Fields;
        impl IncompleteCoded for Fields {
            fn catalog_code(&self) -> CatalogCode {
                CatalogCode::new("incomplete_population", "missing-required-artifact")
            }

            fn project_incomplete_fields(
                &self,
                output: &mut crate::catalog::projection::FieldFormatter<'_>,
            ) -> Result<Option<()>, ProjectionFailure> {
                output.text("member", "sender")?;
                Ok(Some(()))
            }
        }

        let cause = Fields;
        let mut accept = |_| Ok::<(), &'static str>(());
        let projected = incomplete_fields_with_funding(&cause, &mut accept)
            .expect("owner admits fields")
            .expect("cause supplies funded projection")
            .expect("fields are present");
        assert_eq!(projected.get("member"), Some("sender"));

        let mut deny = |_| Err::<(), _>("field-owner-denied");
        assert_eq!(
            incomplete_fields_with_funding(&cause, &mut deny),
            Err(IdentityCopyError::Policy("field-owner-denied"))
        );
        assert_eq!(
            cause.catalog_code(),
            CatalogCode::new("incomplete_population", "missing-required-artifact")
        );
    }
}
