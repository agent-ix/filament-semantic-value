// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed incomplete outcomes whose cause is semantic, not a kernel stop.
//!
//! Evaluation families preserve semantic incompleteness with its original
//! cause, source path, and owner-funded catalog projection.

use filament_exact::{
    member_equal, Bounds, CollectionKind, CollectionValue, Needed, Outcome, PhysicalStop, Stop,
    StorageBudget, Value,
};
use ix_trace_rs::implements;

use crate::catalog::projection::{FieldFormatter, ProjectionFailure, ProjectionUnavailable};
use crate::catalog::{CatalogCode, Category};
use crate::scratch::Scratch;
use crate::value_path::{RuntimeValuePath, ValuePathStep};

/// A family-owned incomplete cause (ADR-013 O-16/O-17).
///
/// Unlike [`crate::catalog::CatalogCoded`], this trait does not describe a
/// refusal. Implementations always map to [`Category::Incomplete`]; callers
/// must not turn them into a kernel stop.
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
#[derive(Debug)]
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

    /// Attach the exact source collection path under the caller's
    /// bounds and storage budget. `source_position` is the original
    /// position after applying the operand's source-position mapping; `index()`
    /// continues to report the native scan position. On denial, the original
    /// cause and unchanged prefix are returned with the original typed denial.
    /// # Errors
    /// The owner's refusal, impossible capacity, or native allocation failure.
    #[allow(
        clippy::result_large_err,
        reason = "the failure carries the kernel Stop unchanged"
    )]
    #[implements("FSpec-FR-331-AC-87", "FSpec-FR-145-AC-15")]
    pub fn attach_value_path(
        mut self,
        mut prefix: RuntimeValuePath,
        source_position: usize,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, IncompletePathFailure> {
        let Some(index) = u64::try_from(source_position).ok() else {
            return Err(IncompletePathFailure {
                cause: self,
                path_prefix: prefix,
                error: Stop::Physical(PhysicalStop::Capacity {
                    requested: Needed::Unrepresentable,
                }),
            });
        };
        if let Err(error) =
            Scratch::new(bounds, storage).push(&mut prefix.steps, ValuePathStep::Index(index))
        {
            return Err(IncompletePathFailure {
                cause: self,
                path_prefix: prefix,
                error,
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

/// The result of scanning an admitted collection in occurrence order.
#[derive(Debug)]
pub enum OrderedMemberScan {
    /// The first match's original index, or `None` on exhaustion.
    Complete(Option<usize>),
    /// A reached unavailable occurrence before any match.
    Incomplete(UnavailableObservation),
}

/// Find the first member equal to a probe already admitted to the original
/// element type. A bag visits only the first occurrence of each key for
/// membership comparison. The returned index is in the unfiltered source.
///
/// # Errors
/// The caller's cancellation or the original Exact comparison stop.
#[implements("FR-138-AC-8", "FSpec-FR-145-AC-15")]
pub fn first_admitted_member(
    source: &CollectionValue,
    probe: &Value,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<OrderedMemberScan, Stop> {
    let bag = source.collection_type().kind() == CollectionKind::Bag;
    let matches = |left, right| match member_equal(left, right, bounds, storage) {
        Outcome::Completed(equal) => Ok(equal),
        Outcome::Stopped(stop) => Err(stop),
    };
    let mut previous = None;
    for (index, member) in source.elements().iter().enumerate() {
        bounds.poll()?;
        if matches!(member, Value::UnavailableSequenceOccurrence) {
            return Ok(OrderedMemberScan::Incomplete(UnavailableObservation::new(
                index,
            )));
        }
        let repeated = match previous {
            // The collection uses membership keys, including bit keys for float leaves.
            Some(previous) if bag => matches(previous, member)?,
            _ => false,
        };
        previous = Some(member);
        if repeated {
            continue;
        }
        if matches(probe, member)? {
            return Ok(OrderedMemberScan::Complete(Some(index)));
        }
    }
    Ok(OrderedMemberScan::Complete(None))
}

/// A denied attempt to attach the source path to an unavailable occurrence.
/// It owns the original cause and unchanged path prefix.
#[derive(Debug)]
pub struct IncompletePathFailure {
    cause: UnavailableObservation,
    path_prefix: RuntimeValuePath,
    error: Stop,
}

impl IncompletePathFailure {
    /// Return the exact cause, untouched prefix and the kernel stop.
    #[must_use]
    pub fn into_parts(self) -> (UnavailableObservation, RuntimeValuePath, Stop) {
        (self.cause, self.path_prefix, self.error)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use filament_exact::ieee::{FloatType, IeeeValue, IeeeWidth};
    use filament_exact::{
        form, Bounds, Cancel, CancelCause, CollectionKind, CollectionType, Needed, Outcome,
        PhysicalStop, Stop, StorageBudget, StorageClass, Value, ValueLimits, ValueType,
    };
    use ix_trace_rs::trace;

    use super::{
        first_admitted_member, IncompleteCoded, OrderedMemberScan, UnavailableObservation,
    };
    use crate::catalog::projection::{incomplete_fields, ProjectionError, ProjectionFailure};
    use crate::catalog::{CatalogCode, Category};
    use crate::value_path::{
        ObservationIdentity, RuntimeValuePath, ValuePathStep, ValuePathSubject,
    };

    fn bounds() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: 1024,
                decimal_digits: 1024,
                scale_expansion: 1024,
                text_input_bytes: 1024,
                text_scalars: 1024,
                normalized_scalars: 1024,
                unit_edges: 1024,
                value_occurrences: 1024,
            },
            Cancel::new(),
        )
    }

    fn storage(bound: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bound)
    }

    #[test]
    #[trace("FR-138-AC-8")]
    fn ordered_member_scan_settles_the_first_match_or_unavailable_occurrence() {
        let bounds = bounds();
        let storage = storage(1 << 20);
        let sequence = CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None);
        let Outcome::Completed(Value::Collection(unavailable_first)) = form(
            &sequence,
            vec![
                Value::Boolean(false),
                Value::UnavailableSequenceOccurrence,
                Value::Boolean(true),
            ],
            &bounds,
            &storage,
        ) else {
            panic!("the sequence admits the unavailable occurrence");
        };
        let Outcome::Completed(Value::Collection(match_first)) = form(
            &sequence,
            vec![
                Value::Boolean(false),
                Value::Boolean(true),
                Value::UnavailableSequenceOccurrence,
                Value::Boolean(true),
            ],
            &bounds,
            &storage,
        ) else {
            panic!("the sequence admits the unavailable occurrence");
        };
        let probe = Value::Boolean(true);
        let OrderedMemberScan::Incomplete(cause) =
            first_admitted_member(&unavailable_first, &probe, &bounds, &storage).unwrap()
        else {
            panic!("the first unavailable occurrence must stop the scan");
        };
        assert_eq!(cause.index(), 1);
        assert_eq!(cause.category(), Category::Incomplete);
        assert_eq!(
            cause.catalog_code(),
            CatalogCode::new("unavailable_observation", "missing-required-valuation")
        );
        assert!(matches!(
            first_admitted_member(&match_first, &probe, &bounds, &storage).unwrap(),
            OrderedMemberScan::Complete(Some(1))
        ));
    }

    #[test]
    #[trace("FR-138-AC-8")]
    fn ordered_member_scan_keeps_bag_positions_and_has_a_completed_miss() {
        let bounds = bounds();
        let storage = storage(1 << 20);
        let bag = CollectionType::new(CollectionKind::Bag, ValueType::Integer, None);
        let int = |value: i64| Value::Integer(filament_exact::Integer::from(value));
        let Outcome::Completed(Value::Collection(source)) = form(
            &bag,
            vec![int(2), int(1), int(1), int(2)],
            &bounds,
            &storage,
        ) else {
            panic!("the bag admits repeated occurrences");
        };
        assert!(matches!(
            first_admitted_member(&source, &int(2), &bounds, &storage).unwrap(),
            OrderedMemberScan::Complete(Some(2))
        ));
        assert!(matches!(
            first_admitted_member(&source, &int(0), &bounds, &storage).unwrap(),
            OrderedMemberScan::Complete(None)
        ));
    }

    #[test]
    #[trace("FR-138-AC-8")]
    fn ordered_member_scan_uses_float_membership_keys_at_original_bag_positions() {
        let bounds = bounds();
        let storage = storage(1 << 20);
        let bag = CollectionType::new(
            CollectionKind::Bag,
            ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
            None,
        );
        let float = |bits| Value::Float(IeeeValue::binary64(bits));
        let one = 1.0_f64.to_bits();
        let Outcome::Completed(Value::Collection(source)) = form(
            &bag,
            vec![float(one), float(0), float(0)],
            &bounds,
            &storage,
        ) else {
            panic!("the bag admits exact float memberships");
        };
        assert!(matches!(
            first_admitted_member(&source, &float(one), &bounds, &storage).unwrap(),
            OrderedMemberScan::Complete(Some(2))
        ));
        assert!(matches!(
            first_admitted_member(&source, &float((-0.0_f64).to_bits()), &bounds, &storage)
                .unwrap(),
            OrderedMemberScan::Complete(None)
        ));
    }

    #[test]
    #[trace("FR-138-AC-8")]
    fn ordered_member_scan_propagates_the_exact_comparison_stop_before_a_marker() {
        let generous = bounds();
        let storage = storage(1 << 20);
        let sequence = CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None);
        let Outcome::Completed(Value::Collection(source)) = form(
            &sequence,
            vec![Value::Boolean(false), Value::UnavailableSequenceOccurrence],
            &generous,
            &storage,
        ) else {
            panic!("the sequence admits the unavailable occurrence");
        };
        let strict = Bounds::new(
            ValueLimits {
                value_occurrences: 0,
                ..*generous.limits()
            },
            Cancel::new(),
        );
        let probe = Value::Boolean(true);
        let Outcome::Stopped(expected) =
            filament_exact::member_equal(&probe, &source.elements()[0], &strict, &storage)
        else {
            panic!("the comparison must exhaust the original occurrence limit");
        };
        assert_eq!(
            first_admitted_member(&source, &probe, &strict, &storage).unwrap_err(),
            expected
        );
    }

    #[test]
    #[trace("FR-138-AC-8")]
    fn ordered_member_scan_polls_before_inspecting_an_unavailable_occurrence() {
        let bounds = bounds();
        let storage = storage(1 << 20);
        let sequence = CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None);
        let Outcome::Completed(Value::Collection(source)) = form(
            &sequence,
            vec![Value::UnavailableSequenceOccurrence],
            &bounds,
            &storage,
        ) else {
            panic!("the sequence admits the unavailable occurrence");
        };
        bounds.cancel().cancel(CancelCause::Requested);
        assert!(matches!(
            first_admitted_member(&source, &Value::Boolean(true), &bounds, &storage),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        ));
    }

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
        use crate::value_path::{InvocationBinding, InvocationIdentity};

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
    fn path_attachment_ends_at_the_exact_unavailable_index() {
        let (bounds, storage) = (bounds(), storage(1 << 20));
        for index in [0, 1, 3] {
            let incomplete = UnavailableObservation::new(index)
                .attach_value_path(path(), index, &bounds, &storage)
                .expect("the storage budget admits the terminal path step");
            assert_eq!(incomplete.index(), index);
            let value_path = incomplete.value_path().expect("path was attached");
            assert_attached_path(value_path, index);
        }
        let mapped = UnavailableObservation::new(1)
            .attach_value_path(path(), 3, &bounds, &storage)
            .expect("the storage budget admits the mapped source position");
        assert_eq!(mapped.index(), 1);
        assert_attached_path(mapped.value_path().expect("mapped path retained"), 3);
        assert_eq!(storage.live(), 0);
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn path_append_preserves_typed_key_index_and_four_label_root() {
        let incomplete = UnavailableObservation::new(1)
            .attach_value_path(rich_path(), 3, &bounds(), &storage(1 << 20))
            .expect("the storage budget admits the terminal path step");
        assert_eq!(incomplete.index(), 1);
        assert_rich_prefix_preserved(incomplete.value_path().expect("path attached"));
    }

    /// Trace: FSpec-FR-145-AC-15, FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-145-AC-15", "FSpec-FR-331-AC-87")]
    #[test]
    fn a_storage_denial_returns_original_cause_prefix_and_bytes() {
        let original_index = UnavailableObservation::new(3).index();
        let failure = UnavailableObservation::new(3)
            .attach_value_path(path(), 3, &bounds(), &storage(0))
            .expect_err("a zero storage bound denies the growth");
        let (cause, prefix, stop) = failure.into_parts();
        assert_eq!(cause.index(), original_index);
        assert!(cause.value_path().is_none());
        let expected = path();
        assert_eq!(prefix.observation, expected.observation);
        assert_eq!(prefix.subject, expected.subject);
        assert_eq!(prefix.steps.len(), expected.steps.len());
        assert!(
            matches!(prefix.steps.first(), Some(ValuePathStep::Member(name)) if name == "items")
        );
        assert!(matches!(
            stop,
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                requested: Needed::Exact(bytes),
                ..
            }) if bytes > 0
        ));
    }

    /// Trace: FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-331-AC-87")]
    #[test]
    fn a_cancelled_attachment_reports_the_cause_unchanged() {
        let bounds = bounds();
        bounds.cancel().cancel(CancelCause::Deadline);
        let failure = UnavailableObservation::new(1)
            .attach_value_path(path(), 1, &bounds, &storage(1 << 20))
            .expect_err("the cancelled handle stops the attachment");
        let (_, _, stop) = failure.into_parts();
        assert_eq!(
            stop,
            Stop::Cancelled {
                cause: CancelCause::Deadline
            }
        );
    }

    /// Trace: FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-331-AC-87")]
    #[test]
    fn incomplete_fields_are_projected_only_after_owner_admission() {
        let cause = UnavailableObservation::new(1);
        let (bounds, storage) = (bounds(), storage(1 << 20));
        let mut accept = |_| Ok::<(), &'static str>(());
        assert_eq!(
            incomplete_fields(&cause, &bounds, &storage, &mut accept),
            Ok(Ok(None))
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
        let (bounds, storage) = (bounds(), storage(1 << 20));
        let mut accept = |_| Ok::<(), &'static str>(());
        let projected = incomplete_fields(&cause, &bounds, &storage, &mut accept)
            .expect("owner admits fields")
            .expect("cause supplies funded projection")
            .expect("fields are present");
        assert_eq!(projected.get("member"), Some("sender"));

        let mut deny = |_| Err::<(), _>("field-owner-denied");
        assert_eq!(
            incomplete_fields(&cause, &bounds, &storage, &mut deny),
            Err(ProjectionError::Caller("field-owner-denied"))
        );
        assert_eq!(
            cause.catalog_code(),
            CatalogCode::new("incomplete_population", "missing-required-artifact")
        );
    }

    /// Trace: FSpec-FR-331-AC-87.
    #[trace("FSpec-FR-331-AC-87")]
    #[test]
    fn a_family_callback_trips_the_cancel_mid_projection() {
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
                output.text("first", "one")?;
                output.text("second", "two")?;
                Ok(Some(()))
            }
        }

        let bounds = bounds();
        let storage = storage(1 << 20);
        let mut grants = 0_u32;
        let mut trip = |_| {
            grants += 1;
            bounds.cancel().cancel(CancelCause::Requested);
            Ok::<(), ()>(())
        };
        assert_eq!(
            incomplete_fields(&Fields, &bounds, &storage, &mut trip),
            Err(ProjectionError::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested
            }))
        );
        assert_eq!(storage.live(), 0);
    }
}
