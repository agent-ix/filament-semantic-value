// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared checked property-form and fairness values.

use alloc::string::String;

use filament_canonical::{Encode, Error, Sink, Writer};
use filament_exact::EffectiveId;

/// The checked temporal property classification selected by FSL.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum PropertyForm {
    /// A reachable-state invariant.
    ReachableInvariant,
    /// A bounded metric linear temporal logic property.
    BoundedMltl,
    /// A safety property.
    Safety,
    /// A liveness property.
    Liveness,
    /// A refinement property classified by its liveness flag.
    Refinement {
        /// Whether the refinement property has a liveness obligation.
        liveness: bool,
    },
}

impl PropertyForm {
    fn encode_into<S: Sink + ?Sized>(self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        match self {
            Self::ReachableInvariant => writer.string("reachable-invariant"),
            Self::BoundedMltl => writer.string("bounded-mltl"),
            Self::Safety => writer.string("safety"),
            Self::Liveness => writer.string("liveness"),
            Self::Refinement { liveness } => {
                writer.begin_object()?;
                writer.name("refinement")?;
                writer.begin_object()?;
                writer.name("liveness")?;
                writer.bool(liveness)?;
                writer.end_object()?;
                writer.end_object()
            }
        }
    }
}

impl Encode for PropertyForm {
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        (*self).encode_into(writer)
    }
}

/// The resolved strength of a checked fairness constraint.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FairnessKind {
    /// Weak fairness.
    Weak,
    /// Strong fairness.
    Strong,
}

impl FairnessKind {
    fn spelling(self) -> &'static str {
        match self {
            Self::Weak => "weak",
            Self::Strong => "strong",
        }
    }
}

/// Whether fairness applies to an operation as a whole or each invocation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FairnessGranularity {
    /// Whole-operation fairness.
    Whole,
    /// Per-invocation fairness.
    Each,
}

impl FairnessGranularity {
    fn spelling(self) -> &'static str {
        match self {
            Self::Whole => "whole",
            Self::Each => "each",
        }
    }
}

/// A resolved operation scoped by its declaring model type.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FairnessOperation {
    declaring_type: EffectiveId,
    name: String,
}

impl FairnessOperation {
    /// Retain the caller-minted declaring-type identity and resolved name.
    pub fn new(declaring_type: EffectiveId, name: String) -> Self {
        Self {
            declaring_type,
            name,
        }
    }

    /// The identity of the declaring model type.
    pub fn declaring_type(&self) -> EffectiveId {
        self.declaring_type.clone()
    }

    /// The resolved operation name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Encode for FairnessOperation {
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        writer.begin_object()?;
        writer.name("declaring_type")?;
        encode_effective_id(writer, &self.declaring_type)?;
        writer.name("name")?;
        writer.string(&self.name)?;
        writer.end_object()
    }
}

/// Encode FR-201's recursive effective identity with a bounded native stack.
fn encode_effective_id<S: Sink + ?Sized>(
    writer: &mut Writer<'_, S>,
    id: &EffectiveId,
) -> Result<(), Error> {
    let chain = id.owner_chain();
    for _ in chain.iter().rev() {
        writer.begin_object()?;
        writer.name("owner_effective_type")?;
    }
    writer.null()?;
    for original in chain {
        writer.name("original")?;
        writer.begin_object()?;
        writer.name("package")?;
        writer.string(original.package())?;
        writer.name("node")?;
        writer.string(original.node())?;
        writer.end_object()?;
        writer.end_object()?;
    }
    Ok(())
}

/// A resolved fairness constraint over one declaring-type operation.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FairnessConstraint {
    kind: FairnessKind,
    operation: FairnessOperation,
    granularity: FairnessGranularity,
}

impl FairnessConstraint {
    /// Retain the resolved kind, operation and granularity.
    pub fn new(
        kind: FairnessKind,
        operation: FairnessOperation,
        granularity: FairnessGranularity,
    ) -> Self {
        Self {
            kind,
            operation,
            granularity,
        }
    }

    /// The resolved fairness strength.
    pub fn kind(&self) -> FairnessKind {
        self.kind
    }

    /// The resolved operation and its declaring type.
    pub fn operation(&self) -> &FairnessOperation {
        &self.operation
    }

    /// The resolved application granularity.
    pub fn granularity(&self) -> FairnessGranularity {
        self.granularity
    }
}

impl Encode for FairnessConstraint {
    fn encode_into<S: Sink + ?Sized>(&self, writer: &mut Writer<'_, S>) -> Result<(), Error> {
        writer.begin_object()?;
        writer.name("granularity")?;
        writer.string(self.granularity.spelling())?;
        writer.name("kind")?;
        writer.string(self.kind.spelling())?;
        writer.name("operation")?;
        self.operation.encode_into(writer)?;
        writer.end_object()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{hash_map::DefaultHasher, HashSet};
    use std::hash::{Hash, Hasher};
    use std::string::String;
    use std::vec;

    use filament_canonical::{to_vec, Error, Limits};
    use filament_exact::EffectiveId;
    use ix_trace_rs::trace;

    use super::{
        FairnessConstraint, FairnessGranularity, FairnessKind, FairnessOperation, PropertyForm,
    };

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture supplies EffectiveId; production code mints none"
    )]
    fn id(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    fn limits(bytes: u64) -> Limits {
        Limits::new(bytes)
    }

    fn constraint(
        kind: FairnessKind,
        id_byte: u8,
        name: &str,
        granularity: FairnessGranularity,
    ) -> FairnessConstraint {
        FairnessConstraint::new(
            kind,
            FairnessOperation::new(id(id_byte), String::from(name)),
            granularity,
        )
    }

    #[trace("TC-921", "FR-121-AC-1")]
    #[test]
    fn public_values_round_trip_every_form_kind_and_granularity() {
        let forms = [
            PropertyForm::ReachableInvariant,
            PropertyForm::BoundedMltl,
            PropertyForm::Safety,
            PropertyForm::Liveness,
            PropertyForm::Refinement { liveness: false },
            PropertyForm::Refinement { liveness: true },
        ];
        assert_eq!(forms.iter().copied().collect::<HashSet<_>>().len(), 6);
        let kinds = [FairnessKind::Weak, FairnessKind::Strong];
        let granularities = [FairnessGranularity::Whole, FairnessGranularity::Each];
        for kind in kinds {
            for granularity in granularities {
                let value = constraint(kind, 7, "tick", granularity);
                assert_eq!(value.kind(), kind);
                assert_eq!(value.granularity(), granularity);
                assert_eq!(value.operation().declaring_type(), id(7));
                assert_eq!(value.operation().name(), "tick");
            }
        }
    }

    #[trace("TC-921", "FR-121-AC-2")]
    #[test]
    fn identity_equality_and_hash_distinguish_each_fairness_field() {
        let base = constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Whole);
        let equal = constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Whole);
        let changed_kind = constraint(FairnessKind::Strong, 0, "tick", FairnessGranularity::Whole);
        let changed_type = constraint(FairnessKind::Weak, 1, "tick", FairnessGranularity::Whole);
        let changed_name = constraint(FairnessKind::Weak, 0, "tock", FairnessGranularity::Whole);
        let changed_granularity =
            constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Each);
        assert_eq!(base, equal);
        let hash = |value: &FairnessConstraint| {
            let mut hasher = DefaultHasher::new();
            value.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&base), hash(&equal));
        assert_ne!(base.operation(), changed_type.operation());
        assert_ne!(base.operation(), changed_name.operation());
        assert_eq!(
            HashSet::from([
                PropertyForm::ReachableInvariant,
                PropertyForm::BoundedMltl,
                PropertyForm::Safety,
                PropertyForm::Liveness,
                PropertyForm::Refinement { liveness: false },
                PropertyForm::Refinement { liveness: true },
            ])
            .len(),
            6
        );
        assert_eq!(
            HashSet::from([FairnessKind::Weak, FairnessKind::Strong]).len(),
            2
        );
        assert_eq!(
            HashSet::from([FairnessGranularity::Whole, FairnessGranularity::Each]).len(),
            2
        );
        let mut set = HashSet::new();
        for value in [
            base.clone(),
            equal,
            changed_kind,
            changed_type,
            changed_name,
            changed_granularity,
        ] {
            set.insert(value);
        }
        assert_eq!(set.len(), 5);
        assert!(set.contains(&base));
    }

    #[trace("TC-921", "FR-121-AC-3")]
    #[test]
    fn total_order_follows_variants_then_declaring_type_and_name() {
        let mut forms = vec![
            PropertyForm::Liveness,
            PropertyForm::Safety,
            PropertyForm::BoundedMltl,
            PropertyForm::ReachableInvariant,
            PropertyForm::Refinement { liveness: true },
            PropertyForm::Refinement { liveness: false },
        ];
        forms.sort();
        assert_eq!(
            forms,
            [
                PropertyForm::ReachableInvariant,
                PropertyForm::BoundedMltl,
                PropertyForm::Safety,
                PropertyForm::Liveness,
                PropertyForm::Refinement { liveness: false },
                PropertyForm::Refinement { liveness: true }
            ]
        );
        for left in &forms {
            for right in &forms {
                assert_eq!(left.partial_cmp(right), Some(left.cmp(right)));
                assert_eq!(left.cmp(right) == std::cmp::Ordering::Equal, left == right);
            }
        }
        assert!(FairnessKind::Weak < FairnessKind::Strong);
        assert_eq!(
            FairnessKind::Weak.partial_cmp(&FairnessKind::Strong),
            Some(std::cmp::Ordering::Less)
        );
        assert!(FairnessGranularity::Whole < FairnessGranularity::Each);
        assert_eq!(
            FairnessGranularity::Whole.partial_cmp(&FairnessGranularity::Each),
            Some(std::cmp::Ordering::Less)
        );
        let expected = [
            constraint(FairnessKind::Weak, 0, "alpha", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 1, "tick", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 1, "tick", FairnessGranularity::Each),
            constraint(FairnessKind::Strong, 0, "tick", FairnessGranularity::Whole),
        ];
        let mut reverse = expected.to_vec();
        reverse.reverse();
        reverse.sort();
        assert_eq!(reverse, expected);
        assert!(expected[1].operation() < expected[2].operation());
        assert_eq!(
            expected[1].operation().partial_cmp(expected[2].operation()),
            Some(expected[1].operation().cmp(expected[2].operation()))
        );
        for left in &expected {
            for right in &expected {
                assert_eq!(left.cmp(right) == std::cmp::Ordering::Equal, left == right);
                assert_eq!(left.partial_cmp(right), Some(left.cmp(right)));
            }
        }
    }

    #[trace("TC-921", "FR-121-AC-4")]
    #[test]
    fn canonical_constraint_bytes_reflect_every_field_and_escape_names() {
        let base = constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Whole);
        let expected = b"{\"granularity\":\"whole\",\"kind\":\"weak\",\"operation\":{\"declaring_type\":{\"original\":{\"node\":\"Type000\",\"package\":\"fsv-test\"},\"owner_effective_type\":null},\"name\":\"tick\"}}";
        let encoded = to_vec(&base, limits(4096)).expect("canonical constraint");
        assert_eq!(encoded, expected);
        for changed in [
            constraint(FairnessKind::Strong, 0, "tick", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 1, "tick", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 0, "tock", FairnessGranularity::Whole),
            constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Each),
        ] {
            assert_ne!(
                to_vec(&changed, limits(4096)).expect("changed encoding"),
                encoded
            );
        }
        let quoted = constraint(FairnessKind::Weak, 0, "t\"ick", FairnessGranularity::Whole);
        let quoted_bytes = to_vec(&quoted, limits(4096)).expect("quoted name");
        let expected_quoted = b"{\"granularity\":\"whole\",\"kind\":\"weak\",\"operation\":{\"declaring_type\":{\"original\":{\"node\":\"Type000\",\"package\":\"fsv-test\"},\"owner_effective_type\":null},\"name\":\"t\\\"ick\"}}";
        assert_eq!(quoted_bytes, expected_quoted);
    }

    #[trace("TC-921", "FR-121-AC-5")]
    #[test]
    fn canonical_forms_operation_and_limit_have_exact_results() {
        for (form, expected) in [
            (
                PropertyForm::ReachableInvariant,
                b"\"reachable-invariant\"".as_slice(),
            ),
            (PropertyForm::BoundedMltl, b"\"bounded-mltl\"".as_slice()),
            (PropertyForm::Safety, b"\"safety\"".as_slice()),
            (PropertyForm::Liveness, b"\"liveness\"".as_slice()),
            (
                PropertyForm::Refinement { liveness: false },
                b"{\"refinement\":{\"liveness\":false}}".as_slice(),
            ),
            (
                PropertyForm::Refinement { liveness: true },
                b"{\"refinement\":{\"liveness\":true}}".as_slice(),
            ),
        ] {
            assert_eq!(to_vec(&form, limits(4096)).expect("form"), expected);
        }
        let value = constraint(FairnessKind::Weak, 0, "tick", FairnessGranularity::Whole);
        let operation = value.operation();
        let expected = b"{\"declaring_type\":{\"original\":{\"node\":\"Type000\",\"package\":\"fsv-test\"},\"owner_effective_type\":null},\"name\":\"tick\"}";
        assert_eq!(
            to_vec(operation, limits(4096)).expect("operation"),
            expected
        );
        let owned_type = FairnessOperation::new(
            crate::test_identity::effective_child(id(0), 1),
            String::from("tick"),
        );
        let expected_owned = b"{\"declaring_type\":{\"original\":{\"node\":\"Member001\",\"package\":\"fsv-test\"},\"owner_effective_type\":{\"original\":{\"node\":\"Type000\",\"package\":\"fsv-test\"},\"owner_effective_type\":null}},\"name\":\"tick\"}";
        assert_eq!(
            to_vec(&owned_type, limits(4096)).expect("structural owner chain"),
            expected_owned
        );
        let complete = to_vec(&value, limits(4096)).expect("constraint");
        let length = u64::try_from(complete.len()).expect("test output length");
        assert_eq!(
            to_vec(&value, limits(length)).expect("exact limit"),
            complete
        );
        assert!(matches!(
            to_vec(&value, limits(length - 1)),
            Err(Error::Limit(_))
        ));
    }
}
