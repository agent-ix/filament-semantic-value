// SPDX-License-Identifier: AGPL-3.0-or-later
//! The QSpec FR-143 declared record, tuple, union and model object-type registry, and
//! the QSpec FR-149 checked equality layer over it.
//!
//! It owns the registry (`TypeEnvironment`, `ObjectTypeDeclaration`,
//! `CompositeDeclaration`, `CompositeShape`, `InvalidDeclaration`,
//! `RecursionEdges`, `DeclarationCause`) and the check-level equality layer
//! (`EqualityOperator`, `EqualityOperand`, `EqualitySchedule`,
//! `CheckedEquality`, `TypeEnvironment::check_equality`,
//! `admits_equality_conversion`, `operand_value`). The environment also
//! carries the package's quantity [`UnitTable`], since a `ValueType::Quantity`
//! names its unit only by id. None of these are kernel types, so they live here,
//! over `filament_exact`'s own `Value`/`ValueType`, where a compiler and a backend
//! share them. An object type's operations carry the domain package's effect
//! frame, a caller's model type, so they stay with the caller beside the
//! environment, and a reached [`TypeEnvironmentLimits`] ceiling is this
//! module's own [`EnvironmentLimit`], which a compiler stage maps to its
//! stage limit.
//!
//! The equality layer lives here because it is parameterized over a
//! `TypeEnvironment` and a checked `ValueType`. The occurrence-pair walk it
//! schedules is [`filament_exact::planned_equality_with_plan`], called directly by
//! `CheckedEquality::run`, which takes the verdict from its evaluation: the kernel's own `plan_pairs` is
//! `pub(crate)` there, and this layer never needs the lower-level pair count that
//! an evaluator gets straight from `filament_exact::member_equal`.
//!
//! [`FieldDeclaration`], [`Component`], [`ConstructionCause`] and
//! [`ConstructionRefusal`] are not kernel types: a field is identified here by
//! its declared *name* (a `str`-keyed lookup, `match_names_with_funding`/`fill_slots`), not by
//! the kernel's opaque `MemberId` (`filament_exact::FieldDeclaration`'s own key).
//! `ConstructionCause` also carries `UnknownDeclaration`, which the kernel's own
//! `ConstructionCause` has no need of: the kernel's `record`/`tuple` take their
//! declared shape directly, with no registry lookup to fail, while this module's
//! `TypeEnvironment::record`/`tuple`/`evaluate_record`/`evaluate_tuple` look a
//! `NodeKey` up in the registry first and must report that lookup's own failure.
//! Because of this, `TypeEnvironment` cannot call the kernel's checked
//! `record`/`tuple` constructors either (they need the kernel's `MemberId`-keyed
//! `FieldDeclaration`); it does its own name-keyed checking through
//! `fill_slots`/`match_names_with_funding`, and then calls the kernel's trusted, unchecked
//! [`from_admitted_slots`] to materialize the result -- mirroring
//! `filament_exact::OptionValue::from_admitted`'s identical bypass role.
//!
//! FSL FR-089-AC-6: kernel `ValueType::admits` refuses every
//! `(ValueType::Population, Value::Population)` pair outright -- the
//! declared-maximum comparison (FSL FR-089-AC-5) is the caller layer's own check.
//! `Population` is QSpec FR-153's own restriction: it is never nested inside a
//! record field, tuple position, option payload or collection element (every
//! such context is refused earlier, at declaration admission, by
//! `TypeEnvironment::walk_type_refusal`), so none of this module's `admits()`
//! calls (`fill_slots`'s field check) ever receive a `Population` pair; only an
//! evaluator's top-level parameter-admission loop needs the FSL FR-089-AC-5
//! compensation, since `Population<T>[N]` is reachable there directly as a bare
//! parameter type.

use crate::native_funding::{FundedStop, FundingFailure, NativeFunding};

use alloc::borrow::{Cow, ToOwned};
use alloc::boxed::Box;
#[cfg(test)]
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use filament_exact::accounting_v2::{
    Cursor, EventDescriptor, EventKind, GrantRequest, SizeIncrement,
};
use filament_exact::{
    compare_shifted, Charge, ChargePoint, CheckedInvariantCause, ComparisonOperator, Decimal,
    DecimalOperation, DecimalType, IllTyped, IllTypedCause, Integer, LimitKind, Meter, Outcome,
    Presence, Quantity, Rational, Refusal, UnitId,
};
use filament_exact::{from_admitted_slots, FieldValue, Value, ValueType};

use crate::accounting::{self, GrantStop};
use crate::enumeration::EnumMemberIndex;
#[cfg(test)]
use crate::quantity::convert_quantity;
use crate::quantity::{ConvertedValue, QuantityTarget, UnitScope, UnitTable};
use crate::stop::{outcome_from_stop, outcome_into_stop, Stop};
use core::alloc::Layout;
use core::fmt;
use filament_exact::CollectionKind;
use filament_exact::EffectiveId;
use filament_exact::EnumShape;
use filament_exact::IdentityCopyError;
use filament_exact::NodeKey;
use filament_exact::{Identifier, UnionMember, UnionValue, VariantId};
use ix_trace_rs::implements;

use crate::supplied_membership::{
    InvalidMembershipCause, MembershipLocus, MembershipPart, MembershipPathArena,
    SuppliedAdmissionError, SuppliedMembershipBudget,
};

mod admitted;
pub(crate) use admitted::materialize_admitted;
pub use admitted::{
    AdmittedEqualityDecision, EqualityDecisionDescriptor, EqualityEnumDeclarationDescriptor,
    EqualityEnumMemberDescriptor, EqualityUnitDescriptor, EqualityUnitEdgeDescriptor,
    EqualityUnitForm,
};

mod membership;
mod structural_accounting;
pub use structural_accounting::{StructuralCheckpoint, StructuralVisit};

/// One object-type field's identity: the object type that declares it and
/// its declared name (QSpec FR-151 field redefinition names its target this way).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FieldRef {
    /// The declaring object type's effective identity.
    pub owner: EffectiveId,
    /// The field's declared name.
    pub name: String,
}

#[cfg(test)]
mod storage_reservation_tests {
    use super::*;
    use core::cell::Cell;
    use ix_trace_rs::trace;

    struct DenyFirstElement {
        seen: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyFirstElement {
        fn permit(&self, request: StorageRequest) -> bool {
            if request.unit() == StorageUnit::AdditionalElements {
                self.seen.set(Some(request));
                false
            } else {
                true
            }
        }
    }

    /// Trace: FR-108-AC-1, FR-108-AC-3
    #[trace("TC-907", "FR-108-AC-1", "FR-108-AC-3")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies a checked declaration key without minting one in production"
    )]
    #[test]
    fn registry_denial_retains_reservation_and_retry_admits() {
        let declarations = || {
            [CompositeDeclaration::new(
                crate::test_identity::node(1),
                "R",
                CompositeShape::Tuple(Vec::new()),
            )]
        };
        let deny = DenyFirstElement {
            seen: Cell::new(None),
        };
        let denied = TypeEnvironment::bounded_with_reservations(
            declarations(),
            [],
            TypeEnvironmentLimits::default(),
            None,
            &deny,
        );
        let request = deny.seen.get().expect("registry made a reservation");
        assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
        assert_eq!(
            request,
            StorageRequest::new(1, StorageUnit::AdditionalElements)
        );
        let admitted = TypeEnvironment::new(declarations(), []).expect("retry admits");
        assert_eq!(admitted.composites().count(), 1);
    }

    /// Trace: FR-113-AC-16
    #[trace("TC-912", "FR-113-AC-16")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies a checked declaration key without minting one in production"
    )]
    #[test]
    fn owning_admission_requests_work_before_native_charge_and_preserves_denials() {
        #[derive(Debug, Eq, PartialEq)]
        struct CallerDenied(&'static str);

        let declaration = || {
            CompositeDeclaration::new(
                union_key(1),
                "Tree",
                CompositeShape::Union(vec![UnionMemberDeclaration::resolved(
                    Identifier::new("End").unwrap(),
                    vec![],
                )]),
            )
        };
        let mut calls = Vec::new();
        let admitted = TypeEnvironment::bounded_with_work(
            [declaration()],
            [],
            TypeEnvironmentLimits::default(),
            |units| {
                calls.push(units);
                Ok::<_, CallerDenied>(())
            },
        )
        .expect("permitted admission completes");
        assert!(!calls.is_empty());
        assert_eq!(
            u64::try_from(calls.iter().sum::<usize>()).expect("fixture charges fit u64"),
            admitted.spent()
        );

        let mut denied_calls = 0;
        let denied = TypeEnvironment::bounded_with_work(
            [declaration()],
            [],
            TypeEnvironmentLimits::default(),
            |_| {
                denied_calls += 1;
                if denied_calls == 1 {
                    Ok(())
                } else {
                    Err(CallerDenied("stop"))
                }
            },
        );
        assert_eq!(
            denied,
            Err(AdmissionWorkError::Caller(CallerDenied("stop")))
        );
        assert_eq!(denied_calls, 2);

        let mut native_limit_calls = 0;
        let native_limit = TypeEnvironment::bounded_with_work(
            [declaration()],
            [],
            TypeEnvironmentLimits {
                work_units: 0,
                ..TypeEnvironmentLimits::default()
            },
            |_| {
                native_limit_calls += 1;
                Ok::<_, CallerDenied>(())
            },
        );
        assert!(matches!(
            native_limit,
            Err(AdmissionWorkError::Environment(EnvironmentFailure::Limit(limit)))
                if limit.kind() == EnvironmentLimitKind::WorkUnits
        ));
        assert_eq!(native_limit_calls, 0);
    }

    /// Trace: FR-108-AC-2
    #[trace("TC-907", "FR-108-AC-2", "TC-929", "FR-132-AC-3")]
    #[test]
    fn size_overflow_is_distinct_from_allocator_denial() {
        let mut values: Vec<u8> = Vec::new();
        let failure = reserve_elements(&mut values, usize::MAX, &GlobalReservations)
            .expect_err("overflow cannot reach the allocator");
        assert_eq!(
            failure,
            StorageFailure::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements,
            ))
        );
        assert_eq!(
            TypeCheckError::from(failure),
            TypeCheckError::Capacity(StorageRequest::new(
                usize::MAX,
                StorageUnit::AdditionalElements
            ),)
        );
    }

    struct DenyBytes {
        seen: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyBytes {
        fn permit(&self, request: StorageRequest) -> bool {
            if request.unit() == StorageUnit::Bytes {
                self.seen.set(Some(request));
                false
            } else {
                true
            }
        }
    }

    struct DenyByteAmount {
        amount: usize,
        seen: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyByteAmount {
        fn permit(&self, request: StorageRequest) -> bool {
            if request.unit() == StorageUnit::Bytes && request.amount() == self.amount {
                self.seen.set(Some(request));
                false
            } else {
                true
            }
        }
    }

    struct NthByteRequest {
        deny_at: Option<usize>,
        count: Cell<usize>,
        denied: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for NthByteRequest {
        fn permit(&self, request: StorageRequest) -> bool {
            if request.unit() == StorageUnit::Bytes {
                let count = self.count.get() + 1;
                self.count.set(count);
                if self.deny_at == Some(count) {
                    self.denied.set(Some(request));
                    return false;
                }
            }
            true
        }
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "structural fixtures retain supplied identities; this is not FR441 minting"
    )]
    fn union_key(byte: u8) -> NodeKey {
        crate::test_identity::node(u64::from(byte))
    }

    fn union_topology() -> CompositeDeclaration {
        CompositeDeclaration::new(
            union_key(1),
            "Tree",
            CompositeShape::Union(vec![
                UnionMemberDeclaration::resolved(Identifier::new("End").unwrap(), vec![]),
                UnionMemberDeclaration::resolved(
                    Identifier::new("Next").unwrap(),
                    vec![ValueType::option(ValueType::Composite(union_key(1)))],
                ),
            ]),
        )
    }

    fn union_bindings() -> Vec<UnionMember> {
        vec![
            UnionMember::from_admitted(union_key(40), "End").expect("fixture union member"),
            UnionMember::from_admitted(union_key(40), "Next").expect("fixture union member"),
        ]
    }

    struct DenyUnionPhase {
        selected: StoragePhase,
        phase: Cell<Option<StoragePhase>>,
        next: usize,
        calls: Cell<usize>,
        denied: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyUnionPhase {
        fn phase(&self, phase: StoragePhase) {
            self.phase.set(Some(phase));
        }

        fn permit(&self, request: StorageRequest) -> bool {
            if self.phase.get() == Some(self.selected) {
                let call = self.calls.get() + 1;
                self.calls.set(call);
                if call == self.next {
                    self.denied.set(Some(request));
                    return false;
                }
            }
            true
        }
    }

    /// Trace: FR-108-AC-1, FR-108-AC-3, FR-115-AC-3
    #[trace("TC-907", "TC-915", "FR-108-AC-1", "FR-108-AC-3", "FR-115-AC-3")]
    #[test]
    fn union_topology_storage_denial_and_retry_use_the_production_boundary() {
        for selected in [
            StoragePhase::Registry,
            StoragePhase::MemberTypes,
            StoragePhase::Traversal,
        ] {
            let denial = DenyUnionPhase {
                selected,
                phase: Cell::new(None),
                next: 1,
                calls: Cell::new(0),
                denied: Cell::new(None),
            };
            let result = TypeEnvironment::bounded_with_reservations(
                [union_topology()],
                [],
                TypeEnvironmentLimits::default(),
                None,
                &denial,
            );
            let requested = denial
                .denied
                .get()
                .expect("selected Union boundary reached");
            assert_eq!(
                requested,
                StorageRequest::new(1, StorageUnit::AdditionalElements)
            );
            assert_eq!(result, Err(EnvironmentFailure::Allocation(requested)));
            let retry = TypeEnvironment::new([union_topology()], [])
                .expect("same input admits after denial");
            assert_eq!(retry.union_key(union_key(1)), None);
            assert_eq!(retry.union_handle(union_key(40)), None);
        }
    }

    /// Trace: FR-108-AC-3, FR-115-AC-2, FR-115-AC-3
    #[trace("TC-907", "TC-915", "FR-108-AC-3", "FR-115-AC-2", "FR-115-AC-3")]
    #[test]
    fn each_union_seal_destination_denies_before_any_binding_is_published() {
        for (next, expected_amount) in [(1, 2), (2, 1), (3, 1)] {
            let mut environment = TypeEnvironment::new([union_topology()], []).unwrap();
            let before = environment.clone();
            let denial = DenyUnionPhase {
                selected: StoragePhase::KeyJoin,
                phase: Cell::new(None),
                next,
                calls: Cell::new(0),
                denied: Cell::new(None),
            };
            let result = environment.seal_union_with_reservations(
                union_key(1),
                union_key(40),
                union_bindings(),
                &denial,
            );
            let requested = denial
                .denied
                .get()
                .expect("selected join reservation reached");
            assert_eq!(
                requested,
                StorageRequest::new(expected_amount, StorageUnit::AdditionalElements)
            );
            assert_eq!(result, Err(EnvironmentFailure::Allocation(requested)));
            assert_eq!(environment, before);
            assert_eq!(environment.union_key(union_key(1)), None);
            assert_eq!(environment.union_handle(union_key(40)), None);
            let CompositeShape::Union(members) =
                environment.composite(union_key(1)).unwrap().shape()
            else {
                panic!("resolved Union descriptor retained");
            };
            assert!(members.iter().all(|member| member.member().is_none()));
            environment
                .seal_union_verified(union_key(1), union_key(40), union_bindings())
                .unwrap();
            let mut fresh = before;
            fresh
                .seal_union_verified(union_key(1), union_key(40), union_bindings())
                .unwrap();
            assert_eq!(environment, fresh);
            assert_eq!(environment.union_key(union_key(1)), Some(union_key(40)));
            assert_eq!(environment.union_handle(union_key(40)), Some(union_key(1)));
        }
    }

    /// Trace: FR-108-AC-1, FR-108-AC-4, FR-115-AC-3
    #[trace("TC-907", "TC-915", "FR-108-AC-1", "FR-108-AC-4", "FR-115-AC-3")]
    #[test]
    fn union_binding_validation_byte_failure_retains_its_native_request() {
        let mut environment = TypeEnvironment::new([union_topology()], []).unwrap();
        let before = environment.clone();
        let denial = DenyBytes {
            seen: Cell::new(None),
        };
        let bad = || {
            vec![UnionMember::from_admitted(union_key(40), "End").expect("fixture union member")]
        };
        assert_eq!(
            environment.seal_union_with_reservations(union_key(1), union_key(40), bad(), &denial,),
            Err(EnvironmentFailure::Allocation(StorageRequest::new(
                4,
                StorageUnit::Bytes
            )))
        );
        assert_eq!(
            denial.seen.get(),
            Some(StorageRequest::new(4, StorageUnit::Bytes))
        );
        assert_eq!(environment, before);
        assert_eq!(
            environment.seal_union_verified(union_key(1), union_key(40), bad()),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: "Tree".into(),
                cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
            }))
        );
        assert_eq!(environment, before);
    }

    /// Trace: FR-108-AC-1, FR-108-AC-2, FR-108-AC-4
    #[trace("TC-907", "FR-108-AC-1", "FR-108-AC-2", "FR-108-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked declaration keys without minting them in production"
    )]
    #[test]
    fn admission_byte_denial_preserves_request_and_invalid_declaration_classification() {
        let declarations = || {
            [
                CompositeDeclaration::new(
                    crate::test_identity::node(1),
                    "first",
                    CompositeShape::Tuple(vec![]),
                ),
                CompositeDeclaration::new(
                    crate::test_identity::node(1),
                    "second",
                    CompositeShape::Tuple(vec![]),
                ),
            ]
        };
        let deny = DenyByteAmount {
            amount: 6,
            seen: Cell::new(None),
        };
        assert_eq!(
            TypeEnvironment::bounded_with_reservations(
                declarations(),
                [],
                TypeEnvironmentLimits::default(),
                None,
                &deny,
            ),
            Err(EnvironmentFailure::Allocation(StorageRequest::new(
                6,
                StorageUnit::Bytes,
            )))
        );
        assert_eq!(
            deny.seen.get(),
            Some(StorageRequest::new(6, StorageUnit::Bytes))
        );
        assert_eq!(
            TypeEnvironment::new(declarations(), []),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: "second".into(),
                cause: DeclarationCause::DuplicateKey,
            }))
        );
    }

    /// Trace: FR-391-AC-4, FR-108-AC-5, FR-115-AC-3.
    #[trace("TC-907", "TC-915", "FR-391-AC-4", "FR-108-AC-5", "FR-115-AC-3")]
    #[test]
    fn structural_copy_requests_keep_byte_units_and_seal_is_atomic_on_denial() {
        let key = union_key(1);
        let denial = DenyBytes {
            seen: Cell::new(None),
        };
        let shared = try_clone_node(&key, &denial).expect("immutable NodeKey clone");
        assert_eq!(shared, key);
        assert!(
            denial.seen.get().is_none(),
            "Arc clone allocates no storage"
        );

        let effective = crate::test_identity::effective(1);
        let denial = DenyBytes {
            seen: Cell::new(None),
        };
        let denied = try_clone_effective(&effective, &denial);
        let request = denial.seen.get().expect("effective copy requested bytes");
        assert!(request.amount() > 0);
        assert_eq!(request.unit(), StorageUnit::Bytes);
        assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));

        let requested = 17;
        let bytes = StorageRequest::new(requested, StorageUnit::Bytes);
        assert_eq!(
            identity_copy_failure(IdentityCopyError::Policy(StorageFailure::Capacity(bytes))),
            EnvironmentFailure::Capacity(bytes)
        );
        assert_eq!(
            identity_copy_failure(IdentityCopyError::Allocation { requested }),
            EnvironmentFailure::Allocation(bytes)
        );
        assert_eq!(
            identity_copy_failure(IdentityCopyError::Capacity { requested }),
            EnvironmentFailure::Capacity(bytes)
        );

        let mut environment = TypeEnvironment::new([union_topology()], []).unwrap();
        let before = environment.clone();
        let denial = DenyBytes {
            seen: Cell::new(None),
        };
        let denied = environment.seal_union_with_reservations(
            union_key(1),
            union_key(40),
            union_bindings(),
            &denial,
        );
        let request = denial.seen.get().expect("seal copied a structural key");
        assert!(request.amount() > 0);
        assert_eq!(request.unit(), StorageUnit::Bytes);
        assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
        assert_eq!(environment, before);

        let count = NthByteRequest {
            deny_at: None,
            count: Cell::new(0),
            denied: Cell::new(None),
        };
        let mut admitted = before.clone();
        admitted
            .seal_union_with_reservations(union_key(1), union_key(40), union_bindings(), &count)
            .expect("same seal admits when reservations succeed");
        assert!(count.count.get() > 1);

        let last = NthByteRequest {
            deny_at: Some(count.count.get()),
            count: Cell::new(0),
            denied: Cell::new(None),
        };
        let mut environment = before.clone();
        let denied = environment.seal_union_with_reservations(
            union_key(1),
            union_key(40),
            union_bindings(),
            &last,
        );
        let request = last.denied.get().expect("last structural copy was reached");
        assert_eq!(request.unit(), StorageUnit::Bytes);
        assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
        assert_eq!(environment, before);
    }

    /// Trace: FR-108-AC-4
    #[trace("TC-907", "FR-108-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies a checked identity without minting it in production"
    )]
    #[test]
    fn cancellation_keeps_the_work_limit_classification() {
        let cancel = filament_exact::Cancel::new();
        cancel.cancel(filament_exact::CancelCause::Requested);
        let denied = TypeEnvironment::bounded_with_cancel(
            [],
            [ObjectTypeDeclaration::new(
                crate::test_identity::effective(8),
                "O",
                vec![FieldDeclaration::new(
                    "field",
                    ValueType::Boolean,
                    Presence::Required,
                )],
            )],
            TypeEnvironmentLimits::default(),
            &cancel,
        );
        let Err(EnvironmentFailure::Limit(limit)) = denied else {
            panic!("cancelled admission must keep the work-limit classification");
        };
        assert_eq!(limit.kind(), EnvironmentLimitKind::WorkUnits);
        assert_eq!(limit.configured_bound(), DEFAULT_WORK_UNITS);
        assert_eq!(limit.actual(), 1);
        assert_eq!(
            cancel.tripped(),
            Some(filament_exact::CancelCause::Requested)
        );
    }

    /// Trace: FR-108-AC-4
    #[trace("TC-907", "FR-108-AC-4")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies a checked type identity without minting one in production"
    )]
    #[test]
    fn admission_work_units_admits_at_n_and_reports_n_at_n_minus_one() {
        let key = crate::test_identity::effective(9);
        let declarations = || {
            [ObjectTypeDeclaration::new(
                key.clone(),
                "O",
                vec![FieldDeclaration::new(
                    "field",
                    ValueType::Boolean,
                    Presence::Required,
                )],
            )]
        };
        let limits = |work_units| TypeEnvironmentLimits {
            work_units,
            ..TypeEnvironmentLimits::default()
        };
        let admitted = TypeEnvironment::bounded([], declarations(), limits(2))
            .expect("one field costs exactly two admission work units");
        assert!(admitted.attribute(key.clone(), "field").is_some());
        let Err(EnvironmentFailure::Limit(limit)) =
            TypeEnvironment::bounded([], declarations(), limits(1))
        else {
            panic!("one fewer work unit must stop public admission");
        };
        assert_eq!(limit.kind(), EnvironmentLimitKind::WorkUnits);
        assert_eq!(limit.configured_bound(), 1);
        assert_eq!(limit.actual(), 2);
    }

    /// Trace: FR-108-AC-3, FR-108-AC-5
    #[trace("TC-907", "FR-108-AC-3", "FR-108-AC-5")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked type identities without minting them in production"
    )]
    #[test]
    fn inherited_attribute_view_resolves_the_original_field() {
        let a = crate::test_identity::effective(1);
        let b = crate::test_identity::effective(2);
        let parent = ObjectTypeDeclaration::new(
            a.clone(),
            "A",
            vec![FieldDeclaration::new(
                "x",
                ValueType::Integer,
                Presence::Required,
            )],
        );
        let child =
            ObjectTypeDeclaration::new(b.clone(), "B", vec![]).with_supertypes(vec![a.clone()]);
        let environment = TypeEnvironment::new([], [child, parent]).expect("inheritance admits");
        let attributes = environment
            .attributes(b.clone())
            .expect("child has admitted type");
        assert_eq!(attributes.len(), 1);
        let inherited = attributes.iter().next().expect("one inherited attribute");
        assert_eq!(inherited.owner(), a.clone());
        assert_eq!(inherited.field().name(), "x");
        assert!(inherited.stands_for(&FieldRef::new(a.clone(), "x")));
        assert_eq!(
            environment
                .attribute(b.clone(), "x")
                .expect("name lookup")
                .identity(),
            FieldRef::new(a.clone(), "x")
        );
    }

    /// Trace: FR-108-AC-3, FR-108-AC-5
    #[trace("TC-907", "FR-108-AC-3", "FR-108-AC-5")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked declaration identities without minting them in production"
    )]
    #[test]
    fn registry_order_and_inherited_slot_order_survive_reversed_inputs() {
        let record = crate::test_identity::node(1);
        let tuple = crate::test_identity::node(2);
        let parent = crate::test_identity::effective(1);
        let child = crate::test_identity::effective(2);
        let environment = TypeEnvironment::new(
            [
                CompositeDeclaration::new(tuple.clone(), "T", CompositeShape::Tuple(vec![])),
                CompositeDeclaration::new(record.clone(), "R", CompositeShape::Record(vec![])),
            ],
            [
                ObjectTypeDeclaration::new(
                    child.clone(),
                    "Child",
                    vec![FieldDeclaration::new(
                        "own",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                )
                .with_supertypes(vec![parent.clone()]),
                ObjectTypeDeclaration::new(
                    parent.clone(),
                    "Parent",
                    vec![FieldDeclaration::new(
                        "inherited",
                        ValueType::Boolean,
                        Presence::Required,
                    )],
                ),
            ],
        )
        .expect("reversed declarations admit");
        assert_eq!(
            environment
                .composites()
                .map(CompositeDeclaration::key)
                .collect::<Vec<_>>(),
            vec![record.clone(), tuple.clone()]
        );
        assert_eq!(
            environment
                .object_types()
                .map(ObjectTypeDeclaration::key)
                .collect::<Vec<_>>(),
            vec![parent.clone(), child.clone()]
        );
        let slots = environment.attributes(child.clone()).expect("child admits");
        assert_eq!(
            slots
                .iter()
                .map(|slot| (slot.owner(), slot.field().name()))
                .collect::<Vec<_>>(),
            vec![(child.clone(), "own"), (parent.clone(), "inherited")]
        );
        assert!(environment
            .attribute(child.clone(), "inherited")
            .expect("inherited link resolves")
            .stands_for(&FieldRef::new(parent.clone(), "inherited")));
    }

    struct DenyPhase {
        target: StoragePhase,
        current: Cell<Option<StoragePhase>>,
        denied: Cell<Option<StorageRequest>>,
    }

    impl ReservationPolicy for DenyPhase {
        fn phase(&self, phase: StoragePhase) {
            self.current.set(Some(phase));
        }

        fn permit(&self, request: StorageRequest) -> bool {
            if self.current.get() == Some(self.target) && self.denied.get().is_none() {
                self.denied.set(Some(request));
                false
            } else {
                true
            }
        }
    }

    /// Trace: FR-108-AC-1, FR-108-AC-3, FR-108-AC-5
    #[trace("TC-907", "FR-108-AC-1", "FR-108-AC-3", "FR-108-AC-5")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked identities without minting them in production"
    )]
    #[test]
    fn denial_at_each_admission_phase_is_atomic_and_retryable() {
        let declarations = || {
            (
                [
                    CompositeDeclaration::new(
                        crate::test_identity::node(3),
                        "R",
                        CompositeShape::Record(vec![FieldDeclaration::new(
                            "field",
                            ValueType::Integer,
                            Presence::Required,
                        )]),
                    ),
                    CompositeDeclaration::new(
                        crate::test_identity::node(4),
                        "T",
                        CompositeShape::Tuple(vec![ValueType::Boolean]),
                    ),
                ],
                [ObjectTypeDeclaration::new(
                    crate::test_identity::effective(5),
                    "O",
                    vec![FieldDeclaration::new(
                        "x",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                )],
            )
        };
        let (composites, objects) = declarations();
        let expected = TypeEnvironment::new(composites, objects).expect("fixture admits");
        for target in [
            StoragePhase::Registry,
            StoragePhase::MemberTypes,
            StoragePhase::Traversal,
            StoragePhase::Ancestors,
            StoragePhase::FieldIndex,
            StoragePhase::Sealing,
            StoragePhase::KeyJoin,
        ] {
            let policy = DenyPhase {
                target,
                current: Cell::new(None),
                denied: Cell::new(None),
            };
            let (composites, objects) = declarations();
            let denied = TypeEnvironment::bounded_with_reservations(
                composites,
                objects,
                TypeEnvironmentLimits::default(),
                None,
                &policy,
            );
            let request = policy.denied.get().expect("phase reached a reservation");
            assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
            let (composites, objects) = declarations();
            let retried = TypeEnvironment::new(composites, objects).expect("retry admits");
            assert_eq!(retried, expected);
            let field = FieldRef::new(crate::test_identity::effective(5), "x");
            assert!(retried
                .attribute(field.owner.clone(), &field.name)
                .expect("retry restores the member link")
                .stands_for(&field));
        }
    }
}

impl FieldRef {
    /// The field `name` declared by the object type `owner`.
    pub fn new(owner: EffectiveId, name: impl Into<String>) -> Self {
        Self {
            owner,
            name: name.into(),
        }
    }
}

/// A declaration-owned named field; its identity is (declaration key, name).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldDeclaration {
    name: String,
    value_type: ValueType,
    presence: Presence,
    /// The inherited field this one redefines (QSpec FR-151
    /// `filament.model.normalize.redefine/v1`), if any. Only an object-type
    /// field may carry one.
    redefines: Option<FieldRef>,
}

impl AsRef<FieldDeclaration> for FieldDeclaration {
    fn as_ref(&self) -> &FieldDeclaration {
        self
    }
}

impl FieldDeclaration {
    /// The field `name: value_type` or `name: value_type?`.
    pub fn new(name: impl Into<String>, value_type: ValueType, presence: Presence) -> Self {
        Self {
            name: name.into(),
            value_type,
            presence,
            redefines: None,
        }
    }

    /// This field, redefining the inherited field `target` (QSpec FR-151): the
    /// producer copies the domain package's own `redefines` link, which
    /// phase-4 normalization has already checked. In every object type that
    /// inherits both, `target` is hidden and this field takes its one slot.
    #[must_use]
    pub fn with_redefines(mut self, target: FieldRef) -> Self {
        self.redefines = Some(target);
        self
    }

    /// The inherited field this one redefines, if any.
    pub fn redefines(&self) -> Option<&FieldRef> {
        self.redefines.as_ref()
    }

    /// The field identifier.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared value type.
    pub fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// Whether the field was declared with `?`.
    pub fn presence(&self) -> Presence {
        self.presence
    }
}

/// A deferred member expression evaluated on the original caller's cursor.
pub type Deferred<'a> = Box<dyn FnOnce(&mut Cursor<'_>) -> Result<Outcome<Value>, GrantStop> + 'a>;

/// A runtime construction boundary, in declared slot order. A caller binds
/// each boundary to its authenticated checked locus and static continuation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompositeCheckpoint {
    /// The owner is about to consume this supplied slot.
    Slot(usize),
    /// The checked expression in this position is about to execute.
    Member(usize),
    /// A reached member's nested structural check or its fixed continuation.
    Membership {
        /// The declared member position.
        slot: usize,
        /// The membership walk's actual event or static continuation.
        checkpoint: StructuralCheckpoint,
    },
    /// The completed composite's full result-retention gate.
    Retention,
    /// The caller's next continuation, including final settlement.
    Continue,
}

/// A construction input or accounting failure, before a retained value is
/// exposed. Ordinary language outcomes remain in the successful return arm.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CompositeEvaluationError {
    /// The declaration or supplied fields/positions did not admit construction.
    #[error(transparent)]
    Construction(#[from] ConstructionRefusal),
    /// The caller's original accounting stream stopped.
    #[error(transparent)]
    Accounting(#[from] GrantStop),
    /// Membership could not be decided because its native environment stopped.
    #[error("composite member admission stopped: {0:?}")]
    Environment(EnvironmentFailure),
}

impl From<StorageFailure> for CompositeEvaluationError {
    fn from(failure: StorageFailure) -> Self {
        Self::Construction(ConstructionRefusal {
            component: Component::Value,
            cause: failure.into(),
        })
    }
}

impl From<FundingFailure<GrantStop>> for CompositeEvaluationError {
    fn from(failure: FundingFailure<GrantStop>) -> Self {
        match failure {
            FundingFailure::Caller(stop) => Self::Accounting(stop),
            FundingFailure::Storage(failure) => failure.into(),
        }
    }
}

impl From<SlotFundingRefusal<GrantStop>> for CompositeEvaluationError {
    fn from(failure: SlotFundingRefusal<GrantStop>) -> Self {
        match failure {
            SlotFundingRefusal::Funding(failure) => failure.into(),
            SlotFundingRefusal::Invalid(refusal) => Self::Construction(refusal),
        }
    }
}

fn composite_descriptor(
    describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    checkpoint: CompositeCheckpoint,
    ordinal: u64,
) -> EventDescriptor {
    let mut descriptor = describe(checkpoint, ordinal);
    descriptor.stream_ordinal = ordinal;
    match checkpoint {
        CompositeCheckpoint::Slot(_) => {
            descriptor.kind = EventKind::StructuralVisit;
            descriptor.phase_block = None;
        }
        CompositeCheckpoint::Retention => {
            descriptor.kind = EventKind::ResultRetention;
            descriptor.phase_block = None;
        }
        CompositeCheckpoint::Member(_)
        | CompositeCheckpoint::Membership { .. }
        | CompositeCheckpoint::Continue => {}
    }
    descriptor
}

#[implements("FR-113-AC-19")]
fn visit_composite_slot(
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    slot: usize,
    next: CompositeCheckpoint,
) -> Result<(), GrantStop> {
    let ordinal = cursor.pending().stream_ordinal;
    let next_ordinal = accounting::next_ordinal(cursor)?;
    accounting::grant(
        cursor,
        GrantRequest {
            event: composite_descriptor(describe, CompositeCheckpoint::Slot(slot), ordinal),
            next_pending: composite_descriptor(describe, next, next_ordinal),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    )
}

fn add_composite_occurrence(total: &mut Option<u64>, value: &Value) {
    *total = total.and_then(|count| count.checked_add(value.occ().to_u64()?));
}

#[implements("FR-113-AC-19")]
fn retain_composite_occurrences(
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    occurrences: Option<u64>,
) -> Result<(), GrantStop> {
    let ordinal = cursor.pending().stream_ordinal;
    let next_ordinal = accounting::next_ordinal(cursor)?;
    let event = composite_descriptor(describe, CompositeCheckpoint::Retention, ordinal);
    let occurrences = occurrences.ok_or_else(|| GrantStop::AmountOverflow {
        event: event.clone(),
        pending: cursor.pending().clone(),
        paid: cursor.snapshot(),
    })?;
    accounting::grant(
        cursor,
        GrantRequest {
            event,
            next_pending: composite_descriptor(
                describe,
                CompositeCheckpoint::Continue,
                next_ordinal,
            ),
            work: 0,
            results: occurrences,
            projection: 0,
            sizes: vec![SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: occurrences,
            }],
        },
    )
}

fn materialized_composite(
    result: Result<Value, filament_exact::ValueFundingError<GrantStop>>,
) -> Result<Outcome<Value>, CompositeEvaluationError> {
    result
        .map(Outcome::Completed)
        .map_err(|failure| match failure {
            filament_exact::ValueFundingError::Policy(stop) => stop.into(),
            filament_exact::ValueFundingError::Capacity { requested } => ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::StorageCapacity(StorageRequest::new(
                    requested,
                    StorageUnit::Bytes,
                )),
            }
            .into(),
            filament_exact::ValueFundingError::Allocation { requested } => ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::StorageDenied(StorageRequest::new(
                    requested,
                    StorageUnit::Bytes,
                )),
            }
            .into(),
        })
}

/// A record field in a record value expression. Omitting a `?` field
/// constructs `absent`.
pub enum FieldExpression<'a> {
    /// `f: e`.
    Evaluate(Deferred<'a>),
    /// `f: null`.
    Null,
}

impl fmt::Debug for FieldExpression<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evaluate(_) => formatter.write_str("Evaluate(..)"),
            Self::Null => formatter.write_str("Null"),
        }
    }
}

/// Where a construction refusal originates.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Component {
    /// The composite value as a whole (its declaration or arity).
    Value,
    /// A named record field or object attribute.
    Field(String),
    /// A zero-based tuple position.
    Position(usize),
    /// A zero-based collection occurrence in source order.
    Element(usize),
    /// An option payload.
    Payload,
}

/// Why a construction is `refused { code: ill_typed }`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConstructionCause {
    /// The declaration is not a record or tuple of the environment, or has
    /// the other shape.
    UnknownDeclaration,
    /// A required field is omitted.
    MissingField,
    /// A supplied field is not declared.
    UndeclaredField,
    /// A field is supplied twice.
    DuplicateField,
    /// `null` is supplied for a required field.
    NullForRequiredField,
    /// A tuple call has another argument count than its declared arity.
    WrongArity {
        /// Declared arity.
        declared: usize,
        /// Supplied arguments.
        supplied: usize,
    },
    /// A value that is not a member of the declared type.
    TypeMismatch,
    /// A representable admission worklist reservation was denied, so
    /// membership was not decided.
    StorageDenied(StorageRequest),
    /// Admission worklist size arithmetic overflowed, so membership was not
    /// decided.
    StorageCapacity(StorageRequest),
}

impl From<StorageFailure> for ConstructionCause {
    fn from(failure: StorageFailure) -> Self {
        match failure {
            StorageFailure::Allocation(request) => Self::StorageDenied(request),
            StorageFailure::Capacity(request) => Self::StorageCapacity(request),
        }
    }
}
/// A typed construction refusal at its originating component.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("construction refused at {component:?}: {cause:?}")]
pub struct ConstructionRefusal {
    /// The originating component.
    pub component: Component,
    /// The typed cause.
    pub cause: ConstructionCause,
}

impl ConstructionRefusal {
    /// The `refused { code }` spelling.
    pub const CODE: &'static str = IllTyped::CODE;
}

/// Refuse construction of `component` with `cause`.
fn refuse<T>(component: Component, cause: ConstructionCause) -> Result<T, ConstructionRefusal> {
    Err(ConstructionRefusal { component, cause })
}

pub(crate) enum SlotFundingRefusal<E> {
    Funding(FundingFailure<E>),
    Invalid(ConstructionRefusal),
}

impl<E> From<FundingFailure<E>> for SlotFundingRefusal<E> {
    #[implements("FR-106-AC-17")]
    fn from(failure: FundingFailure<E>) -> Self {
        Self::Funding(failure)
    }
}

impl<E> From<SuppliedAdmissionError<InvalidMembershipCause>> for SlotFundingRefusal<E> {
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn from(failure: SuppliedAdmissionError<InvalidMembershipCause>) -> Self {
        match failure {
            SuppliedAdmissionError::Invalid { .. } => Self::Invalid(ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TypeMismatch,
            }),
            SuppliedAdmissionError::Allocation { request, .. } => {
                Self::Funding(StorageFailure::Allocation(request).into())
            }
            SuppliedAdmissionError::Capacity { request, .. } => {
                Self::Funding(StorageFailure::Capacity(request).into())
            }
            SuppliedAdmissionError::Limit { .. }
            | SuppliedAdmissionError::Cancelled { .. }
            | SuppliedAdmissionError::UnsupportedHelper { .. } => {
                // The closure's callback returns its own typed funding error;
                // it never constructs a supplied-admission budget stop.
                unreachable!("closure membership has no supplied-admission budget")
            }
        }
    }
}

#[implements("FR-106-AC-16")]
fn slot_storage_refusal(failure: FundingFailure<core::convert::Infallible>) -> ConstructionRefusal {
    match failure {
        FundingFailure::Caller(never) => match never {},
        FundingFailure::Storage(failure) => ConstructionRefusal {
            component: Component::Value,
            cause: failure.into(),
        },
    }
}

#[implements("FR-106-AC-16")]
fn legacy_slot_refusal(
    failure: SlotFundingRefusal<core::convert::Infallible>,
) -> ConstructionRefusal {
    match failure {
        SlotFundingRefusal::Funding(failure) => slot_storage_refusal(failure),
        SlotFundingRefusal::Invalid(refusal) => refusal,
    }
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn field_refusal<E>(
    field: &str,
    cause: ConstructionCause,
    funding: &NativeFunding<'_, E>,
) -> Result<SlotFundingRefusal<E>, FundingFailure<E>> {
    funding.work(1)?;
    Ok(SlotFundingRefusal::Invalid(ConstructionRefusal {
        component: Component::Field(funding.text(field)?),
        cause,
    }))
}

/// Index the original supplied fields before any expression executes. The
/// caller's native callback admits each reached lookup and refusal payload.
#[implements("FR-106-AC-16", "FR-106-AC-17", "FR-113-AC-19")]
fn match_names_with_funding<'n, F: AsRef<FieldDeclaration>, T, E>(
    declared: &[F],
    supplied: Vec<(&'n str, T)>,
    funding: &NativeFunding<'_, E>,
) -> Result<OrderedIndex<&'n str, T>, SlotFundingRefusal<E>> {
    let mut by_name = OrderedIndex::default();
    funding.work(1)?;
    let mut supplied = supplied.into_iter();
    loop {
        funding.work(1)?;
        let Some((name, entry)) = supplied.next() else {
            break;
        };
        let mut known = false;
        funding.work(1)?;
        let mut declared = declared.iter();
        loop {
            funding.work(1)?;
            let Some(field) = declared.next() else { break };
            if funding.compare(field.as_ref().name.as_str(), name)?.is_eq() {
                known = true;
                break;
            }
        }
        if !known {
            return Err(field_refusal(
                name,
                ConstructionCause::UndeclaredField,
                funding,
            )?);
        }
        if funding.insert(&mut by_name, name, entry)?.is_some() {
            return Err(field_refusal(
                name,
                ConstructionCause::DuplicateField,
                funding,
            )?);
        }
    }
    Ok(by_name)
}

/// Declaration-ordered slots of a record or object from supplied fields. An
/// object's `declared` is its type's effective attribute set
/// ([`TypeEnvironment::attributes`]), so an inherited field has a slot. A
/// present value must be admitted by its field's type under `types`'
/// conformance ([`TypeEnvironment::admits`]).
#[implements("FR-106-AC-16", "FR-106-AC-17")]
pub fn fill_slots<F: AsRef<FieldDeclaration>, D: Clone + IntoIterator<Item = F>>(
    types: &TypeEnvironment,
    declared: D,
    supplied: Vec<(&str, FieldValue)>,
) -> Result<Box<[FieldValue]>, ConstructionRefusal> {
    let mut permit = |_| Ok::<_, core::convert::Infallible>(());
    let funding = NativeFunding::legacy(&mut permit);
    let mut fields = Vec::new();
    for field in declared {
        funding
            .push_with_retention(&mut fields, field, filament_exact::ValueRetention::Temporary)
            .map_err(slot_storage_refusal)?;
    }
    fill_slots_with_funding(types, &fields, supplied, &funding)
        .map(Vec::into_boxed_slice)
        .map_err(legacy_slot_refusal)
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
pub(crate) fn fill_slots_with_funding<F: AsRef<FieldDeclaration>, E>(
    types: &TypeEnvironment,
    declared: &[F],
    supplied: Vec<(&str, FieldValue)>,
    funding: &NativeFunding<'_, E>,
) -> Result<Vec<FieldValue>, SlotFundingRefusal<E>> {
    let mut by_name = match_names_with_funding(declared, supplied, funding)?;
    let mut slots = funding.vector(declared.len())?;
    funding.work(1)?;
    let mut declared = declared.iter();
    loop {
        funding.work(1)?;
        let Some(field) = declared.next() else { break };
        let field = field.as_ref();
        let slot = by_name
            .remove_with_comparison(
                &field.name.as_str(),
                &mut |amount| funding.work(amount),
                &mut |left, right| funding.compare(left, right),
            )?
            .unwrap_or(FieldValue::Absent);
        match (&slot, field.presence) {
            (FieldValue::Absent, Presence::Required) => {
                return Err(field_refusal(
                    &field.name,
                    ConstructionCause::MissingField,
                    funding,
                )?)
            }
            (FieldValue::Null, Presence::Required) => {
                return Err(field_refusal(
                    &field.name,
                    ConstructionCause::NullForRequiredField,
                    funding,
                )?)
            }
            (FieldValue::Present(value), _) => {
                match types.admits_for_closure(&field.value_type, value, funding) {
                    Ok(()) => {}
                    Err(SlotFundingRefusal::Invalid(refusal)) => {
                        return Err(field_refusal(&field.name, refusal.cause, funding)?);
                    }
                    Err(SlotFundingRefusal::Funding(FundingFailure::Storage(failure)))
                        if funding.attribute_storage_refusals() =>
                    {
                        return Err(field_refusal(&field.name, failure.into(), funding)?);
                    }
                    Err(failure) => return Err(failure),
                }
            }
            (FieldValue::Absent | FieldValue::Null, _) => {}
        }
        funding.push(&mut slots, slot)?;
    }
    Ok(slots)
}

/// Build a composite value of `declaration` from already name-checked
/// slots, through the kernel's trusted
/// [`from_admitted_slots`](filament_exact::from_admitted_slots) bypass: this
/// module's `TypeEnvironment` construction methods have already checked
/// every slot against its own declared shape, so no second, kernel-side
/// check is needed (and the kernel's own checked `record`/`tuple` are not
/// reachable here, since they take `MemberId`-keyed declarations this
/// module does not have -- see the module doc comment).
fn composite(declaration: NodeKey, slots: Box<[FieldValue]>) -> Value {
    from_admitted_slots(declaration, slots)
}

/// One resolved union member's topology, optionally sealed to a verified identity.
/// Names and position types are available before canonical declaration lowering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnionMemberDeclaration {
    identity: UnionMemberIdentity,
    positions: Vec<ValueType>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum UnionMemberIdentity {
    Resolved(Identifier),
    Verified(UnionMember),
}

impl UnionMemberDeclaration {
    /// Resolve an authored member without granting runtime value admission.
    pub fn resolved(identifier: Identifier, positions: Vec<ValueType>) -> Self {
        Self {
            identity: UnionMemberIdentity::Resolved(identifier),
            positions,
        }
    }

    /// Retain an already verified declaration/key/identifier triple and its
    /// declared payload types for a final-keyed checked-package declaration.
    /// Environment admission checks ownership, completeness and duplicates.
    pub fn from_verified(member: UnionMember, positions: Vec<ValueType>) -> Self {
        Self {
            identity: UnionMemberIdentity::Verified(member),
            positions,
        }
    }

    /// The exact authored identifier, available before member-key verification.
    pub fn identifier(&self) -> &str {
        match &self.identity {
            UnionMemberIdentity::Resolved(identifier) => identifier.as_str(),
            UnionMemberIdentity::Verified(member) => member.identifier(),
        }
    }

    /// The authoritative binding, absent until the entire union is sealed.
    pub fn member(&self) -> Option<&UnionMember> {
        match &self.identity {
            UnionMemberIdentity::Resolved(_) => None,
            UnionMemberIdentity::Verified(member) => Some(member),
        }
    }

    /// Payload types in declared position order, empty for a nullary member.
    pub fn positions(&self) -> &[ValueType] {
        &self.positions
    }
}

/// The shape of a composite declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompositeShape {
    /// A record with fields in declaration order.
    Record(Vec<FieldDeclaration>),
    /// A tuple of exactly these position types.
    Tuple(Vec<ValueType>),
    /// Resolved union members in declaration order, with optional verified bindings.
    Union(Vec<UnionMemberDeclaration>),
}

/// A record, tuple or union declaration with its producer-assigned node key and
/// optional direct composite supertypes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositeDeclaration {
    key: NodeKey,
    name: String,
    shape: CompositeShape,
    /// Direct composite supertypes, kept in producer order.
    supertypes: Vec<NodeKey>,
}

impl CompositeDeclaration {
    /// The declaration `name` with node key `key`.
    pub fn new(key: NodeKey, name: impl Into<String>, shape: CompositeShape) -> Self {
        Self {
            key,
            name: name.into(),
            shape,
            supertypes: Vec::new(),
        }
    }

    /// Declares the direct composite supertypes of this record or tuple.
    /// Each key must identify another admitted composite declaration.
    pub fn with_supertypes(mut self, supertypes: Vec<NodeKey>) -> Self {
        self.supertypes = supertypes;
        self
    }

    /// The declaration node key.
    pub fn key(&self) -> NodeKey {
        self.key.clone()
    }

    /// The declaration node key by reference.
    #[implements("FR-113-AC-18")]
    fn key_ref(&self) -> &NodeKey {
        &self.key
    }

    /// The declared name, used only to name refusals.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared shape.
    pub fn shape(&self) -> &CompositeShape {
        &self.shape
    }

    /// The directly declared composite supertypes, in declaration order.
    pub fn supertypes(&self) -> &[NodeKey] {
        &self.supertypes
    }
}

/// A model object type exported by a bound model, with its attributes. It is
/// keyed by its effective-declaration identity, the identity a
/// `Reference<T>` value's type component carries (QSpec FR-143), which `model`
/// computes over the domain package's effective view -- never a checked
/// node id.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectTypeDeclaration {
    key: EffectiveId,
    name: String,
    attributes: Vec<FieldDeclaration>,
    /// Every directly declared supertype (QSpec FR-151/FR-152/FR-153
    /// generalization), empty unless [`Self::with_supertypes`] sets it.
    supertypes: Vec<EffectiveId>,
}

impl ObjectTypeDeclaration {
    /// The object type `name` with declaration identity `key`, declaring no
    /// supertype. See [`Self::with_supertypes`] to declare them.
    pub fn new(
        key: EffectiveId,
        name: impl Into<String>,
        attributes: Vec<FieldDeclaration>,
    ) -> Self {
        Self {
            key,
            name: name.into(),
            attributes,
            supertypes: Vec::new(),
        }
    }

    /// Declares this object type's own direct supertypes: every key
    /// [`TypeEnvironment::new`] admits here must itself name a declared
    /// object type, and the whole supertypes graph must be acyclic. Consumes
    /// and returns `self` so every existing [`Self::new`] call site is
    /// unaffected.
    #[must_use]
    pub fn with_supertypes(mut self, supertypes: Vec<EffectiveId>) -> Self {
        self.supertypes = supertypes;
        self
    }

    /// The object type's effective-declaration identity.
    pub fn key(&self) -> EffectiveId {
        self.key.clone()
    }

    /// Borrow this object's effective-declaration identity without cloning it.
    #[implements("FR-113-AC-17")]
    pub fn key_ref(&self) -> &EffectiveId {
        &self.key
    }

    /// The declared name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The attributes this type itself declares, in declaration order. The
    /// type's full attribute set, inherited fields included, is
    /// [`TypeEnvironment::attributes`].
    pub fn attributes(&self) -> &[FieldDeclaration] {
        &self.attributes
    }

    /// Every directly declared supertype, in declaration order.
    pub fn supertypes(&self) -> &[EffectiveId] {
        &self.supertypes
    }
}

/// One attribute of an object type's effective attribute set: a field the
/// type declares or inherits and that no other field of the set redefines.
/// It is one storage slot of every object of that type.
///
/// A borrowed view of a stored attribute. The declaration is owned once by
/// the environment and is never cloned while admission flattens inheritance.
#[derive(Clone, Copy, Debug)]
pub struct EffectiveAttribute<'a> {
    environment: &'a TypeEnvironment,
    slot: &'a AttributeSlot,
    field: &'a FieldDeclaration,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AttributeSlot {
    owner: EffectiveId,
    /// Position in the owner's declared attributes.
    field_index: usize,
    /// Every field this slot stands for, as positions in [`FieldTable`].
    members: Vec<usize>,
    /// This field's own position in the admission's [`FieldTable`].
    identity: usize,
}

struct EffectiveStorage {
    index: OrderedIndex<EffectiveId, Vec<usize>>,
    slots: Vec<AttributeSlot>,
}

/// Model-assembly admission awaiting the caller's completed conformance verdict.
/// Dropping this value abandons admission. Only [`Self::complete`] can produce
/// a public environment; its declaration and attribute storage stays private.
pub struct PendingTypeEnvironment<'a> {
    environment: TypeEnvironment,
    storage: EffectiveStorage,
    budget: WorkBudget<'a>,
    needs_widening_check: bool,
}

/// One field declared directly by an object type while model admission is pending.
pub struct PendingDeclaredField<'a> {
    /// The actual declaration identity.
    pub field: FieldRef,
    /// Its declared value type.
    pub value_type: &'a ValueType,
    /// Its declared presence.
    pub presence: Presence,
}

/// A source-backed projection through one immediate parent while admission is pending.
pub struct PendingParentField<'a, S, O> {
    /// The field selected from the immediate parent's effective view.
    pub field: FieldRef,
    /// That parent's declared value type.
    pub value_type: &'a ValueType,
    /// That parent's declared presence.
    pub presence: Presence,
    /// The caller's original child source occurrence.
    pub source: S,
    /// The caller's original observation identity.
    pub observation: O,
}

/// Why a pending immediate-parent field projection cannot be used.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PendingFieldFailure {
    /// The child names no admitted model object type.
    UnknownChild(EffectiveId),
    /// The declaration owner names no admitted model object type.
    UnknownObjectType(EffectiveId),
    /// The selected parent is not an immediate parent of the child.
    NotImmediateParent {
        /// The child whose direct supertype was requested.
        child: EffectiveId,
        /// The requested parent.
        parent: EffectiveId,
    },
    /// The parent has no field with that name.
    UnknownField,
    /// The selected immediate parent's private lineage contains no such target.
    UnknownTarget(FieldRef),
    /// More than one parent slot stands for the target.
    AmbiguousTarget(FieldRef),
    /// The pending admission's original work or cancellation limit was reached.
    Limit(EnvironmentLimit),
    /// A reservation needed to preserve the actual field identity failed.
    Storage(EnvironmentFailure),
}

impl PendingTypeEnvironment<'_> {
    /// Work units spent by structural admission and restricted pending reads.
    pub fn spent(&self) -> u64 {
        self.budget.spent
    }

    /// The admitted composite declaration, without effective attributes.
    pub fn composite(
        &mut self,
        key: NodeKey,
    ) -> Result<Option<&CompositeDeclaration>, PendingFieldFailure> {
        self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
        Ok(self.environment.composites.get(&key))
    }

    /// Admitted composite declarations in key order.
    pub fn composites(
        &mut self,
    ) -> Result<impl Iterator<Item = &CompositeDeclaration>, PendingFieldFailure> {
        self.budget
            .charge(self.environment.composites.len().saturating_add(1))
            .map_err(PendingFieldFailure::Limit)?;
        Ok(self.environment.composites.values())
    }

    /// The admitted object declaration, without a completed attribute view.
    pub fn object_type(
        &mut self,
        key: EffectiveId,
    ) -> Result<Option<&ObjectTypeDeclaration>, PendingFieldFailure> {
        self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
        Ok(self.environment.object_types.get(&key))
    }

    /// Admitted object declarations in key order.
    pub fn object_types(
        &mut self,
    ) -> Result<impl Iterator<Item = &ObjectTypeDeclaration>, PendingFieldFailure> {
        self.budget
            .charge(self.environment.object_types.len().saturating_add(1))
            .map_err(PendingFieldFailure::Limit)?;
        Ok(self.environment.object_types.values())
    }

    /// Whether the admitted ancestry makes `sub` a subtype of `sup`.
    pub fn conforms(
        &mut self,
        sub: EffectiveId,
        sup: EffectiveId,
    ) -> Result<bool, PendingFieldFailure> {
        self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
        Ok(self.environment.conforms(sub, sup))
    }

    /// Read only a field declared directly by `owner`. Inherited and
    /// effective attribute lookup remains unavailable while pending.
    pub fn declared_field(
        &mut self,
        owner: EffectiveId,
        name: &str,
    ) -> Result<PendingDeclaredField<'_>, PendingFieldFailure> {
        self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
        let declaration = self
            .environment
            .object_types
            .get(&owner)
            .ok_or(PendingFieldFailure::UnknownObjectType(owner.clone()))?;
        let mut found = None;
        for field in &declaration.attributes {
            self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
            if field.name() == name {
                found = Some(field);
                break;
            }
        }
        let field = found.ok_or(PendingFieldFailure::UnknownField)?;
        Ok(PendingDeclaredField {
            field: FieldRef {
                owner,
                name: try_clone_str(field.name(), &GlobalReservations)
                    .map_err(PendingFieldFailure::Storage)?,
            },
            value_type: field.value_type(),
            presence: field.presence(),
        })
    }

    /// Read one source-backed redefined field through an immediate parent. The source
    /// occurrence and observation are returned unchanged to the caller's
    /// checked-fact graph; no completed environment or fact is created here.
    pub fn parent_field<S, O>(
        &mut self,
        child: EffectiveId,
        parent: EffectiveId,
        target: &FieldRef,
        source: S,
        observation: O,
    ) -> Result<PendingParentField<'_, S, O>, PendingFieldFailure> {
        self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
        let child_type = self
            .environment
            .object_types
            .get(&child)
            .ok_or(PendingFieldFailure::UnknownChild(child.clone()))?;
        let mut direct_parent = false;
        for supertype in &child_type.supertypes {
            self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
            if *supertype == parent {
                direct_parent = true;
                break;
            }
        }
        if !direct_parent {
            return Err(PendingFieldFailure::NotImmediateParent { child, parent });
        }
        let unknown = || {
            try_clone_field_ref(target, &GlobalReservations)
                .map(PendingFieldFailure::UnknownTarget)
                .map_err(PendingFieldFailure::Storage)
        };
        let mut target_position = None;
        for (position, (owner, field_index)) in self.environment.field_keys.iter().enumerate() {
            self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
            if *owner == target.owner
                && self
                    .environment
                    .object_types
                    .get(owner)
                    .and_then(|declaration| declaration.attributes.get(*field_index))
                    .is_some_and(|field| field.name() == target.name)
            {
                target_position = Some(position);
                break;
            }
        }
        let Some(target_position) = target_position else {
            return Err(unknown()?);
        };
        let slots = self
            .storage
            .index
            .get(&parent)
            .ok_or(PendingFieldFailure::NotImmediateParent { child, parent })?;
        let mut selected = None;
        for &index in slots {
            self.budget.charge(1).map_err(PendingFieldFailure::Limit)?;
            let Some(slot) = self.storage.slots.get(index) else {
                continue;
            };
            self.budget
                .charge(slot.members.len())
                .map_err(PendingFieldFailure::Limit)?;
            if slot.members.binary_search(&target_position).is_err() {
                continue;
            }
            if selected.is_some() {
                return Err(PendingFieldFailure::AmbiguousTarget(
                    try_clone_field_ref(target, &GlobalReservations)
                        .map_err(PendingFieldFailure::Storage)?,
                ));
            }
            let Some(declaration) = self.environment.object_types.get(&slot.owner) else {
                continue;
            };
            let Some(field) = declaration.attributes.get(slot.field_index) else {
                continue;
            };
            selected = Some((slot.owner.clone(), field));
        }
        let Some((owner, field)) = selected else {
            return Err(unknown()?);
        };
        let identity = FieldRef {
            owner,
            name: try_clone_str(field.name(), &GlobalReservations)
                .map_err(PendingFieldFailure::Storage)?,
        };
        Ok(PendingParentField {
            field: identity,
            value_type: field.value_type(),
            presence: field.presence(),
            source,
            observation,
        })
    }

    /// Complete FSV's value-type safety and storage checks after the caller's
    /// conformance verdict. An error consumes the pending admission, so no
    /// partially admitted environment can escape.
    pub fn complete(self) -> Admission<TypeEnvironment> {
        self.complete_with_reservations(&GlobalReservations)
    }

    fn complete_with_reservations<R: ReservationPolicy>(
        mut self,
        reserve: &R,
    ) -> Admission<TypeEnvironment> {
        // The same cancel handle remains live across the pending interval.
        if self.needs_widening_check {
            self.budget.charge(0).map_err(EnvironmentFailure::Limit)?;
        } else {
            reserve.phase(StoragePhase::KeyJoin);
        }
        let table = FieldTable::new(&self.environment.object_types, reserve)?;
        if self.needs_widening_check {
            for (owner, indices) in &self.storage.index {
                let Some(declaration) = self.environment.object_types.get(owner) else {
                    continue;
                };
                for &index in indices {
                    if let Some(widened) =
                        self.environment
                            .widened(index, &self.storage.slots, &table, reserve)?
                    {
                        return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                            declaration: try_clone_str(declaration.name(), reserve)?,
                            cause: DeclarationCause::RedefinitionWidens(widened),
                        }));
                    }
                }
            }
        }
        self.environment.effective = self.storage.index;
        self.environment.attribute_slots = self.storage.slots;
        self.environment.admission_work_units = self.budget.spent;
        Ok(self.environment)
    }
}

impl<'a> EffectiveAttribute<'a> {
    /// The object type that declares this field.
    pub fn owner(&self) -> EffectiveId {
        self.slot.owner.clone()
    }

    /// The field's declaration.
    pub fn field(&self) -> &'a FieldDeclaration {
        self.field
    }

    /// This field's own identity.
    pub fn identity(&self) -> FieldRef {
        FieldRef::new(self.slot.owner.clone(), self.field.name())
    }

    /// Whether this slot holds `field`: `field` is this attribute, or a field
    /// it redefines or hides.
    pub fn stands_for(&self, field: &FieldRef) -> bool {
        self.environment
            .field_position(field)
            .is_some_and(|position| self.slot.members.binary_search(&position).is_ok())
    }
}

impl AsRef<FieldDeclaration> for EffectiveAttribute<'_> {
    fn as_ref(&self) -> &FieldDeclaration {
        self.field
    }
}

/// One object type's effective attributes in slot order.
#[derive(Clone, Copy)]
pub struct AttributeSet<'a> {
    environment: &'a TypeEnvironment,
    slots: &'a [usize],
}

impl<'a> AttributeSet<'a> {
    /// The number of storage slots.
    pub fn len(self) -> usize {
        self.slots.len()
    }

    /// Whether the object type has no attributes.
    pub fn is_empty(self) -> bool {
        self.slots.is_empty()
    }

    /// Iterate attributes in their declared slot order.
    pub fn iter(self) -> AttributeIter<'a> {
        AttributeIter {
            environment: self.environment,
            slots: self.slots.iter(),
        }
    }
}

/// Iterator over one effective attribute set.
#[derive(Clone)]
pub struct AttributeIter<'a> {
    environment: &'a TypeEnvironment,
    slots: core::slice::Iter<'a, usize>,
}

impl<'a> Iterator for AttributeIter<'a> {
    type Item = EffectiveAttribute<'a>;

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn next(&mut self) -> Option<Self::Item> {
        match self.next_with_work(&mut || Ok::<_, core::convert::Infallible>(())) {
            Ok(attribute) => attribute,
            Err(never) => match never {},
        }
    }
}

impl<'a> AttributeIter<'a> {
    #[implements("FR-106-AC-17")]
    pub(crate) fn next_with_work<E>(
        &mut self,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<EffectiveAttribute<'a>>, E> {
        self.next_with_comparison(before, &mut |left, right| Ok(left.cmp(right)))
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn next_with_comparison<E>(
        &mut self,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<EffectiveAttribute<'a>>, E> {
        loop {
            before()?;
            let Some(index) = self.slots.next() else {
                return Ok(None);
            };
            if let Some(attribute) = self
                .environment
                .attribute_view_with_comparison(*index, before, compare)?
            {
                return Ok(Some(attribute));
            }
        }
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn next_with_funding<E>(
        &mut self,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Option<EffectiveAttribute<'a>>, FundingFailure<E>> {
        self.next_with_comparison(&mut || funding.work(1), &mut |left, right| {
            funding.compare(left, right)
        })
    }
}

impl<'a> IntoIterator for AttributeSet<'a> {
    type Item = EffectiveAttribute<'a>;
    type IntoIter = AttributeIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The FSL NFR-012 default `ancestor_steps` ceiling, in `supertypes` edges,
/// which [`TypeEnvironment::new`] admits under. It equals the model's own
/// `ModelNormalizationLimits` and `PopulationAdmissionLimits` defaults.
pub const DEFAULT_ANCESTOR_STEPS: u64 = 16_777_216;

/// The FSL NFR-012 default admission `work_units` budget, the same value as the
/// model's own `ModelNormalizationLimits::work_units` and
/// `PopulationAdmissionLimits::work_units` defaults.
pub const DEFAULT_WORK_UNITS: u64 = 16_777_216;

/// The ceilings [`TypeEnvironment::bounded`] admits object types and
/// composites under.
/// Every member is a real limit; zero is never "unlimited".
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TypeEnvironmentLimits {
    /// FSL FR-082's `ancestor_steps`: the most distinct `supertypes` edges one
    /// object-type or composite conformance walk may follow, an edge count
    /// over the walk's closure and never a chain depth.
    pub ancestor_steps: u64,
    /// Cumulative work units admission may spend building the object/composite
    /// ancestor closure and flattening every object type's attributes. One unit is
    /// one ancestor or attribute copied into a type's set, or one field a
    /// lineage names. Running out is an
    /// [`EnvironmentLimitKind::WorkUnits`] limit.
    pub work_units: u64,
}

impl Default for TypeEnvironmentLimits {
    fn default() -> Self {
        Self {
            ancestor_steps: DEFAULT_ANCESTOR_STEPS,
            work_units: DEFAULT_WORK_UNITS,
        }
    }
}

/// The admission work meter: charges fail once `limit` units are spent.
struct WorkBudget<'a> {
    spent: u64,
    limit: u64,
    cancel: Option<filament_exact::Cancel>,
    before_work: Option<&'a mut dyn FnMut(usize) -> bool>,
}

impl WorkBudget<'_> {
    fn new<'a>(limit: u64, cancel: Option<&filament_exact::Cancel>) -> WorkBudget<'a> {
        WorkBudget {
            spent: 0,
            limit,
            cancel: cancel.cloned(),
            before_work: None,
        }
    }

    fn with_before_work<'a>(
        limit: u64,
        cancel: Option<&filament_exact::Cancel>,
        before_work: &'a mut dyn FnMut(usize) -> bool,
    ) -> WorkBudget<'a> {
        WorkBudget {
            spent: 0,
            limit,
            cancel: cancel.cloned(),
            before_work: Some(before_work),
        }
    }

    /// Charge `units`, or the [`EnvironmentLimitKind::WorkUnits`] limit (FSL FR-082)
    /// once the budget would be passed, naming the cumulative total the
    /// refused charge would have reached.
    #[implements("FR-113-AC-16")]
    fn charge(&mut self, units: usize) -> Result<(), EnvironmentLimit> {
        let requested = units;
        let units = u64::try_from(units).unwrap_or(u64::MAX);
        // A cancelled handle (FSL FR-276) denies the charge as an exhausted
        // budget does; the caller that owns the handle reports the
        // cancellation.
        let cancelled = self
            .cancel
            .as_ref()
            .is_some_and(filament_exact::Cancel::poll);
        match self.spent.checked_add(units) {
            Some(spent) if spent <= self.limit && !cancelled => {
                if self
                    .before_work
                    .as_mut()
                    .is_some_and(|before_work| !before_work(requested))
                {
                    return Err(EnvironmentLimit::new(
                        EnvironmentLimitKind::WorkUnits,
                        self.limit,
                        u128::from(spent),
                    ));
                }
                self.spent = spent;
                Ok(())
            }
            _ => Err(EnvironmentLimit::new(
                EnvironmentLimitKind::WorkUnits,
                self.limit,
                u128::from(self.spent) + u128::from(units),
            )),
        }
    }
}

/// Why admitting one declaration stopped: a refusal of the input, or a
/// reached ceiling, which names no declaration.
enum Stopped {
    Refused(DeclarationCause),
    Limit(EnvironmentLimit),
    Storage(EnvironmentFailure),
}

impl From<DeclarationCause> for Stopped {
    fn from(cause: DeclarationCause) -> Self {
        Self::Refused(cause)
    }
}

impl From<EnvironmentLimit> for Stopped {
    fn from(limit: EnvironmentLimit) -> Self {
        Self::Limit(limit)
    }
}

impl From<EnvironmentFailure> for Stopped {
    fn from(failure: EnvironmentFailure) -> Self {
        Self::Storage(failure)
    }
}

impl From<StorageFailure> for Stopped {
    fn from(failure: StorageFailure) -> Self {
        Self::from(EnvironmentFailure::from(failure))
    }
}

impl Stopped {
    /// This stop as the admission's stage failure, a refusal naming
    /// `declaration`.
    fn at<R: ReservationPolicy>(
        self,
        declaration: &str,
        reserve: &R,
    ) -> Admission<EnvironmentFailure> {
        match self {
            Self::Refused(cause) => Ok(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: try_clone_str(declaration, reserve)?,
                cause,
            })),
            Self::Limit(limit) => Ok(EnvironmentFailure::Limit(limit)),
            Self::Storage(failure) => Ok(failure),
        }
    }
}

/// Which [`TypeEnvironmentLimits`] ceiling admission reached.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EnvironmentLimitKind {
    /// `ancestor_steps`: one object type's or composite's conformance walk
    /// would follow more distinct `supertypes` edges than the ceiling (FSL FR-082).
    AncestorSteps,
    /// `work_units`: the admission's cumulative object/composite
    /// ancestor-closure and flattening work.
    WorkUnits,
}

/// A [`TypeEnvironmentLimits`] ceiling reached during admission: which one,
/// its configured bound, and the counter the refused step would have
/// reached. It is wider than the bound because a cumulative total of two
/// `u64` counters can exceed `u64::MAX`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct EnvironmentLimit {
    kind: EnvironmentLimitKind,
    configured_bound: u64,
    actual: u128,
}

impl EnvironmentLimit {
    /// The `kind` ceiling, configured at `configured_bound`, where the
    /// admission's counter reached `actual`.
    pub const fn new(kind: EnvironmentLimitKind, configured_bound: u64, actual: u128) -> Self {
        Self {
            kind,
            configured_bound,
            actual,
        }
    }

    /// The ceiling that was reached.
    pub const fn kind(&self) -> EnvironmentLimitKind {
        self.kind
    }

    /// The ceiling's configured bound.
    pub const fn configured_bound(&self) -> u64 {
        self.configured_bound
    }

    /// The value the refused step would have taken the counter to.
    pub const fn actual(&self) -> u128 {
        self.actual
    }
}

/// Native unit of a type-environment storage reservation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageUnit {
    /// Additional collection elements.
    AdditionalElements,
    /// Bytes.
    Bytes,
}

/// The exact amount submitted at a storage reservation boundary.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StorageRequest {
    amount: usize,
    unit: StorageUnit,
}

impl StorageRequest {
    /// Make a request in its native unit.
    pub const fn new(amount: usize, unit: StorageUnit) -> Self {
        Self { amount, unit }
    }

    /// The amount submitted to the reservation.
    pub const fn amount(self) -> usize {
        self.amount
    }

    /// The request's native unit.
    pub const fn unit(self) -> StorageUnit {
        self.unit
    }
}

/// Failure of an external type check, without retained traversal state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypeCheckError {
    /// The type is semantically ineligible.
    Refused(IllTyped),
    /// An allocator denied this representable reservation.
    Allocation(StorageRequest),
    /// Reservation sizing overflowed.
    Capacity(StorageRequest),
}

impl From<StorageFailure> for TypeCheckError {
    fn from(failure: StorageFailure) -> Self {
        match failure {
            StorageFailure::Allocation(request) => Self::Allocation(request),
            StorageFailure::Capacity(request) => Self::Capacity(request),
        }
    }
}

// Borrow the unknown key until the caller chooses its diagnostic representation.
enum TypeRefusal<'a> {
    UnknownDeclaration(&'a NodeKey),
    Type(IllTypedCause),
}

impl TypeRefusal<'_> {
    fn cause(&self) -> IllTypedCause {
        match self {
            Self::UnknownDeclaration(_) => IllTypedCause::TypeMismatch,
            Self::Type(cause) => *cause,
        }
    }

    fn into_declaration<R: ReservationPolicy>(self, reserve: &R) -> Admission<DeclarationCause> {
        match self {
            Self::UnknownDeclaration(key) => Ok(DeclarationCause::UnknownDeclaration(
                try_clone_node(key, reserve)?,
            )),
            Self::Type(cause) => Ok(DeclarationCause::Type(cause)),
        }
    }
}

// Only storage behavior varies between the established infallible equality
// checker and fallible external checking/admission. Semantic decisions do not.
trait TypeWalkStorage<E> {
    fn reserve<T>(&self, values: &mut Vec<T>, additional: usize) -> Result<(), E>;

    fn push<T>(&self, values: &mut Vec<T>, value: T) -> Result<(), E> {
        self.reserve(values, 1)?;
        values.push(value);
        Ok(())
    }
}

struct FallibleTypeStorage<'a, R>(&'a R);

impl<R: ReservationPolicy, E: From<StorageFailure>> TypeWalkStorage<E>
    for FallibleTypeStorage<'_, R>
{
    fn reserve<T>(&self, values: &mut Vec<T>, additional: usize) -> Result<(), E> {
        reserve_elements(values, additional, self.0).map_err(E::from)
    }
}

struct EqualityTypeStorage;

impl TypeWalkStorage<core::convert::Infallible> for EqualityTypeStorage {
    fn reserve<T>(
        &self,
        values: &mut Vec<T>,
        additional: usize,
    ) -> Result<(), core::convert::Infallible> {
        values.reserve_exact(additional);
        Ok(())
    }
}

/// Test control for an actual type-environment storage reservation.
///
/// `AllocationDenied` and `CapacityExceeded` classify the measured request at
/// the reservation boundary; they do not construct an `EnvironmentFailure`
/// directly. Production constructors use the allocator without this control.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReservationDecision {
    /// Permit this measured reservation to reach the allocator.
    Permit,
    /// Report an allocator denial for this measured reservation.
    AllocationDenied,
    /// Report a capacity failure for this measured reservation.
    CapacityExceeded,
}

/// Why type-environment admission produced no environment (FSL FR-082,
/// FR-108). Storage failures carry no configured bound or declaration cause.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvironmentFailure {
    /// A ceiling was reached first.
    Limit(EnvironmentLimit),
    /// The declarations are refused.
    Refused(InvalidDeclaration),
    /// A representable reservation was denied.
    Allocation(StorageRequest),
    /// Reservation size arithmetic or representation overflowed.
    Capacity(StorageRequest),
}

/// Failure while admitting an owning environment with caller-funded work.
///
/// A caller denial retains its original typed error; native admission limits,
/// refusals and storage failures remain [`EnvironmentFailure`] values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionWorkError<E> {
    /// The caller denied the requested work.
    Caller(E),
    /// Native type-environment admission failed.
    Environment(EnvironmentFailure),
}

impl EnvironmentFailure {
    /// The refusal, or the unchanged non-refusal failure.
    pub fn into_refused(self) -> Result<InvalidDeclaration, Self> {
        match self {
            Self::Refused(invalid) => Ok(invalid),
            other => Err(other),
        }
    }
}

/// Injects denial at the same reservation boundary used in production.
pub(crate) trait ReservationPolicy {
    fn permit(&self, request: StorageRequest) -> bool;

    fn check_request(&self, request: StorageRequest) -> Result<(), StorageFailure> {
        if self.permit(request) {
            Ok(())
        } else {
            Err(StorageFailure::Allocation(request))
        }
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn check_reservation(
        &self,
        request: StorageRequest,
        _bytes: usize,
        _moved: usize,
    ) -> Result<(), StorageFailure> {
        self.check_request(request)
    }

    fn initialize(&self, _bytes: usize) -> Result<(), StorageFailure> {
        Ok(())
    }

    fn initialize_payload(
        &self,
        _retention: filament_exact::ValueRetention,
        bytes: usize,
    ) -> Result<(), StorageFailure> {
        self.initialize(bytes)
    }

    fn phase(&self, _phase: StoragePhase) {}
}

struct InjectedReservations<'a> {
    decide: &'a dyn Fn(StorageRequest) -> ReservationDecision,
}

impl ReservationPolicy for InjectedReservations<'_> {
    fn permit(&self, request: StorageRequest) -> bool {
        (self.decide)(request) == ReservationDecision::Permit
    }

    fn check_request(&self, request: StorageRequest) -> Result<(), StorageFailure> {
        match (self.decide)(request) {
            ReservationDecision::Permit => Ok(()),
            ReservationDecision::AllocationDenied => Err(StorageFailure::Allocation(request)),
            ReservationDecision::CapacityExceeded => Err(StorageFailure::Capacity(request)),
        }
    }
}

impl<F: Fn(StorageRequest) -> bool> ReservationPolicy for F {
    fn permit(&self, request: StorageRequest) -> bool {
        self(request)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StoragePhase {
    Registry,
    MemberTypes,
    Traversal,
    Ancestors,
    FieldIndex,
    Sealing,
    KeyJoin,
}

pub(crate) struct GlobalReservations;

impl ReservationPolicy for GlobalReservations {
    fn permit(&self, _request: StorageRequest) -> bool {
        true
    }
}

/// A reservation that produced no storage: the two classifications every
/// checked reservation distinguishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StorageFailure {
    /// A representable reservation was denied.
    Allocation(StorageRequest),
    /// Reservation size arithmetic or representation overflowed.
    Capacity(StorageRequest),
}

impl From<StorageFailure> for EnvironmentFailure {
    fn from(failure: StorageFailure) -> Self {
        match failure {
            StorageFailure::Allocation(request) => Self::Allocation(request),
            StorageFailure::Capacity(request) => Self::Capacity(request),
        }
    }
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
#[implements("FR-138-AC-6")]
pub(crate) fn reserve_elements<T, R: ReservationPolicy + ?Sized>(
    values: &mut Vec<T>,
    additional: usize,
    policy: &R,
) -> Result<(), StorageFailure> {
    let request = StorageRequest::new(additional, StorageUnit::AdditionalElements);
    let Some((additional, bytes)) =
        native_growth::<T>(values.len(), values.capacity(), additional, request)?
    else {
        return Ok(());
    };
    policy.check_reservation(request, bytes, values.len())?;
    values
        .try_reserve_exact(additional)
        .map_err(|_| StorageFailure::Allocation(request))
}

#[implements("FR-106-AC-17", "FR-137-AC-4", "FR-137-AC-6")]
pub(crate) fn native_growth<T>(
    length: usize,
    capacity: usize,
    additional: usize,
    request: StorageRequest,
) -> Result<Option<(usize, usize)>, StorageFailure> {
    let required = length
        .checked_add(additional)
        .ok_or(StorageFailure::Capacity(request))?;
    Layout::array::<T>(required).map_err(|_| StorageFailure::Capacity(request))?;
    if required <= capacity {
        return Ok(None);
    }
    let preferred = capacity.checked_mul(2).unwrap_or(required).max(required);
    let target = match Layout::array::<T>(preferred) {
        Ok(_) => preferred,
        Err(_) => required,
    };
    let bytes = Layout::array::<T>(target)
        .map_err(|_| StorageFailure::Capacity(request))?
        .size();
    Ok(Some((target - length, bytes)))
}

fn try_push<T, R: ReservationPolicy>(
    values: &mut Vec<T>,
    value: T,
    policy: &R,
) -> Result<(), StorageFailure> {
    reserve_elements(values, 1, policy)?;
    values.push(value);
    Ok(())
}

fn try_extend_clone<T: Clone, R: ReservationPolicy>(
    values: &mut Vec<T>,
    source: &[T],
    policy: &R,
) -> Admission<()> {
    reserve_elements(values, source.len(), policy)?;
    values.extend_from_slice(source);
    Ok(())
}

fn reserve_bytes<R: ReservationPolicy>(
    value: &mut String,
    additional: usize,
    policy: &R,
) -> Admission<()> {
    let request = StorageRequest::new(additional, StorageUnit::Bytes);
    let required = value
        .len()
        .checked_add(additional)
        .ok_or(EnvironmentFailure::Capacity(request))?;
    if required > isize::MAX as usize {
        return Err(EnvironmentFailure::Capacity(request));
    }
    if required <= value.capacity() {
        return Ok(());
    }
    policy
        .check_request(request)
        .map_err(EnvironmentFailure::from)?;
    value
        .try_reserve_exact(additional)
        .map_err(|_| EnvironmentFailure::Allocation(request))
}

fn try_clone_str<R: ReservationPolicy>(value: &str, policy: &R) -> Admission<String> {
    let mut owned = String::new();
    reserve_bytes(&mut owned, value.len(), policy)?;
    owned.push_str(value);
    Ok(owned)
}

fn identity_copy_failure(error: IdentityCopyError<StorageFailure>) -> EnvironmentFailure {
    match error {
        IdentityCopyError::Policy(failure) => failure.into(),
        IdentityCopyError::Allocation { requested } => {
            EnvironmentFailure::Allocation(StorageRequest::new(requested, StorageUnit::Bytes))
        }
        IdentityCopyError::Capacity { requested } => {
            EnvironmentFailure::Capacity(StorageRequest::new(requested, StorageUnit::Bytes))
        }
    }
}

fn try_clone_node<R: ReservationPolicy>(key: &NodeKey, _policy: &R) -> Admission<NodeKey> {
    // NodeKey is an immutable, Arc-backed structural identity. Its ordinary
    // clone only increments the shared owner count; deep-copying it here
    // repeatedly allocates the package, path, and copy-stack scratch for each
    // independent declaration root. Retain the identity without duplicating
    // its immutable structure.
    Ok(key.clone())
}

fn try_clone_effective<R: ReservationPolicy>(
    key: &EffectiveId,
    policy: &R,
) -> Admission<EffectiveId> {
    key.try_clone_with(&mut |requested| {
        policy.check_request(StorageRequest::new(requested, StorageUnit::Bytes))
    })
    .map_err(identity_copy_failure)
}

fn try_clone_variant<R: ReservationPolicy>(
    variant: &VariantId,
    policy: &R,
) -> Admission<VariantId> {
    let owner = try_clone_node(variant.owner(), policy)?;
    let case = try_clone_str(variant.case(), policy)?;
    Ok(VariantId::new(owner, case).expect("admitted variant case is nonempty"))
}

fn try_clone_field_ref<R: ReservationPolicy>(value: &FieldRef, policy: &R) -> Admission<FieldRef> {
    Ok(FieldRef {
        owner: try_clone_effective(&value.owner, policy)?,
        name: try_clone_str(&value.name, policy)?,
    })
}

/// Ordered index whose growth is reserved before it changes. It has the
/// same ascending iteration and binary-search lookup as the old tree index.
#[derive(Clone, Debug)]
pub(crate) struct OrderedIndex<K, V> {
    entries: Vec<(K, V)>,
}

impl<K: PartialEq, V: PartialEq> PartialEq for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        match self.same_with_comparison(
            other,
            &mut || Ok::<_, core::convert::Infallible>(()),
            &mut |a, b| Ok(a == b),
            &mut |a, b| Ok(a == b),
        ) {
            Ok(same) => same,
            Err(never) => match never {},
        }
    }
}
impl<K: Eq, V: Eq> Eq for OrderedIndex<K, V> {}

impl<K, V> OrderedIndex<K, V> {
    #[implements("FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn same_with_comparison<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut() -> Result<(), E>,
        same_key: &mut impl FnMut(&K, &K) -> Result<bool, E>,
        same_value: &mut impl FnMut(&V, &V) -> Result<bool, E>,
    ) -> Result<bool, E> {
        before()?;
        if self.entries.len() != other.entries.len() {
            return Ok(false);
        }
        for index in 0..self.entries.len() {
            before()?;
            let ((left_key, left_value), (right_key, right_value)) =
                (&self.entries[index], &other.entries[index]);
            if !same_key(left_key, right_key)? || !same_value(left_value, right_value)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl<K, V> Default for OrderedIndex<K, V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K: Ord, V> OrderedIndex<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.get_with_work(key, &mut no_work) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub(crate) fn get_with_work<Error>(
        &self,
        key: &K,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&V>, Error> {
        self.get_with_comparison(key, before_comparison, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn get_with_comparison<E>(
        &self,
        key: &K,
        before_comparison: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&V>, E> {
        let at = ordered_position(self.entries.len(), |index| {
            before_comparison()?;
            compare(&self.entries[index].0, key)
        })?;
        Ok(at
            .ok()
            .and_then(|at| self.entries.get(at))
            .map(|(_, value)| value))
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.entries
            .binary_search_by(|(item, _)| item.cmp(key))
            .ok()
            .and_then(|at| self.entries.get_mut(at))
            .map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn remove(&mut self, key: &K) -> Option<V> {
        match self.remove_with_work(key, &mut |_| Ok::<_, core::convert::Infallible>(())) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn remove_with_work<E>(
        &mut self,
        key: &K,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.remove_with_comparison(key, before_work, &mut |left, right| Ok(left.cmp(right)))
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn remove_with_comparison<E>(
        &mut self,
        key: &K,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<V>, E> {
        let at = ordered_position(self.entries.len(), |index| {
            before_work(1)?;
            compare(&self.entries[index].0, key)
        })?;
        match at {
            Ok(at) => {
                before_work(self.entries.len() - at)?;
                Ok(Some(self.entries.remove(at).1))
            }
            Err(_) => Ok(None),
        }
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    fn value_at(&self, position: usize) -> Option<&V> {
        self.entries.get(position).map(|(_, value)| value)
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(key, _)| key)
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub(crate) fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = (&K, &V)> + ExactSizeIterator + core::iter::FusedIterator + Clone
    {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.insert_ordinary(key, value, ExistingEntry::Replace)
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn insert_if_absent(&mut self, key: K, value: V) {
        self.insert_ordinary(key, value, ExistingEntry::Keep);
    }

    #[implements("FR-137-AC-6")]
    fn insert_ordinary(&mut self, key: K, value: V, occupied: ExistingEntry) -> Option<V> {
        crate::native_funding::permitting(|funding| {
            self.insert_with_policy(
                key,
                value,
                &mut |amount| funding.work(amount),
                &mut |left, right| Ok(left.cmp(right)),
                |entries| funding.reserve(entries, 1),
                occupied,
            )
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn try_copy_with<E>(
        &self,
        before_visit: &mut impl FnMut() -> Result<(), E>,
        copy: &mut impl FnMut(&K, &V) -> Result<(K, V), E>,
        storage: (
            impl FnOnce(&mut Vec<(K, V)>, usize) -> Result<(), E>,
            &mut impl FnMut(usize) -> Result<(), E>,
        ),
    ) -> Result<Self, E> {
        let (reserve, before_initialize) = storage;
        before_visit()?;
        let mut entries = Vec::new();
        reserve(&mut entries, self.entries.len())?;
        let mut source = self.entries.iter();
        loop {
            before_visit()?;
            let Some((key, value)) = source.next() else {
                break;
            };
            let entry = copy(key, value)?;
            before_initialize(core::mem::size_of::<(K, V)>())?;
            entries.push(entry);
        }
        Ok(Self { entries })
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn debug_as_map(&self) -> impl fmt::Debug + '_
    where
        K: fmt::Debug,
        V: fmt::Debug,
    {
        struct Map<'a, K, V>(&'a OrderedIndex<K, V>);
        impl<K: Ord + fmt::Debug, V: fmt::Debug> fmt::Debug for Map<'_, K, V> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.debug_map().entries(self.0.iter()).finish()
            }
        }
        Map(self)
    }

    pub(crate) fn try_insert<R: ReservationPolicy>(
        &mut self,
        key: K,
        value: V,
        reserve: &R,
    ) -> Result<Option<V>, StorageFailure> {
        self.insert_with(key, value, |entries| reserve_elements(entries, 1, reserve))
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn insert_with<E>(
        &mut self,
        key: K,
        value: V,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_work(key, value, &mut |_| Ok(()), reserve)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert_with_work<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_comparison(
            key,
            value,
            before_work,
            &mut |left, right| Ok(left.cmp(right)),
            reserve,
        )
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert_with_comparison<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_policy(
            key,
            value,
            before_work,
            compare,
            reserve,
            ExistingEntry::Replace,
        )
    }

    #[implements("FR-137-AC-6")]
    fn insert_with_policy<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        self.insert_controlled(
            key,
            value,
            before_work,
            compare,
            (reserve, &mut |_| Ok(())),
            occupied,
        )
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn insert_controlled<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        storage: (
            impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
            &mut impl FnMut(usize) -> Result<(), E>,
        ),
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        self.insert_candidate(
            (key, value),
            before_work,
            &mut |left, candidate| compare(left, &candidate.0),
            storage,
            |entry| Ok(entry),
            occupied,
        )
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_candidate<C, E>(
        &mut self,
        candidate: C,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &C) -> Result<core::cmp::Ordering, E>,
        storage: (
            impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
            &mut impl FnMut(usize) -> Result<(), E>,
        ),
        build: impl FnOnce(C) -> Result<(K, V), E>,
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        let (reserve, before_initialize) = storage;
        let append = match self.entries.last() {
            None => true,
            Some((last, _)) => {
                before_work(1)?;
                compare(last, &candidate)?.is_lt()
            }
        };
        if append {
            let entry = build(candidate)?;
            before_initialize(core::mem::size_of::<(K, V)>())?;
            reserve(&mut self.entries)?;
            self.entries.push(entry);
            return Ok(None);
        }
        let position = ordered_position(self.entries.len(), |index| {
            before_work(1)?;
            compare(&self.entries[index].0, &candidate)
        })?;
        let start = match position {
            Ok(at) => {
                if matches!(occupied, ExistingEntry::Replace) {
                    before_work(1)?;
                }
                let (_, value) = build(candidate)?;
                return Ok(match occupied {
                    ExistingEntry::Replace => {
                        Some(core::mem::replace(&mut self.entries[at].1, value))
                    }
                    ExistingEntry::Keep => None,
                });
            }
            Err(at) => at,
        };
        let entry = build(candidate)?;
        before_initialize(core::mem::size_of::<(K, V)>())?;
        reserve(&mut self.entries)?;
        before_work(self.entries.len() - start)?;
        self.entries.insert(start, entry);
        Ok(None)
    }
}

/// Search the same ascending, unique keys used by `OrderedIndex`, requesting
/// caller work immediately before each comparison.
#[implements("FR-106-AC-17", "FR-113-AC-16", "FR-113-AC-17")]
fn binary_search_with_work<Error>(
    len: usize,
    mut compare: impl FnMut(usize) -> core::cmp::Ordering,
    before_comparison: &mut impl FnMut() -> Result<(), Error>,
) -> Result<Option<usize>, Error> {
    ordered_position(len, |index| {
        before_comparison()?;
        Ok(compare(index))
    })
    .map(Result::ok)
}

// Both lookup and insertion use this one native index search. The original
// comparison owner can decline inside a variable-sized key before returning
// its ordering, without a second lookup or an owned key wrapper.
#[implements("FR-106-AC-17")]
#[implements("FR-138-AC-6")]
pub(crate) fn ordered_position<E>(
    len: usize,
    mut compare: impl FnMut(usize) -> Result<core::cmp::Ordering, E>,
) -> Result<Result<usize, usize>, E> {
    let mut start = 0;
    let mut end = len;
    while start < end {
        let middle = start + (end - start) / 2;
        match compare(middle)? {
            core::cmp::Ordering::Less => start = middle + 1,
            core::cmp::Ordering::Greater => end = middle,
            core::cmp::Ordering::Equal => return Ok(Ok(middle)),
        }
    }
    Ok(Err(start))
}

#[derive(Clone, Copy)]
pub(crate) enum ExistingEntry {
    Replace,
    Keep,
}

impl<K: Ord, V> FromIterator<(K, V)> for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut index = Self::default();
        for (key, value) in iter {
            index.insert(key, value);
        }
        index
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K, V> IntoIterator for OrderedIndex<K, V> {
    type Item = (K, V);
    type IntoIter = alloc::vec::IntoIter<(K, V)>;
    #[implements("FR-137-AC-6")]
    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl<K: core::hash::Hash, V: core::hash::Hash> core::hash::Hash for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.entries.hash(state);
    }
}

impl<'a, K: Ord, V> IntoIterator for &'a OrderedIndex<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = core::iter::Map<core::slice::Iter<'a, (K, V)>, fn(&(K, V)) -> (&K, &V)>;

    #[implements("FR-137-AC-6")]
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter().map(|(key, value)| (key, value))
    }
}

/// Type-environment admission's outcome (FSL FR-082).
pub type Admission<T> = Result<T, EnvironmentFailure>;

/// Why a declaration set is not admitted.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("declaration {declaration} refused: {cause:?}")]
pub struct InvalidDeclaration {
    /// The name of the declaration where the refusal originates.
    pub declaration: String,
    /// The typed cause.
    pub cause: DeclarationCause,
}

impl InvalidDeclaration {
    /// The `refused { code }` spelling.
    pub fn code(&self) -> &'static str {
        match self.cause {
            DeclarationCause::DuplicateKey
            | DeclarationCause::DuplicateMember(_)
            | DeclarationCause::UnknownDeclaration(_)
            | DeclarationCause::UnknownObjectType(_)
            | DeclarationCause::RedefinitionTarget(_)
            | DeclarationCause::RedefinitionConflict(_) => "invalid_semantic_graph",
            DeclarationCause::Type(_)
            | DeclarationCause::Recursion { .. }
            | DeclarationCause::GeneralizationCycle { .. }
            | DeclarationCause::CompositeGeneralizationCycle { .. }
            | DeclarationCause::RedefinitionWidens(_) => IllTyped::CODE,
        }
    }
}

/// Which recursion-rule subgraph has a cycle.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RecursionEdges {
    /// A cycle of edges that start at tuple positions.
    Unnamed,
    /// A cycle of edges that pass no `?`, `Option` or minimum-zero collection.
    NonEscaping,
}

/// The typed cause of an [`InvalidDeclaration`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum DeclarationCause {
    /// Two declarations share one node key.
    DuplicateKey,
    /// Two fields of one record, or two attributes of one object type's
    /// effective attribute set, share this name. An inherited field and a
    /// field of the same name that does not redefine it are two attributes.
    DuplicateMember(String),
    /// A field's `redefines` names no field of a proper ancestor of its
    /// owning object type, or a record field declares a `redefines`.
    RedefinitionTarget(FieldRef),
    /// Two attributes of one object type's effective set both stand for
    /// this field, and neither owner is a proper descendant of the other:
    /// QSpec FR-151's conflicting redefinitions of one member reaching a type.
    RedefinitionConflict(FieldRef),
    /// A field that redefines this one widens it: an optional redefiner of
    /// a required field, or a value type admitting a value the redefined
    /// field's type does not.
    RedefinitionWidens(FieldRef),
    /// A type names a key that is no declaration of the package.
    UnknownDeclaration(NodeKey),
    /// A declared supertype names an effective identity that is no admitted
    /// object type of the package.
    UnknownObjectType(EffectiveId),
    /// A member type is ill-typed: a `Reference<T>` target that is not an
    /// admitted model object type (`type-mismatch`).
    Type(IllTypedCause),
    /// The recursion rule refuses this cycle of declaration names, whose first
    /// and last entries are the same declaration.
    Recursion {
        /// The offending subgraph.
        edges: RecursionEdges,
        /// The declaration names along the cycle.
        cycle: Vec<String>,
    },
    /// An object type's own declared `supertypes` form a
    /// cycle: a separate graph from [`Self::Recursion`]'s field-containment
    /// one -- generalization, not containment -- so it earns its own
    /// variant rather than reusing [`RecursionEdges`].
    GeneralizationCycle {
        /// The object-type names along the cycle, first and last equal.
        cycle: Vec<String>,
    },
    /// A record or tuple's declared composite supertypes form a cycle.
    CompositeGeneralizationCycle {
        /// The composite declaration names along the cycle, first and last equal.
        cycle: Vec<String>,
    },
}

/// One checked package's closed, admitted record, tuple and object-type
/// declarations.
#[derive(Clone, Debug, Default)]
pub struct TypeEnvironment {
    composites: OrderedIndex<NodeKey, CompositeDeclaration>,
    /// Each composite declaration's proper ancestors, computed once after
    /// the composite-generalization graph is known acyclic.
    composite_ancestry: OrderedIndex<NodeKey, Vec<NodeKey>>,
    object_types: OrderedIndex<EffectiveId, ObjectTypeDeclaration>,
    /// Every object type's own proper ancestor set:
    /// transitive, not just direct, `supertypes`. Precomputed once in
    /// [`TypeEnvironment::new`], after the supertypes graph is known
    /// acyclic, so [`Self::conforms`] is a plain set lookup.
    ancestry: Ancestry,
    /// Every object type's effective attribute set: its own fields
    /// plus every ancestor's, less each field another field of the set
    /// redefines. Computed once in [`TypeEnvironment::bounded`]; an object's
    /// storage slots are exactly this set, so an attribute lookup never
    /// walks ancestors.
    effective: OrderedIndex<EffectiveId, Vec<usize>>,
    attribute_slots: Vec<AttributeSlot>,
    field_keys: Vec<(EffectiveId, usize)>,
    /// The units a `ValueType::Quantity` of this package names by id.
    units: UnitTable,
    union_members: OrderedIndex<(NodeKey, VariantId), usize>,
    /// Explicit internal declaration handle to settled canonical union key join.
    union_keys: OrderedIndex<NodeKey, NodeKey>,
    /// The inverse join, used only for sealed unions; Record/Tuple keys stay intact.
    union_handles: OrderedIndex<NodeKey, NodeKey>,
    /// Admission work is observed separately from semantic equality.
    admission_work_units: u64,
}

impl PartialEq for TypeEnvironment {
    fn eq(&self, other: &Self) -> bool {
        self.composites == other.composites
            && self.composite_ancestry == other.composite_ancestry
            && self.object_types == other.object_types
            && self.ancestry == other.ancestry
            && self.effective == other.effective
            && self.attribute_slots == other.attribute_slots
            && self.field_keys == other.field_keys
            && self.units == other.units
            && self.union_keys == other.union_keys
            && self.union_handles == other.union_handles
    }
}

impl Eq for TypeEnvironment {}

/// One containment edge of the recursion rule.
#[derive(Clone)]
struct Edge<'a> {
    target: &'a NodeKey,
    named: bool,
    escapes: bool,
}

impl TypeEnvironment {
    /// Work units spent admitting the completed environment.
    pub fn spent(&self) -> u64 {
        self.admission_work_units
    }

    /// Admit `composites` and `object_types` as one closed environment,
    /// under the FSL NFR-012 default ceilings ([`TypeEnvironmentLimits::default`]).
    /// See [`Self::bounded`].
    pub fn new(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
    ) -> Admission<Self> {
        Self::bounded(composites, object_types, TypeEnvironmentLimits::default())
    }

    /// [`Self::new`] with a control at each actual registry reservation.
    ///
    /// This public seam lets an external test observe a real
    /// [`StorageRequest`] and choose whether the allocator is reached or the
    /// request is classified as allocation or capacity failure. The callback
    /// runs only when admission needs additional storage. Use [`Self::new`]
    /// for ordinary admission.
    pub fn new_with_reservation(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        decide: &impl Fn(StorageRequest) -> ReservationDecision,
    ) -> Admission<Self> {
        Self::bounded_with_reservation(
            composites,
            object_types,
            TypeEnvironmentLimits::default(),
            decide,
        )
    }

    /// Admit `composites` and `object_types` as one closed environment.
    ///
    /// `limits.ancestor_steps` is the FSL FR-082 ceiling the model walks this
    /// package's conformance under at evaluation (the population binding's
    /// own `ancestor_steps`). An object type or composite whose walk would
    /// follow more distinct `supertypes` edges than that stops admission with an
    /// [`EnvironmentLimitKind::AncestorSteps`] limit (FSL FR-082). Check time is the stricter
    /// side: every conformance question the checker answers from this
    /// environment is one evaluation completes with the same verdict.
    ///
    /// `limits.work_units` bounds the whole admission's object/composite
    /// ancestor-closure and flattening work; running out is an
    /// [`EnvironmentLimitKind::WorkUnits`] limit.
    pub fn bounded(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
    ) -> Admission<Self> {
        Self::bounded_with_reservations(composites, object_types, limits, None, &GlobalReservations)
    }

    /// Admit an owning environment while requesting caller permission before
    /// each actual native work charge. A caller denial returns its typed error
    /// unchanged and leaves the native work budget unchanged.
    #[implements("FR-113-AC-16")]
    pub fn bounded_with_work<E>(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        mut before_work: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Self, AdmissionWorkError<E>> {
        let mut caller_error = None;
        let mut permit = |units| match before_work(units) {
            Ok(()) => true,
            Err(error) => {
                caller_error = Some(error);
                false
            }
        };
        let result = Self::prepare(
            composites,
            object_types,
            limits,
            None,
            Some(&mut permit),
            &GlobalReservations,
            true,
        )
        .and_then(PendingTypeEnvironment::complete);
        match result {
            Ok(environment) => Ok(environment),
            Err(_) if caller_error.is_some() => {
                let Some(error) = caller_error else {
                    unreachable!("caller error was checked above")
                };
                Err(AdmissionWorkError::Caller(error))
            }
            Err(error) => Err(AdmissionWorkError::Environment(error)),
        }
    }

    /// [`Self::bounded`] with a control at each actual registry reservation.
    ///
    /// The callback receives the native request only when a collection must
    /// grow. Returning [`ReservationDecision::AllocationDenied`] or
    /// [`ReservationDecision::CapacityExceeded`] reports the corresponding
    /// typed `EnvironmentFailure` for that request. This is intended for
    /// external tests of the public failure contract; ordinary callers use
    /// [`Self::bounded`].
    pub fn bounded_with_reservation(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        decide: &impl Fn(StorageRequest) -> ReservationDecision,
    ) -> Admission<Self> {
        let reservations = InjectedReservations { decide };
        Self::bounded_with_reservations(composites, object_types, limits, None, &reservations)
    }

    /// [`Self::bounded`] with the caller's [`filament_exact::Cancel`] handle
    /// polled at every work charge (FSL FR-276). A cancelled handle stops
    /// admission with a [`EnvironmentLimitKind::WorkUnits`] limit, which the
    /// caller that owns the handle reads as its cancellation.
    pub fn bounded_with_cancel(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        cancel: &filament_exact::Cancel,
    ) -> Admission<Self> {
        Self::bounded_with_reservations(
            composites,
            object_types,
            limits,
            Some(cancel),
            &GlobalReservations,
        )
    }

    /// Begin admission for FSL's model assembly under the same limits and
    /// cancellation handle as direct admission. The caller must finish its
    /// complete conformance verdict before calling [`PendingTypeEnvironment::complete`].
    pub fn stage_model_with_cancel(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        cancel: &filament_exact::Cancel,
    ) -> Admission<PendingTypeEnvironment<'static>> {
        Self::prepare(
            composites,
            object_types,
            limits,
            Some(cancel),
            None,
            &GlobalReservations,
            false,
        )
    }

    fn bounded_with_reservations<R: ReservationPolicy>(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        cancel: Option<&filament_exact::Cancel>,
        reserve: &R,
    ) -> Admission<Self> {
        Self::prepare(
            composites,
            object_types,
            limits,
            cancel,
            None,
            reserve,
            true,
        )?
        .complete_with_reservations(reserve)
    }

    fn prepare<'a, R: ReservationPolicy>(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        cancel: Option<&filament_exact::Cancel>,
        before_work: Option<&'a mut dyn FnMut(usize) -> bool>,
        reserve: &R,
        check_widening: bool,
    ) -> Admission<PendingTypeEnvironment<'a>> {
        let mut environment = Self::default();
        let mut budget: WorkBudget<'a> = match before_work {
            Some(before_work) => {
                WorkBudget::with_before_work(limits.work_units, cancel, before_work)
            }
            None => WorkBudget::new(limits.work_units, cancel),
        };
        reserve.phase(StoragePhase::Registry);
        for declaration in composites {
            let refuse = |cause| -> Admission<EnvironmentFailure> {
                Ok(EnvironmentFailure::Refused(InvalidDeclaration {
                    declaration: try_clone_str(&declaration.name, reserve)?,
                    cause,
                }))
            };
            if let CompositeShape::Record(fields) = &declaration.shape {
                if let Some(name) = duplicate_name(fields, reserve)? {
                    return Err(refuse(DeclarationCause::DuplicateMember(try_clone_str(
                        name, reserve,
                    )?))?);
                }
                if let Some(target) = fields.iter().find_map(FieldDeclaration::redefines) {
                    return Err(refuse(DeclarationCause::RedefinitionTarget(
                        try_clone_field_ref(target, reserve)?,
                    ))?);
                }
            }
            if let CompositeShape::Union(members) = &declaration.shape {
                // This declaration's existing unit precedes registry growth;
                // member/type validation does not debit it again.
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                let mut names: OrderedIndex<&str, ()> = OrderedIndex::default();
                let sealed = members
                    .first()
                    .is_some_and(|member| member.member().is_some());
                for (position, member) in members.iter().enumerate() {
                    budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                    if member.member().is_some() != sealed {
                        return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch))?);
                    }
                    if names
                        .try_insert(member.identifier(), (), reserve)?
                        .is_some()
                    {
                        return Err(refuse(DeclarationCause::DuplicateMember(try_clone_str(
                            member.identifier(),
                            reserve,
                        )?))?);
                    }
                    if sealed {
                        let Some(binding) = member.member() else {
                            return Err(refuse(DeclarationCause::Type(
                                IllTypedCause::TypeMismatch,
                            ))?);
                        };
                        if binding.declaration() != &declaration.key
                            || binding.identifier() != member.identifier()
                        {
                            return Err(refuse(DeclarationCause::Type(
                                IllTypedCause::TypeMismatch,
                            ))?);
                        }
                        if environment
                            .union_members
                            .try_insert(
                                (
                                    try_clone_node(&declaration.key, reserve)?,
                                    try_clone_variant(binding.variant(), reserve)?,
                                ),
                                position,
                                reserve,
                            )?
                            .is_some()
                        {
                            return Err(refuse(DeclarationCause::DuplicateKey)?);
                        }
                    }
                    for ty in &member.positions {
                        let mut link = ty;
                        loop {
                            budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                            match link {
                                ValueType::Option(child) => link = child,
                                ValueType::Collection(child) => link = child.element(),
                                ValueType::Map(child) => link = child.values(),
                                ValueType::Boolean
                                | ValueType::Integer
                                | ValueType::Int(_)
                                | ValueType::Rational(_)
                                | ValueType::Decimal(_)
                                | ValueType::Float(_)
                                | ValueType::Quantity(_)
                                | ValueType::BoundedQuantity(_)
                                | ValueType::CarriedQuantity(_)
                                | ValueType::Text(_)
                                | ValueType::Bytes
                                | ValueType::JsonObject
                                | ValueType::Uuid
                                | ValueType::Timestamp
                                | ValueType::String
                                | ValueType::Enum(_)
                                | ValueType::Composite(_)
                                | ValueType::Reference(_)
                                | ValueType::ClockReference
                                | ValueType::Population(_) => break,
                            }
                        }
                    }
                }
                if sealed {
                    environment.union_keys.try_insert(
                        try_clone_node(&declaration.key, reserve)?,
                        try_clone_node(&declaration.key, reserve)?,
                        reserve,
                    )?;
                    environment.union_handles.try_insert(
                        try_clone_node(&declaration.key, reserve)?,
                        try_clone_node(&declaration.key, reserve)?,
                        reserve,
                    )?;
                }
            }
            if environment.composites.contains_key(&declaration.key) {
                return Err(refuse(DeclarationCause::DuplicateKey)?);
            }
            environment.composites.try_insert(
                try_clone_node(&declaration.key, reserve)?,
                declaration,
                reserve,
            )?;
        }
        for declaration in object_types {
            let refuse = |cause| -> Admission<EnvironmentFailure> {
                Ok(EnvironmentFailure::Refused(InvalidDeclaration {
                    declaration: try_clone_str(&declaration.name, reserve)?,
                    cause,
                }))
            };
            if let Some(name) = duplicate_name(&declaration.attributes, reserve)? {
                return Err(refuse(DeclarationCause::DuplicateMember(try_clone_str(
                    name, reserve,
                )?))?);
            }
            if environment.object_types.contains_key(&declaration.key) {
                return Err(refuse(DeclarationCause::DuplicateKey)?);
            }
            environment.object_types.try_insert(
                try_clone_effective(&declaration.key, reserve)?,
                declaration,
                reserve,
            )?;
        }
        reserve.phase(StoragePhase::MemberTypes);
        environment.check_member_types(&mut budget, reserve)?;
        reserve.phase(StoragePhase::Traversal);
        environment.check_recursion(RecursionEdges::Unnamed, &mut budget, reserve)?;
        environment.check_recursion(RecursionEdges::NonEscaping, &mut budget, reserve)?;
        environment.check_composite_supertypes(&mut budget, reserve)?;
        environment.composite_ancestry =
            environment.compute_composite_ancestors(&mut budget, reserve)?;
        environment.check_supertypes(&mut budget, reserve)?;
        reserve.phase(StoragePhase::Ancestors);
        environment.ancestry = environment.compute_ancestors(&mut budget, reserve)?;
        environment
            .check_ancestor_steps(limits.ancestor_steps)
            .map_err(EnvironmentFailure::Limit)?;
        environment
            .check_composite_ancestor_steps(limits.ancestor_steps)
            .map_err(EnvironmentFailure::Limit)?;
        reserve.phase(StoragePhase::FieldIndex);
        let table = FieldTable::new(&environment.object_types, reserve)?;
        environment.check_redefinitions(&table, reserve)?;
        reserve.phase(StoragePhase::Sealing);
        let storage =
            environment.compute_effective(&table, &mut budget, reserve, check_widening)?;
        reserve.phase(StoragePhase::KeyJoin);
        reserve_elements(&mut environment.field_keys, table.fields.len(), reserve)?;
        for (owner, _, _, index) in &table.fields {
            environment
                .field_keys
                .push((try_clone_effective(owner, reserve)?, *index));
        }
        Ok(PendingTypeEnvironment {
            environment,
            storage,
            budget,
            needs_widening_check: !check_widening,
        })
    }

    /// The object type's effective attribute set, in slot order: its own
    /// fields in declaration order, then each direct supertype's slots in
    /// its own order, the supertypes in declaration order. Each attribute
    /// appears once; a field a more derived attribute of the set stands for
    /// is left out, and that attribute keeps its own place. `None` for a key
    /// that is no admitted object type.
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub fn attributes(&self, object_type: EffectiveId) -> Option<AttributeSet<'_>> {
        match self
            .attributes_with_work(&object_type, &mut || Ok::<_, core::convert::Infallible>(()))
        {
            Ok(attributes) => attributes,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn attributes_with_work<E>(
        &self,
        object_type: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<AttributeSet<'_>>, E> {
        self.attributes_with_comparison(object_type, before, &mut |left, right| Ok(left.cmp(right)))
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn attributes_with_comparison<E>(
        &self,
        object_type: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<AttributeSet<'_>>, E> {
        Ok(self
            .effective
            .get_with_comparison(object_type, before, compare)?
            .map(|slots| AttributeSet {
                environment: self,
                slots,
            }))
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn attributes_with_funding<E>(
        &self,
        object_type: &EffectiveId,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Option<AttributeSet<'_>>, FundingFailure<E>> {
        funding.work(1)?;
        self.attributes_with_comparison(object_type, &mut || funding.work(1), &mut |left, right| {
            funding.compare(left, right)
        })
    }

    /// Borrow an admitted object's declaration after its native comparisons
    /// are funded by the original caller. No identity is cloned.
    /// # Errors
    /// Returns the first caller or native storage failure unchanged.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn object_type_with_funding<E>(
        &self,
        key: &EffectiveId,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<&ObjectTypeDeclaration>, AdmissionWorkError<E>> {
        NativeFunding::new(before)
            .get(&self.object_types, key)
            .map_err(FundingFailure::into_admission)
    }

    /// Borrow the original composite descriptor through caller-funded comparisons.
    /// # Errors
    /// Returns the first caller or native storage failure unchanged.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn composite_with_funding<E>(
        &self,
        key: &NodeKey,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<&CompositeDeclaration>, AdmissionWorkError<E>> {
        let funding = NativeFunding::new(before);
        funding.work(1).map_err(FundingFailure::into_admission)?;
        self.composite_with_comparison(key, &mut || funding.work(1), &mut |a, b| {
            funding.compare(a, b)
        })
        .map_err(FundingFailure::into_admission)
    }

    /// Check original borrowed identities using the shared native conformance owner.
    /// # Errors
    /// Returns the first caller or native storage failure unchanged.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn conforms_with_funding_ref<E>(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, AdmissionWorkError<E>> {
        let funding = NativeFunding::new(before);
        self.conforms_ref_with_comparison(sub, sup, &mut || funding.work(1), &mut |a, b| {
            funding.compare(a, b)
        })
        .map_err(FundingFailure::into_admission)
    }

    /// Compare retained type witnesses through the original union-handle join.
    /// # Errors
    /// Returns the first caller or native storage failure unchanged.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn same_type_with_funding<E>(
        &self,
        left: &ValueType,
        right: &ValueType,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, AdmissionWorkError<E>> {
        let funding = NativeFunding::new(before);
        self.same_type_with_comparison(
            left,
            right,
            &mut |_| funding.work(1),
            &mut |a, b| funding.compare(a, b),
            &mut |a, b| funding.same_type(a, b),
        )
        .map_err(FundingFailure::into_admission)
    }

    /// The attribute `name` resolves to in the object type's effective set.
    pub fn attribute(
        &self,
        object_type: EffectiveId,
        name: &str,
    ) -> Option<EffectiveAttribute<'_>> {
        self.attributes(object_type)?
            .iter()
            .find(|attribute| attribute.field().name() == name)
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn attribute_view_with_comparison<E>(
        &self,
        index: usize,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<EffectiveAttribute<'_>>, E> {
        let Some(slot) = self.attribute_slots.get(index) else {
            return Ok(None);
        };
        let Some(declaration) =
            self.object_types
                .get_with_comparison(&slot.owner, before, compare)?
        else {
            return Ok(None);
        };
        let Some(field) = declaration.attributes.get(slot.field_index) else {
            return Ok(None);
        };
        Ok(Some(EffectiveAttribute {
            environment: self,
            slot,
            field,
        }))
    }

    fn field_position(&self, target: &FieldRef) -> Option<usize> {
        self.field_keys.iter().position(|(owner, field_index)| {
            *owner == target.owner
                && self
                    .object_types
                    .get(owner)
                    .and_then(|declaration| declaration.attributes.get(*field_index))
                    .is_some_and(|field| field.name() == target.name)
        })
    }

    /// This environment with `units` as its quantity unit table.
    pub fn with_units(mut self, units: UnitTable) -> Self {
        self.units = units;
        self
    }

    /// The quantity units this package's types name by id.
    pub fn units(&self) -> &UnitTable {
        &self.units
    }

    /// The admitted record or tuple declaration with this key.
    #[implements("FR-113-AC-14")]
    pub fn composite(&self, key: NodeKey) -> Option<&CompositeDeclaration> {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.composite_with_work(key, &mut no_work) {
            Ok(declaration) => declaration,
            Err(never) => match never {},
        }
    }

    /// Look up a composite declaration while charging the caller once before
    /// every ordered-index key comparison. The caller's error is returned
    /// unchanged and stops the lookup before that comparison.
    ///
    /// This preserves the native union-final-key lookup followed by the
    /// composite registry lookup. Callers must charge through this path rather
    /// than estimate or reproduce either lookup.
    #[implements(
        "FR-113-AC-9",
        "FR-113-AC-11",
        "FR-113-AC-12",
        "FR-113-AC-13",
        "FR-113-AC-15"
    )]
    pub fn composite_with_work<Error>(
        &self,
        key: NodeKey,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&CompositeDeclaration>, Error> {
        self.composite_with_work_ref(&key, before_comparison)
    }

    /// Look up a composite by borrowed identity while charging the caller
    /// immediately before each native ordered-index comparison.
    #[implements("FR-113-AC-18")]
    fn composite_with_work_ref<Error>(
        &self,
        key: &NodeKey,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&CompositeDeclaration>, Error> {
        self.composite_with_comparison(key, before_comparison, &mut |a, b| Ok(a.cmp(b)))
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn composite_with_comparison<E>(
        &self,
        key: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&CompositeDeclaration>, E> {
        let handle = self
            .union_handles
            .get_with_comparison(key, before, compare)?
            .unwrap_or(key);
        self.composites.get_with_comparison(handle, before, compare)
    }

    /// Every admitted record and tuple declaration in key order.
    pub fn composites(&self) -> impl Iterator<Item = &CompositeDeclaration> {
        self.composites.values()
    }

    /// The admitted object type with this effective identity.
    #[implements("FR-113-AC-17")]
    pub fn object_type(&self, key: EffectiveId) -> Option<&ObjectTypeDeclaration> {
        self.object_type_ref(&key)
    }

    /// The admitted object type with this borrowed effective identity.
    #[implements("FR-113-AC-17")]
    pub fn object_type_ref(&self, key: &EffectiveId) -> Option<&ObjectTypeDeclaration> {
        self.object_types.get(key)
    }

    /// Whether an effective object type belongs to this admitted environment.
    pub(crate) fn contains_object_type(&self, key: &EffectiveId) -> bool {
        self.object_types.contains_key(key)
    }

    /// Every admitted object type in key order, for resolving a type name
    /// to `ValueType::Reference` alongside [`Self::composites`].
    pub fn object_types(&self) -> impl Iterator<Item = &ObjectTypeDeclaration> {
        self.object_types.values()
    }

    /// Whether `sub` conforms to `sup`: reflexive
    /// (`sub == sup` always conforms), or `sup` is a proper ancestor of
    /// `sub` in the admitted supertypes graph. `false` for either key
    /// outside this environment's own admitted object types, never a panic.
    #[implements("FR-113-AC-14")]
    pub fn conforms(&self, sub: EffectiveId, sup: EffectiveId) -> bool {
        self.conforms_ref(&sub, &sup)
    }

    /// Check conformance while charging the caller before each identity or
    /// ancestry-position comparison. The caller's error is returned unchanged
    /// and stops the query before that comparison.
    #[implements(
        "FR-113-AC-10",
        "FR-113-AC-11",
        "FR-113-AC-12",
        "FR-113-AC-13",
        "FR-113-AC-15"
    )]
    pub fn conforms_with_work<Error>(
        &self,
        sub: EffectiveId,
        sup: EffectiveId,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.conforms_ref_with_work(&sub, &sup, before_comparison)
    }

    /// Check conformance using borrowed identities, without cloning either
    /// key before the caller permits the first native comparison.
    #[implements("FR-113-AC-17")]
    pub fn conforms_with_work_ref<Error>(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.conforms_ref_with_work(sub, sup, before_comparison)
    }

    fn conforms_ref(&self, sub: &EffectiveId, sup: &EffectiveId) -> bool {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.conforms_ref_with_work(sub, sup, &mut no_work) {
            Ok(conforms) => conforms,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn conforms_ref_with_work<Error>(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.conforms_ref_with_comparison(sub, sup, before_comparison, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn conforms_ref_with_comparison<E>(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        before()?;
        if compare(sub, sup)?.is_eq() {
            return Ok(true);
        }
        self.ancestry
            .is_ancestor_with_comparison(sub, sup, before, compare)
    }

    /// Whether composite declaration `sub` conforms to `sup`: reflexive, or
    /// `sup` is in `sub`'s admitted transitive composite-supertype closure.
    /// Unknown unequal keys never conform, and a union declaration never conforms
    /// to or from anything.
    pub fn composite_conforms(&self, sub: NodeKey, sup: NodeKey) -> bool {
        self.composite_conforms_ref(&sub, &sup)
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn composite_conforms_ref(&self, sub: &NodeKey, sup: &NodeKey) -> bool {
        match self.composite_conforms_ref_with_work(sub, sup, &mut || {
            Ok::<_, core::convert::Infallible>(())
        }) {
            Ok(conforms) => conforms,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    fn composite_conforms_ref_with_work<E>(
        &self,
        sub: &NodeKey,
        sup: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        self.composite_conforms_ref_with_comparison(sub, sup, before, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn composite_conforms_ref_with_comparison<E>(
        &self,
        sub: &NodeKey,
        sup: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        // A union takes no part in composite generalization: no Record or Tuple
        // carrier conforms to a union type, by either its handle or its final key.
        let sub_handle = self
            .union_handles
            .get_with_comparison(sub, before, compare)?
            .unwrap_or(sub);
        let sup_handle = self
            .union_handles
            .get_with_comparison(sup, before, compare)?
            .unwrap_or(sup);
        if matches!(
            self.composites
                .get_with_comparison(sub_handle, before, compare)?
                .map(|d| &d.shape),
            Some(CompositeShape::Union(_))
        ) || matches!(
            self.composites
                .get_with_comparison(sup_handle, before, compare)?
                .map(|d| &d.shape),
            Some(CompositeShape::Union(_))
        ) {
            return Ok(false);
        }
        before()?;
        if compare(sub, sup)?.is_eq() {
            return Ok(true);
        }
        let Some(ancestors) = self
            .composite_ancestry
            .get_with_comparison(sub, before, compare)?
        else {
            return Ok(false);
        };
        Ok(ordered_position(ancestors.len(), |index| {
            before()?;
            compare(&ancestors[index], sup)
        })?
        .is_ok())
    }

    /// The settled canonical key explicitly attached to this internal union handle.
    /// Returns `None` before sealing; no temporary handle is promoted implicitly.
    pub fn union_key(&self, handle: NodeKey) -> Option<NodeKey> {
        self.union_keys.get(&handle).cloned()
    }

    /// The original declaration handle for a verified final union key.
    pub fn union_handle(&self, final_key: NodeKey) -> Option<NodeKey> {
        self.union_handles.get(&final_key).cloned()
    }

    /// Attach a settled canonical key and producer-verified FR-441 bindings to an
    /// already resolved union. The caller must verify the final key against its
    /// settled canonical type node, and each binding against that node and the
    /// exact declared identifier. This method hashes nothing.
    /// Failed validation or reservation leaves the resolved registry unchanged.
    /// Bindings must cover every member once, in declaration order; resealing
    /// is refused.
    pub fn seal_union_verified(
        &mut self,
        handle: NodeKey,
        final_key: NodeKey,
        bindings: Vec<UnionMember>,
    ) -> Admission<()> {
        self.seal_union_with_reservations(handle, final_key, bindings, &GlobalReservations)
    }

    fn seal_union_with_reservations<R: ReservationPolicy>(
        &mut self,
        handle: NodeKey,
        final_key: NodeKey,
        bindings: Vec<UnionMember>,
        reserve: &R,
    ) -> Admission<()> {
        let Some(declaration) = self.composites.get(&handle) else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: String::new(),
                cause: DeclarationCause::UnknownDeclaration(handle),
            }));
        };
        let refuse = |cause| -> Admission<EnvironmentFailure> {
            Ok(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: try_clone_str(&declaration.name, reserve)?,
                cause,
            }))
        };
        let CompositeShape::Union(members) = &declaration.shape else {
            return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch))?);
        };
        if self.union_keys.contains_key(&handle)
            || self.union_handles.contains_key(&final_key)
            || (final_key != handle && self.composites.contains_key(&final_key))
        {
            return Err(refuse(DeclarationCause::DuplicateKey)?);
        }
        if members.len() != bindings.len() {
            return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch))?);
        }
        reserve.phase(StoragePhase::Sealing);
        let mut keys: OrderedIndex<&VariantId, ()> = OrderedIndex::default();
        for (member, binding) in members.iter().zip(&bindings) {
            if member.member().is_some()
                || binding.declaration() != &final_key
                || binding.identifier() != member.identifier()
            {
                return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch))?);
            }
            // A variant is `(final key, identifier)`; topology has already
            // refused duplicate identifiers. Keep the fallible index insert
            // for the admission reservation accounting.
            let _ = keys.try_insert(binding.variant(), (), reserve)?;
        }
        // All three destinations reserve their complete growth before a binding
        // is attached. Subsequent inserts fit these capacities and cannot deny a
        // reservation. A failed reserve changes no descriptor or logical join.
        reserve.phase(StoragePhase::KeyJoin);
        reserve_elements(&mut self.union_members.entries, bindings.len(), reserve)?;
        reserve_elements(&mut self.union_keys.entries, 1, reserve)?;
        reserve_elements(&mut self.union_handles.entries, 1, reserve)?;
        let mut member_keys = Vec::new();
        reserve_elements(&mut member_keys, bindings.len(), reserve)?;
        for binding in &bindings {
            member_keys.push((
                try_clone_node(&handle, reserve)?,
                try_clone_variant(binding.variant(), reserve)?,
            ));
        }
        let handle_for_union_key = try_clone_node(&handle, reserve)?;
        let final_for_union_key = try_clone_node(&final_key, reserve)?;
        // Validation completes before the first mutation. The exact same
        // declaration remains in this registry; only its verified attachment changes.
        let Some(declaration) = self.composites.get_mut(&handle) else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: String::new(),
                cause: DeclarationCause::UnknownDeclaration(handle),
            }));
        };
        let CompositeShape::Union(members) = &mut declaration.shape else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: try_clone_str(&declaration.name, reserve)?,
                cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
            }));
        };
        for (position, ((member, binding), key)) in members
            .iter_mut()
            .zip(bindings)
            .zip(member_keys)
            .enumerate()
        {
            self.union_members.try_insert(key, position, reserve)?;
            member.identity = UnionMemberIdentity::Verified(binding);
        }
        self.union_keys
            .try_insert(handle_for_union_key, final_for_union_key, reserve)?;
        self.union_handles.try_insert(final_key, handle, reserve)?;
        Ok(())
    }

    /// Compare resolved types using the explicit sealed union handle/key join.
    /// Option, collection and map nesting is iterative; Record/Tuple identity
    /// is unchanged.
    #[implements("FR-106-AC-17")]
    pub fn same_type(&self, left: &ValueType, right: &ValueType) -> bool {
        match self.same_type_with_work(left, right, &mut || Ok::<_, core::convert::Infallible>(()))
        {
            Ok(equal) => equal,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    fn same_type_with_work<E>(
        &self,
        left: &ValueType,
        right: &ValueType,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        self.same_type_with_comparison(
            left,
            right,
            &mut |_| before(),
            &mut |a, b| Ok(a.cmp(b)),
            &mut |a, b| Ok(a == b),
        )
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5", "FR-113-AC-20")]
    fn same_type_with_comparison<E>(
        &self,
        left: &ValueType,
        right: &ValueType,
        before: &mut impl FnMut(StructuralVisit) -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
        same_leaf: &mut impl FnMut(&ValueType, &ValueType) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let (mut left, mut right) = (left, right);
        loop {
            before(StructuralVisit::TypeLink)?;
            match (left, right) {
                (ValueType::Option(a), ValueType::Option(b)) => {
                    left = a;
                    right = b;
                }
                (ValueType::Collection(a), ValueType::Collection(b)) => {
                    if a.kind() != b.kind() || a.bound() != b.bound() {
                        return Ok(false);
                    }
                    left = a.element();
                    right = b.element();
                }
                (ValueType::Map(a), ValueType::Map(b)) => {
                    if a.bound() != b.bound()
                        || !self.same_type_with_comparison(
                            a.key(),
                            b.key(),
                            before,
                            compare,
                            same_leaf,
                        )?
                    {
                        return Ok(false);
                    }
                    left = a.values();
                    right = b.values();
                }
                (ValueType::Composite(a), ValueType::Composite(b)) => {
                    return self.same_composite_with_comparison(
                        a,
                        b,
                        &mut || before(StructuralVisit::KeyComparison),
                        compare,
                    );
                }
                // QExact FR-387 identity: unit and both bounds.
                (ValueType::BoundedQuantity(_), ValueType::BoundedQuantity(_)) => {
                    return same_leaf(left, right);
                }
                _ => return same_leaf(left, right),
            }
        }
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5", "FR-113-AC-20")]
    fn same_composite_with_comparison<E>(
        &self,
        left: &NodeKey,
        right: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        let left = self
            .union_handles
            .get_with_comparison(left, before, compare)?
            .unwrap_or(left);
        let right = self
            .union_handles
            .get_with_comparison(right, before, compare)?
            .unwrap_or(right);
        before()?;
        Ok(compare(left, right)?.is_eq())
    }

    /// Resolve union handles in a runtime type through verified final-key joins,
    /// rebuilding each Option, collection and map wrapper iteratively and
    /// preserving its kind and bounds. An unsealed union leaf is `None`; other declaration
    /// keys stay unchanged.
    #[implements("FR-113-AC-18")]
    pub fn runtime_type(&self, value_type: &ValueType) -> Option<ValueType> {
        let mut link = value_type;
        let mut wrappers = Vec::new();
        loop {
            match link {
                ValueType::Option(payload) => {
                    wrappers.push(link);
                    link = payload;
                }
                ValueType::Collection(collection) => {
                    wrappers.push(link);
                    link = collection.element();
                }
                ValueType::Map(map) => {
                    wrappers.push(link);
                    link = map.values();
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => break,
            }
        }
        let mut resolved = match link {
            ValueType::Composite(key) => {
                let mut no_work = || Ok::<(), core::convert::Infallible>(());
                let resolved_key = self
                    .resolve_runtime_composite_with_work(key, &mut no_work)
                    .ok()??;
                ValueType::Composite(resolved_key.clone())
            }
            other => other.clone(),
        };
        while let Some(wrapper) = wrappers.pop() {
            resolved = match wrapper {
                ValueType::Option(_) => ValueType::option(resolved),
                ValueType::Collection(collection) => {
                    ValueType::collection(filament_exact::CollectionType::new(
                        collection.kind(),
                        resolved,
                        collection.bound(),
                    ))
                }
                ValueType::Map(map) => ValueType::map(
                    filament_exact::MapType::new(map.key().clone(), resolved, map.bound())
                        .expect("a map key that was already valid stays valid"),
                ),
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => return None,
            };
        }
        Some(resolved)
    }

    /// Whether runtime type resolution succeeds, charging the caller before
    /// each native key comparison without materializing a resolved type.
    /// The ordered-index lookups are allocation-free, so this query requests
    /// no storage and cannot fail due to allocation.
    #[implements("FR-113-AC-18")]
    pub fn runtime_type_is_representable_with_work<Error>(
        &self,
        value_type: &ValueType,
        before_work: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let before = core::cell::RefCell::new(before_work);
        Self::runtime_type_is_representable_with(
            value_type,
            &mut || (*before.borrow_mut())(),
            &mut |key| {
                self.resolve_runtime_composite_with_work(key, &mut || (*before.borrow_mut())())
                    .map(|resolved| resolved.is_some())
            },
        )
    }

    /// Query the same wrapper/union resolution without materializing a type,
    /// admitting variable identity comparisons through their actual owner.
    /// # Errors
    /// Returns the first original caller or native storage failure unchanged.
    #[implements("FR-113-AC-18", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn runtime_type_is_representable_with_funding<E>(
        &self,
        value_type: &ValueType,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, AdmissionWorkError<E>> {
        let funding = NativeFunding::new(before);
        funding.work(1).map_err(FundingFailure::into_admission)?;
        Self::runtime_type_is_representable_with(value_type, &mut || funding.work(1), &mut |key| {
            let Some(declaration) = self.composite_with_comparison(
                key,
                &mut || funding.work(1),
                &mut |left, right| funding.compare(left, right),
            )?
            else {
                return Ok(false);
            };
            match declaration.shape() {
                CompositeShape::Union(_) => funding
                    .get(&self.union_keys, declaration.key_ref())
                    .map(|key| key.is_some()),
                CompositeShape::Record(_) | CompositeShape::Tuple(_) => Ok(true),
            }
        })
        .map_err(FundingFailure::into_admission)
    }

    #[implements("FR-113-AC-18", "FR-137-AC-5", "FR-137-AC-6")]
    fn runtime_type_is_representable_with<E>(
        value_type: &ValueType,
        before_work: &mut impl FnMut() -> Result<(), E>,
        resolve_composite: &mut impl FnMut(&NodeKey) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let mut link = value_type;
        loop {
            match link {
                ValueType::Option(payload) => {
                    before_work()?;
                    link = payload;
                }
                ValueType::Collection(collection) => {
                    before_work()?;
                    link = collection.element();
                }
                ValueType::Map(map) => {
                    before_work()?;
                    link = map.values();
                }
                ValueType::Composite(key) => {
                    return resolve_composite(key);
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => return Ok(true),
            }
        }
    }

    #[implements("FR-113-AC-18")]
    fn resolve_runtime_composite_with_work<Error>(
        &self,
        key: &NodeKey,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&NodeKey>, Error> {
        let Some(declaration) = self.composite_with_work_ref(key, before_comparison)? else {
            return Ok(None);
        };
        match declaration.shape() {
            CompositeShape::Union(_) => self
                .union_keys
                .get_with_work(declaration.key_ref(), before_comparison),
            CompositeShape::Record(_) | CompositeShape::Tuple(_) => Ok(Some(declaration.key_ref())),
        }
    }

    /// Resolve a member only after sealing, by internal handle or final key.
    /// Returns declaration position and the same retained descriptor and binding.
    pub fn union_member(
        &self,
        declaration: NodeKey,
        variant: VariantId,
    ) -> Option<(usize, &UnionMemberDeclaration)> {
        self.union_member_ref(&declaration, &variant)
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn union_member_ref(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
    ) -> Option<(usize, &UnionMemberDeclaration)> {
        match self.union_member_ref_with_work(declaration, variant, &mut || {
            Ok::<_, core::convert::Infallible>(())
        }) {
            Ok(member) => member,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    fn union_member_ref_with_work<E>(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<(usize, &UnionMemberDeclaration)>, E> {
        self.union_member_ref_with_comparison(
            declaration,
            variant,
            before,
            &mut |left, right| Ok(left.cmp(right)),
            &mut |left, right| Ok(left.cmp(right)),
        )
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn union_member_ref_with_comparison<E>(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare_node: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
        compare_variant: &mut impl FnMut(&VariantId, &VariantId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<(usize, &UnionMemberDeclaration)>, E> {
        let handle = self
            .union_handles
            .get_with_comparison(declaration, before, compare_node)?
            .unwrap_or(declaration);
        if self
            .union_keys
            .get_with_comparison(handle, before, compare_node)?
            .is_none()
        {
            return Ok(None);
        }
        let position = ordered_position(self.union_members.entries.len(), |index| {
            before()?;
            let ((key, member), _) = &self.union_members.entries[index];
            let order = compare_node(key, handle)?;
            if order.is_eq() {
                compare_variant(member, variant)
            } else {
                Ok(order)
            }
        })?;
        let Ok(position) = position else {
            return Ok(None);
        };
        let position = self.union_members.entries[position].1;
        let Some(declaration) =
            self.composites
                .get_with_comparison(handle, before, compare_node)?
        else {
            return Ok(None);
        };
        let CompositeShape::Union(members) = &declaration.shape else {
            return Ok(None);
        };
        Ok(members.get(position).map(|member| (position, member)))
    }

    /// Resolve an authored member name to its topology, before or after sealing.
    pub fn union_member_named(
        &self,
        declaration: NodeKey,
        name: &str,
    ) -> Option<(usize, &UnionMemberDeclaration)> {
        let Some(CompositeShape::Union(members)) = self.shape(declaration) else {
            return None;
        };
        members
            .iter()
            .enumerate()
            .find(|(_, member)| member.identifier() == name)
    }

    /// Whether `value_type` admits `value` under this environment's
    /// conformance, looking inside `Option` payloads and collection
    /// elements (FR-113 items 8 to 11).
    ///
    /// The walk is an explicit worklist. A composite is admitted by
    /// [`Self::composite_conforms`] and the walk stops there: its own members
    /// were admitted against its own declaration. A `Reference<T>` is admitted
    /// when the reference's object type [`Self::conforms`] to `T`. Every other
    /// leaf and each recorded payload or element type uses exact kernel
    /// membership; carried quantities additionally check their unit and
    /// carrier grid. Admission is never covariant over a type constructor. The answer carries no cause
    /// and charges no work: the callers that hold the value own its
    /// accounting. A refused reservation is an error, never `false`; the
    /// cause-carrying, event-by-event form is `admits_walk`.
    pub fn admits(
        &self,
        value_type: &ValueType,
        value: &Value,
    ) -> Result<bool, EnvironmentFailure> {
        Ok(self.admits_checked(value_type, value)?)
    }

    /// [`Self::admits`] with a control at each actual membership reservation.
    ///
    /// The callback sees the native request made by the membership walk when
    /// its worklist or retained path needs to grow. It can permit the request,
    /// or classify that request as `Allocation` or `Capacity` through the
    /// ordinary `EnvironmentFailure` result. The typed value is still walked
    /// and checked; this method does not accept a caller-constructed failure.
    /// Production callers use [`Self::admits`].
    pub fn admits_with_reservation(
        &self,
        value_type: &ValueType,
        value: &Value,
        decide: &impl Fn(StorageRequest) -> ReservationDecision,
    ) -> Result<bool, EnvironmentFailure> {
        let reservations = InjectedReservations { decide };
        self.admits_checked_with(value_type, value, &reservations)
            .map_err(EnvironmentFailure::from)
    }

    /// Check one supplied value with the caller's cumulative admission budget
    /// and original cancellation handle. Reuse `budget` and `arena` for later
    /// arguments in the same invocation, rooting each at its argument index.
    /// Successful membership is distinct from an invalid value or a stop.
    pub fn admit_supplied<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        cancel: &filament_exact::Cancel,
    ) -> Result<(), SuppliedAdmissionError<Cause>> {
        self.admit_supplied_with(
            expected,
            value,
            arena,
            at,
            budget,
            cancel,
            &GlobalReservations,
        )
    }

    /// Check a supplied value while observing and optionally denying each
    /// actual worklist reservation. A false response reports the measured
    /// request as an allocation failure at its membership locus. The callback
    /// is invoked only when storage must grow; ordinary callers use
    /// [`Self::admit_supplied`].
    pub fn admit_supplied_with_reservation<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        cancel: &filament_exact::Cancel,
        permit: &impl Fn(StorageRequest) -> bool,
    ) -> Result<(), SuppliedAdmissionError<Cause>> {
        self.admit_supplied_with(expected, value, arena, at, budget, cancel, permit)
    }

    fn admit_supplied_with<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        cancel: &filament_exact::Cancel,
        reservation: &impl ReservationPolicy,
    ) -> Result<(), SuppliedAdmissionError<Cause>> {
        self.admits_walk_observed(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                membership::MembershipBoundary::Event(event, locus) => {
                    budget.charge(event, locus, cancel)
                }
                membership::MembershipBoundary::AfterHelper(event, locus) => {
                    budget.check_cancel(event, locus, cancel)
                }
                membership::MembershipBoundary::RequiresQualification(family, event, locus) => {
                    budget.check_cancel(event, locus, cancel)?;
                    Err(SuppliedAdmissionError::UnsupportedHelper { family, locus })
                }
                membership::MembershipBoundary::NativeWork(_) => Ok(()),
            },
            reservation,
            membership::SequenceOccurrences::Admit,
        )
    }

    /// [`Self::admits`] reporting only the storage classifications its
    /// reservations can produce, for callers that map them to their own
    /// refusal.
    fn admits_checked(
        &self,
        value_type: &ValueType,
        value: &Value,
    ) -> Result<bool, StorageFailure> {
        self.admits_checked_with(value_type, value, &GlobalReservations)
    }

    /// Check membership through the same native owner used by closure and
    /// ordinary declaration admission, retaining original conformance policy.
    /// # Errors
    /// Returns the first caller or native storage failure; a semantic mismatch
    /// is `Ok(false)` and never a manufactured resource refusal.
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    pub fn admits_with_funding<E>(
        &self,
        expected: &ValueType,
        value: &Value,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, AdmissionWorkError<E>> {
        self.admits_native(expected, value, &NativeFunding::new(before))
            .map_err(FundingFailure::into_admission)
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn admits_native<E>(
        &self,
        expected: &ValueType,
        value: &Value,
        funding: &NativeFunding<'_, E>,
    ) -> Result<bool, FundingFailure<E>> {
        match self.admits_for_closure(expected, value, funding) {
            Ok(()) => Ok(true),
            Err(SlotFundingRefusal::Invalid(_)) => Ok(false),
            Err(SlotFundingRefusal::Funding(error)) => Err(error),
        }
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn admits_for_closure<E>(
        &self,
        expected: &ValueType,
        value: &Value,
        funding: &NativeFunding<'_, E>,
    ) -> Result<(), SlotFundingRefusal<E>> {
        self.admits_for_closure_observed(expected, value, funding, &mut |_, _| Ok(()))
    }

    #[implements("FR-113-AC-20")]
    fn admits_for_closure_observed<E>(
        &self,
        expected: &ValueType,
        value: &Value,
        funding: &NativeFunding<'_, E>,
        before: &mut impl FnMut(
            crate::supplied_membership::MembershipEvent,
            MembershipLocus,
        ) -> Result<(), E>,
    ) -> Result<(), SlotFundingRefusal<E>> {
        struct Reservations<'f, 'a, E> {
            funding: &'f NativeFunding<'a, E>,
            refusal: core::cell::RefCell<Option<FundingFailure<E>>>,
        }
        impl<E> ReservationPolicy for Reservations<'_, '_, E> {
            fn initialize(&self, bytes: usize) -> Result<(), StorageFailure> {
                self.funding
                    .initialize(filament_exact::ValueRetention::Kept, bytes)
                    .map_err(|error| {
                    *self.refusal.borrow_mut() = Some(error);
                    StorageFailure::Allocation(StorageRequest::new(bytes, StorageUnit::Bytes))
                })
            }

            fn initialize_payload(
                &self,
                retention: filament_exact::ValueRetention,
                bytes: usize,
            ) -> Result<(), StorageFailure> {
                self.funding.initialize(retention, bytes).map_err(|error| {
                    *self.refusal.borrow_mut() = Some(error);
                    StorageFailure::Allocation(StorageRequest::new(bytes, StorageUnit::Bytes))
                })
            }

            fn permit(&self, _: StorageRequest) -> bool {
                true
            }

            #[implements("FR-106-AC-17")]
            fn check_reservation(
                &self,
                request: StorageRequest,
                bytes: usize,
                moved: usize,
            ) -> Result<(), StorageFailure> {
                let admitted = self
                    .funding
                    .work(moved)
                    .and_then(|()| self.funding.allocation(bytes));
                match admitted {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        *self.refusal.borrow_mut() = Some(error);
                        Err(StorageFailure::Allocation(request))
                    }
                }
            }
        }
        let reservation = Reservations {
            funding,
            refusal: core::cell::RefCell::new(None),
        };
        funding.work(1)?;
        let mut arena = MembershipPathArena::scoped();
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let result = self.admits_walk_with_closure_funding(
            expected,
            value,
            &mut arena,
            at,
            funding,
            &reservation,
            before,
        );
        let refusal = reservation.refusal.into_inner();
        match refusal {
            Some(error) => Err(SlotFundingRefusal::Funding(error)),
            None => result,
        }
    }

    fn admits_checked_with(
        &self,
        value_type: &ValueType,
        value: &Value,
        reservation: &impl ReservationPolicy,
    ) -> Result<bool, StorageFailure> {
        let mut arena = MembershipPathArena::scoped();
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        match self.admits_walk::<InvalidMembershipCause>(
            value_type,
            value,
            &mut arena,
            at,
            &mut |_, _| Ok(()),
            reservation,
            membership::SequenceOccurrences::Refuse,
        ) {
            Ok(()) => Ok(true),
            Err(SuppliedAdmissionError::Invalid { .. }) => Ok(false),
            Err(SuppliedAdmissionError::Allocation { request, .. }) => {
                Err(StorageFailure::Allocation(request))
            }
            Err(SuppliedAdmissionError::Capacity { request, .. }) => {
                Err(StorageFailure::Capacity(request))
            }
            // `admits_walk` invokes the callback only for event requests;
            // this call passes `|_, _| Ok(())`, and its wrapper ignores every
            // qualification boundary. It cannot construct any of these three
            // supplied-only stops. This arm only exhausts the shared type.
            Err(
                SuppliedAdmissionError::Limit { .. }
                | SuppliedAdmissionError::Cancelled { .. }
                | SuppliedAdmissionError::UnsupportedHelper { .. },
            ) => Err(StorageFailure::Capacity(StorageRequest::new(
                0,
                StorageUnit::AdditionalElements,
            ))),
        }
    }

    /// Check a type named outside a declaration (a parameter or result type):
    /// every `Composite` key names an admitted composite declaration,
    /// every `Reference<T>` names an admitted model object type, and populations
    /// are refused. IEEE-bearing set, bag and ordered-set elements are admitted
    /// unless the element type also contains a `Map` at any depth.
    /// Enum declarations are checked against the filament-spec-language checker's
    /// admitted scope; this environment does not hold or check them.
    /// Storage failures retain the native reservation request and allocate no
    /// diagnostic payload. The environment and input remain unchanged.
    pub fn try_check_type(&self, value_type: &ValueType) -> Result<(), TypeCheckError> {
        match self.walk_type_refusal(
            value_type,
            &mut |_| Ok::<(), StorageFailure>(()),
            &FallibleTypeStorage(&GlobalReservations),
        )? {
            None => Ok(()),
            Some(refusal) => Err(TypeCheckError::Refused(IllTyped {
                cause: refusal.cause(),
            })),
        }
    }

    /// Whether `value_type` contains `Float32` or `Float64` at any depth,
    /// through record and tuple declarations included.
    pub fn contains_ieee(&self, value_type: &ValueType) -> bool {
        let mut visited = BTreeSet::new();
        let mut pending = vec![value_type];
        while let Some(value_type) = pending.pop() {
            match value_type {
                ValueType::Float(_) => return true,
                ValueType::Option(payload) => pending.push(payload),
                ValueType::Collection(collection) => pending.push(collection.element()),
                ValueType::Map(map) => pending.push(map.values()),
                ValueType::Composite(key) => {
                    if !visited.insert(key) {
                        continue;
                    }
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            pending.extend(fields.iter().map(FieldDeclaration::value_type));
                        }
                        Some(CompositeShape::Tuple(positions)) => pending.extend(positions),
                        // Every member is inspected, including alternatives no
                        // value ever selects.
                        Some(CompositeShape::Union(members)) => {
                            for member in members {
                                pending.extend(&member.positions);
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        false
    }

    /// Whether `value_type` contains a `Map` link at any depth, through
    /// record, tuple and union declarations included.
    fn contains_map_walk<S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<bool, E> {
        let mut visited: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Map(_) => return Ok(true),
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Composite(key) => {
                    if visited.contains_key(&key) {
                        continue;
                    }
                    visited.insert_with(key, (), |entries| storage.reserve(entries, 1))?;
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            for field in fields {
                                storage.push(&mut pending, field.value_type())?;
                            }
                        }
                        Some(CompositeShape::Tuple(positions)) => {
                            for position in positions {
                                storage.push(&mut pending, position)?;
                            }
                        }
                        Some(CompositeShape::Union(members)) => {
                            for member in members {
                                charge(1)?;
                                charge(member.positions.len())?;
                                for position in &member.positions {
                                    storage.push(&mut pending, position)?;
                                }
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        Ok(false)
    }

    fn contains_ieee_walk<S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<bool, E> {
        let mut visited: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Float(_) => return Ok(true),
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Map(map) => storage.push(&mut pending, map.values())?,
                ValueType::Composite(key) => {
                    if visited.contains_key(&key) {
                        continue;
                    }
                    visited.insert_with(key, (), |entries| storage.reserve(entries, 1))?;
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            for field in fields {
                                storage.push(&mut pending, field.value_type())?;
                            }
                        }
                        Some(CompositeShape::Tuple(positions)) => {
                            for position in positions {
                                storage.push(&mut pending, position)?;
                            }
                        }
                        Some(CompositeShape::Union(members)) => {
                            charge(members.len())?;
                            for member in members {
                                charge(member.positions.len())?;
                                for ty in &member.positions {
                                    storage.push(&mut pending, ty)?;
                                }
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        Ok(false)
    }

    fn type_refusal_admission<R: ReservationPolicy>(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Admission<()>,
        reserve: &R,
    ) -> Admission<Option<DeclarationCause>> {
        self.walk_type_refusal(value_type, charge, &FallibleTypeStorage(reserve))?
            .map(|refusal| refusal.into_declaration(reserve))
            .transpose()
    }

    fn walk_type_refusal<'a, S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &'a ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<Option<TypeRefusal<'a>>, E> {
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Composite(key)
                    if !self
                        .composites
                        .contains_key(self.union_handles.get(key).unwrap_or(key)) =>
                {
                    return Ok(Some(TypeRefusal::UnknownDeclaration(key)));
                }
                ValueType::Reference(key) if !self.object_types.contains_key(key) => {
                    return Ok(Some(TypeRefusal::Type(IllTypedCause::TypeMismatch)));
                }
                ValueType::Population(_) => {
                    return Ok(Some(TypeRefusal::Type(IllTypedCause::OperatorIneligible)));
                }
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    if collection.kind() != CollectionKind::Sequence
                        && self.contains_map_walk(collection.element(), charge, storage)?
                        && self.contains_ieee_walk(collection.element(), charge, storage)?
                    {
                        return Ok(Some(TypeRefusal::Type(IllTypedCause::OperatorIneligible)));
                    }
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Map(map) => storage.push(&mut pending, map.values())?,
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference => {}
            }
        }
        Ok(None)
    }

    fn check_member_types<R: ReservationPolicy>(
        &self,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<()> {
        for declaration in self.composites.values() {
            let mut check = |ty: &ValueType, metered: bool| -> Admission<()> {
                let mut charge = |units| {
                    if metered {
                        budget.charge(units).map_err(EnvironmentFailure::Limit)
                    } else {
                        Ok(())
                    }
                };
                if let Some(cause) = self.type_refusal_admission(ty, &mut charge, reserve)? {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause,
                    }));
                }
                Ok(())
            };
            match &declaration.shape {
                CompositeShape::Record(fields) => {
                    for field in fields {
                        check(field.value_type(), false)?;
                    }
                }
                CompositeShape::Tuple(positions) => {
                    for ty in positions {
                        check(ty, false)?;
                    }
                }
                CompositeShape::Union(members) => {
                    // Charge the original declaration/member/position events before growth.
                    for member in members {
                        budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                        budget
                            .charge(member.positions.len())
                            .map_err(EnvironmentFailure::Limit)?;
                        for ty in &member.positions {
                            if let Some(cause) = self.type_refusal_admission(
                                ty,
                                &mut |units| {
                                    budget.charge(units).map_err(EnvironmentFailure::Limit)
                                },
                                reserve,
                            )? {
                                return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                                    declaration: try_clone_str(&declaration.name, reserve)?,
                                    cause,
                                }));
                            }
                        }
                    }
                }
            }
        }
        for declaration in self.object_types.values() {
            for field in &declaration.attributes {
                if let Some(cause) =
                    self.type_refusal_admission(field.value_type(), &mut |_| Ok(()), reserve)?
                {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause,
                    }));
                }
            }
        }
        Ok(())
    }

    /// The recursion-rule edges leaving one declaration.
    fn edges<'a, R: ReservationPolicy>(
        declaration: &'a CompositeDeclaration,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<Vec<Edge<'a>>> {
        let mut members: Vec<(&ValueType, bool, bool)> = Vec::new();
        match &declaration.shape {
            CompositeShape::Record(fields) => {
                for field in fields {
                    try_push(
                        &mut members,
                        (
                            field.value_type(),
                            true,
                            field.presence() == Presence::Optional,
                        ),
                        reserve,
                    )?;
                }
            }
            CompositeShape::Union(union_members) => {
                for member in union_members {
                    budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                    budget
                        .charge(member.positions.len())
                        .map_err(EnvironmentFailure::Limit)?;
                    for ty in &member.positions {
                        try_push(&mut members, (ty, true, false), reserve)?;
                    }
                }
            }
            CompositeShape::Tuple(positions) => {
                for ty in positions {
                    try_push(&mut members, (ty, false, false), reserve)?;
                }
            }
        }
        let mut edges = Vec::new();
        for (value_type, named, escapes) in members {
            let union = matches!(declaration.shape, CompositeShape::Union(_));
            if union {
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
            }
            let mut pending = Vec::new();
            try_push(&mut pending, (value_type, escapes), reserve)?;
            let mut first = true;
            while let Some((value_type, escapes)) = pending.pop() {
                if union && !first {
                    budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                }
                first = false;
                match value_type {
                    ValueType::Composite(target) => try_push(
                        &mut edges,
                        Edge {
                            target,
                            named,
                            escapes,
                        },
                        reserve,
                    )?,
                    ValueType::Option(payload) => try_push(&mut pending, (payload, true), reserve)?,
                    ValueType::Collection(collection) => try_push(
                        &mut pending,
                        (
                            collection.element(),
                            escapes || collection.bound().is_none_or(|bound| bound.minimum() == 0),
                        ),
                        reserve,
                    )?,
                    ValueType::Map(map) => try_push(
                        &mut pending,
                        (
                            map.values(),
                            escapes || map.bound().is_none_or(|bound| bound.minimum() == 0),
                        ),
                        reserve,
                    )?,
                    ValueType::Boolean
                    | ValueType::Integer
                    | ValueType::Int(_)
                    | ValueType::Rational(_)
                    | ValueType::Decimal(_)
                    | ValueType::Float(_)
                    | ValueType::Quantity(_)
                    | ValueType::BoundedQuantity(_)
                    | ValueType::CarriedQuantity(_)
                    | ValueType::Text(_)
                    | ValueType::Bytes
                    | ValueType::JsonObject
                    | ValueType::String
                    | ValueType::Uuid
                    | ValueType::Timestamp
                    | ValueType::Enum(_)
                    | ValueType::Reference(_)
                    | ValueType::ClockReference
                    | ValueType::Population(_) => {}
                }
            }
        }
        Ok(edges)
    }

    /// Refuse the first cycle, in declaration-key order, of one recursion-rule
    /// subgraph.
    fn check_recursion<R: ReservationPolicy>(
        &self,
        subgraph: RecursionEdges,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<()> {
        let mut graph: OrderedIndex<&NodeKey, Vec<&NodeKey>> = OrderedIndex::default();
        for declaration in self.composites.values() {
            if matches!(declaration.shape, CompositeShape::Union(_)) {
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
            }
            let mut targets = Vec::new();
            for edge in Self::edges(declaration, budget, reserve)? {
                let included = match subgraph {
                    RecursionEdges::Unnamed => !edge.named,
                    RecursionEdges::NonEscaping => !edge.escapes,
                };
                if included {
                    try_push(&mut targets, edge.target, reserve)?;
                }
            }
            graph.try_insert(&declaration.key, targets, reserve)?;
        }
        let name = |key: &NodeKey| {
            self.composites
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        let mut finished: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut active: OrderedIndex<&NodeKey, usize> = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in graph.keys() {
            if matches!(
                self.composites.get(*root).map(|d| &d.shape),
                Some(CompositeShape::Union(_))
            ) {
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
            }
            if finished.contains_key(root) {
                continue;
            }
            try_push(&mut path, (*root, 0), reserve)?;
            active.try_insert(*root, 0, reserve)?;
            while let Some((node, next)) = path.last_mut() {
                if matches!(
                    self.composites.get(*node).map(|d| &d.shape),
                    Some(CompositeShape::Union(_))
                ) {
                    budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                }
                let node = *node;
                let Some(target) = graph
                    .get(&node)
                    .and_then(|targets| targets.get(*next))
                    .copied()
                else {
                    finished.try_insert(node, (), reserve)?;
                    active.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                if let Some(&start) = active.get(&target) {
                    if matches!(
                        self.composites.get(target).map(|d| &d.shape),
                        Some(CompositeShape::Union(_))
                    ) {
                        budget
                            .charge(path.len() - start + 1)
                            .map_err(EnvironmentFailure::Limit)?;
                    }
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        try_push(&mut cycle, try_clone_str(name(key), reserve)?, reserve)?;
                    }
                    try_push(&mut cycle, try_clone_str(name(target), reserve)?, reserve)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(name(target), reserve)?,
                        cause: DeclarationCause::Recursion {
                            edges: subgraph,
                            cycle,
                        },
                    }));
                }
                if !finished.contains_key(&target) {
                    active.try_insert(target, path.len(), reserve)?;
                    try_push(&mut path, (target, 0), reserve)?;
                }
            }
        }
        Ok(())
    }

    /// Every composite's direct supertypes name admitted composites, and the
    /// separate composite-generalization graph is acyclic. The explicit DFS
    /// stack keeps admission safe for arbitrarily deep authored chains; each
    /// followed edge consumes the same bounded work budget as object ancestry.
    fn check_composite_supertypes<R: ReservationPolicy>(
        &self,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<()> {
        let name = |key: &NodeKey| {
            self.composites
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        for declaration in self.composites.values() {
            let is_union = matches!(declaration.shape, CompositeShape::Union(_));
            for supertype in &declaration.supertypes {
                let Some(target) = self.composites.get(supertype) else {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause: DeclarationCause::UnknownDeclaration(try_clone_node(
                            supertype, reserve,
                        )?),
                    }));
                };
                // FR-115: a union takes no part in composite generalization,
                // neither as a subtype nor as a supertype.
                if is_union || matches!(target.shape, CompositeShape::Union(_)) {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
                    }));
                }
            }
        }
        let mut finished: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut on_path: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in self.composites.keys() {
            if finished.contains_key(&root) {
                continue;
            }
            try_push(&mut path, (root, 0), reserve)?;
            on_path.try_insert(root, (), reserve)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let Some(target) = self
                    .composites
                    .get(node)
                    .and_then(|declaration| declaration.supertypes.get(*next))
                else {
                    finished.try_insert(node, (), reserve)?;
                    on_path.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                if on_path.contains_key(&target) {
                    let start = path
                        .iter()
                        .position(|(on_path, _)| *on_path == target)
                        .unwrap_or_default();
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        try_push(&mut cycle, try_clone_str(name(key), reserve)?, reserve)?;
                    }
                    try_push(&mut cycle, try_clone_str(name(target), reserve)?, reserve)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(name(target), reserve)?,
                        cause: DeclarationCause::CompositeGeneralizationCycle { cycle },
                    }));
                }
                if !finished.contains_key(&target) {
                    on_path.try_insert(target, (), reserve)?;
                    try_push(&mut path, (target, 0), reserve)?;
                }
            }
        }
        Ok(())
    }

    /// Build the proper-ancestor closure for each admitted composite in
    /// post-order. The retained vectors are sorted so conformance is a bounded
    /// binary search and duplicate paths to one ancestor count only once.
    fn compute_composite_ancestors<R: ReservationPolicy>(
        &self,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<OrderedIndex<NodeKey, Vec<NodeKey>>> {
        let mut ancestry = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in self.composites.keys() {
            if ancestry.contains_key(root) {
                continue;
            }
            try_push(&mut path, (root, 0), reserve)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let declaration = self.composites.get(node).expect("validated composite key");
                if let Some(target) = declaration.supertypes.get(*next) {
                    *next += 1;
                    if !ancestry.contains_key(target) {
                        try_push(&mut path, (target, 0), reserve)?;
                    }
                    continue;
                }
                path.pop();
                let mut ancestors = Vec::new();
                for supertype in &declaration.supertypes {
                    let further = ancestry.get(supertype).map_or(&[][..], Vec::as_slice);
                    budget
                        .charge(further.len().saturating_add(1))
                        .map_err(EnvironmentFailure::Limit)?;
                    try_push(&mut ancestors, try_clone_node(supertype, reserve)?, reserve)?;
                    reserve_elements(&mut ancestors, further.len(), reserve)?;
                    for ancestor in further {
                        ancestors.push(try_clone_node(ancestor, reserve)?);
                    }
                }
                if !ancestors.is_empty() {
                    let gathered = ancestors.len();
                    let doublings = usize::try_from(gathered.max(1).ilog2())
                        .unwrap_or(usize::MAX)
                        .saturating_add(1);
                    budget
                        .charge(gathered.saturating_mul(doublings))
                        .map_err(EnvironmentFailure::Limit)?;
                    ancestors.sort_unstable();
                    ancestors.dedup();
                }
                ancestry.try_insert(try_clone_node(node, reserve)?, ancestors, reserve)?;
            }
        }
        Ok(ancestry)
    }

    /// Ensure every composite conformance walk follows no more distinct
    /// ancestor edges than the configured `ancestor_steps` ceiling.
    fn check_composite_ancestor_steps(&self, limit: u64) -> Result<(), EnvironmentLimit> {
        for declaration in self.composites.values() {
            let followed = self
                .composite_ancestry
                .get(&declaration.key)
                .into_iter()
                .flatten()
                .filter_map(|ancestor| self.composites.get(ancestor))
                .fold(
                    u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX),
                    |total, ancestor| {
                        total.saturating_add(
                            u64::try_from(ancestor.supertypes.len()).unwrap_or(u64::MAX),
                        )
                    },
                );
            if followed > limit {
                return Err(EnvironmentLimit::new(
                    EnvironmentLimitKind::AncestorSteps,
                    limit,
                    u128::from(limit) + 1,
                ));
            }
        }
        Ok(())
    }

    /// Every object type's own declared `supertypes`, keyed by its own key
    /// every entry must itself name an admitted object
    /// type, and the whole graph must be acyclic -- refuses the first cycle
    /// found, in declaration-key order, exactly as [`Self::check_recursion`]
    /// does for the separate field-containment graph.
    ///
    /// Each type is marked while it is on the walk's path, so a back edge is
    /// found without scanning the path, and `budget` is charged each edge
    /// the walk follows.
    fn check_supertypes<R: ReservationPolicy>(
        &self,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<()> {
        let name = |key: &EffectiveId| {
            self.object_types
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        for declaration in self.object_types.values() {
            for supertype in &declaration.supertypes {
                if !self.object_types.contains_key(supertype) {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause: DeclarationCause::UnknownObjectType(try_clone_effective(
                            supertype, reserve,
                        )?),
                    }));
                }
            }
        }
        let mut finished: OrderedIndex<&EffectiveId, ()> = OrderedIndex::default();
        let mut on_path: OrderedIndex<&EffectiveId, ()> = OrderedIndex::default();
        let mut path: Vec<(&EffectiveId, usize)> = Vec::new();
        for root in self.object_types.keys() {
            if finished.contains_key(&root) {
                continue;
            }
            try_push(&mut path, (root, 0), reserve)?;
            on_path.try_insert(root, (), reserve)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let Some(target) = self
                    .object_types
                    .get(node)
                    .and_then(|declaration| declaration.supertypes.get(*next))
                else {
                    finished.try_insert(node, (), reserve)?;
                    on_path.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                budget.charge(1).map_err(EnvironmentFailure::Limit)?;
                if on_path.contains_key(&target) {
                    // Found once, on the refusal path only.
                    let start = path
                        .iter()
                        .position(|(on_path, _)| *on_path == target)
                        .unwrap_or_default();
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        try_push(&mut cycle, try_clone_str(name(key), reserve)?, reserve)?;
                    }
                    try_push(&mut cycle, try_clone_str(name(target), reserve)?, reserve)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(name(target), reserve)?,
                        cause: DeclarationCause::GeneralizationCycle { cycle },
                    }));
                }
                if !finished.contains_key(&target) {
                    on_path.try_insert(target, (), reserve)?;
                    try_push(&mut path, (target, 0), reserve)?;
                }
            }
        }
        Ok(())
    }

    /// Every object type's own proper ancestor set, transitively closed over
    /// the admitted (already known acyclic, see [`Self::check_supertypes`])
    /// supertypes graph. An explicit stack, never native recursion, mirroring
    /// [`Self::check_recursion`]'s own bounded walk: a node's ancestors are
    /// folded in only after every direct supertype's own ancestors are
    /// already known (a post-order finish), so each node is visited once and
    /// the walk is bounded by the object-type count, not call-stack depth.
    ///
    /// Each type's set is a copy of its supertypes' sets, so the whole
    /// closure costs the sum of every type's ancestor count; `budget` is
    /// charged that, a supertype and its ancestors at a time, before the
    /// copy is made.
    #[implements(
        "FR-108-AC-1",
        "FR-108-AC-3",
        "FR-108-AC-4",
        "FR-110-AC-3",
        "FR-110-AC-6"
    )]
    fn compute_ancestors<R: ReservationPolicy>(
        &self,
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<Ancestry> {
        // Positions are `u32`: a package with more object types than that
        // could never be flattened within any budget either. Flattening
        // charges at least one unit a type, so the count is the least the
        // budget would have to reach.
        if u32::try_from(self.object_types.len()).is_err() {
            let types = u128::try_from(self.object_types.len()).unwrap_or(u128::MAX);
            return Err(EnvironmentFailure::Limit(EnvironmentLimit::new(
                EnvironmentLimitKind::WorkUnits,
                budget.limit,
                types.max(u128::from(budget.limit) + 1),
            )));
        }
        let mut positions = OrderedIndex::default();
        for (key, position) in self.object_types.keys().zip(0_u32..) {
            positions.try_insert(try_clone_effective(key, reserve)?, position, reserve)?;
        }
        let mut ancestors: Vec<Option<Vec<u32>>> = Vec::new();
        reserve_elements(&mut ancestors, self.object_types.len(), reserve)?;
        ancestors.resize_with(self.object_types.len(), || None);
        let finished = |ancestors: &[Option<Vec<u32>>], position: u32| {
            ancestors
                .get(position as usize)
                .is_some_and(Option::is_some)
        };
        struct Frame {
            position: u32,
            next: usize,
            parents: Vec<u32>,
        }
        let mut path = Vec::new();
        for position in positions.values().copied() {
            if finished(&ancestors, position) {
                continue;
            }
            try_push(
                &mut path,
                Frame {
                    position,
                    next: 0,
                    parents: Vec::new(),
                },
                reserve,
            )?;
            while let Some(frame) = path.last_mut() {
                let target = self
                    .object_types
                    .value_at(frame.position as usize)
                    .and_then(|node| node.supertypes.get(frame.next));
                if let Some(target) = target {
                    frame.next += 1;
                    let Some(position) = positions.get(target).copied() else {
                        continue;
                    };
                    try_push(&mut frame.parents, position, reserve)?;
                    if !finished(&ancestors, position) {
                        try_push(
                            &mut path,
                            Frame {
                                position,
                                next: 0,
                                parents: Vec::new(),
                            },
                            reserve,
                        )?;
                    }
                    continue;
                }
                if let Some(frame) = path.pop() {
                    let own = Self::own_ancestors(&frame.parents, &ancestors, budget, reserve)?;
                    if let Some(slot) = ancestors.get_mut(frame.position as usize) {
                        *slot = Some(own);
                    }
                }
            }
        }
        let mut complete = Vec::new();
        reserve_elements(&mut complete, ancestors.len(), reserve)?;
        complete.extend(ancestors.into_iter().map(Option::unwrap_or_default));
        Ok(Ancestry {
            positions,
            ancestors: complete,
        })
    }

    /// A node's proper ancestors, ascending, from its direct supertypes'
    /// finished sets. `budget` is charged each supertype plus its ancestor
    /// count before that set is copied; with several supertypes, the
    /// gathered positions are sorted and deduplicated once, and that sort
    /// is charged too (`k` units a doubling of the `k` gathered).
    /// `parents` retains declared order and duplicate direct edges.
    #[implements("FR-108-AC-1", "FR-108-AC-4", "FR-110-AC-3", "FR-110-AC-6")]
    fn own_ancestors<R: ReservationPolicy>(
        parents: &[u32],
        ancestors: &[Option<Vec<u32>>],
        budget: &mut WorkBudget,
        reserve: &R,
    ) -> Admission<Vec<u32>> {
        let mut own: Vec<u32> = Vec::new();
        for position in parents.iter().copied() {
            let further = ancestors
                .get(position as usize)
                .and_then(Option::as_deref)
                .unwrap_or_default();
            budget
                .charge(further.len().saturating_add(1))
                .map_err(EnvironmentFailure::Limit)?;
            try_push(&mut own, position, reserve)?;
            try_extend_clone(&mut own, further, reserve)?;
        }
        match parents.len() {
            // No supertype, or one: its set is already ascending, and only
            // its own position needs placing.
            0 => {}
            1 => {
                own.rotate_left(1);
                if let Some(position) = own.pop() {
                    if let Err(at) = own.binary_search(&position) {
                        own.insert(at, position);
                    }
                }
            }
            _ => {
                let gathered = own.len();
                let doublings = usize::try_from(gathered.max(1).ilog2())
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                budget
                    .charge(gathered.saturating_mul(doublings))
                    .map_err(EnvironmentFailure::Limit)?;
                own.sort_unstable();
                own.dedup();
            }
        }
        Ok(own)
    }

    /// Stop at the first object type, in key order, whose FSL FR-082 conformance
    /// walk follows more than `limit` `supertypes` edges: an
    /// [`EnvironmentLimitKind::AncestorSteps`] limit whose actual counter is
    /// the ceiling plus one, the edge the walk would stop at. The model's
    /// walk from `S` (`ModelIndex::conforms`) follows each declared edge of
    /// `S` and of each distinct ancestor once, and stops early only when it
    /// meets its target, so that sum is the most any walk from `S` follows.
    /// Admitting only types within `limit` makes every walk from an admitted
    /// type complete under the same ceiling at evaluation.
    #[implements("FR-108-AC-4", "FR-110-AC-2")]
    fn check_ancestor_steps(&self, limit: u64) -> Result<(), EnvironmentLimit> {
        let edges = |position: u32| {
            self.object_types
                .value_at(position as usize)
                .map(|declaration| u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX))
        };
        for (position, declaration) in self.object_types.values().enumerate() {
            let own = u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX);
            let followed = self
                .ancestry
                .ancestors
                .get(position)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|position| edges(*position))
                .fold(own, |total, edges| total.saturating_add(edges));
            if followed > limit {
                return Err(EnvironmentLimit::new(
                    EnvironmentLimitKind::AncestorSteps,
                    limit,
                    u128::from(limit) + 1,
                ));
            }
        }
        Ok(())
    }

    /// Refuse the first object-type field, in key then declaration order,
    /// whose `redefines` names no field of a proper ancestor of its owner
    /// (QSpec FR-151: the target must be inherited by the owning type).
    fn check_redefinitions<R: ReservationPolicy>(
        &self,
        table: &FieldTable<'_>,
        reserve: &R,
    ) -> Admission<()> {
        for declaration in self.object_types.values() {
            for target in declaration
                .attributes
                .iter()
                .filter_map(FieldDeclaration::redefines)
            {
                let inherited = self.ancestry.is_ancestor(&declaration.key, &target.owner)
                    && table.position(target).is_some();
                if !inherited {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: try_clone_str(&declaration.name, reserve)?,
                        cause: DeclarationCause::RedefinitionTarget(try_clone_field_ref(
                            target, reserve,
                        )?),
                    }));
                }
            }
        }
        Ok(())
    }

    /// The first field `attribute` stands in for that it widens: `deref(r).f`
    /// through that field's owner reads `attribute`'s slot, so its presence
    /// must be required where that field's is, and every value its type
    /// admits that field's type must admit ([`Self::narrows`]). Otherwise
    /// the read would yield a value its checked type does not describe.
    fn widened<R: ReservationPolicy>(
        &self,
        index: usize,
        slots: &[AttributeSlot],
        table: &FieldTable<'_>,
        reserve: &R,
    ) -> Admission<Option<FieldRef>> {
        let Some(attribute) = slots.get(index) else {
            return Ok(None);
        };
        let Some(field) = table.field(attribute.identity) else {
            return Ok(None);
        };
        let found = attribute.members.iter().find(|member| {
            table.field(**member).is_some_and(|redefined| {
                (field.presence == Presence::Optional && redefined.presence == Presence::Required)
                    || !self.narrows(&field.value_type, &redefined.value_type)
            })
        });
        match found {
            Some(member) => table.reference(*member, reserve),
            None => Ok(None),
        }
    }

    /// Whether every value `narrower` admits, `wider` admits *and*
    /// evaluation's `ValueType::admits` accepts a value of `narrower` where
    /// `wider` is declared: the same type, an `Int` interval within
    /// `Integer` or a wider interval, or a reference to a subtype of the
    /// parent reference's object type. Other pairs are refused.
    fn narrows(&self, narrower: &ValueType, wider: &ValueType) -> bool {
        match (narrower, wider) {
            (narrower, wider) if narrower == wider => true,
            (ValueType::Int(_), ValueType::Integer) => true,
            (ValueType::Int(inner), ValueType::Int(outer)) => {
                outer.contains(inner.lower()) && outer.contains(inner.upper())
            }
            (ValueType::Reference(sub), ValueType::Reference(sup)) => self.conforms_ref(sub, sup),
            _ => false,
        }
    }

    /// Every object type's effective attribute set, flattened once.
    ///
    /// This applies QSpec FR-151's phase-4 redefinition result
    /// (`filament.model.normalize.redefine/v1`) to the `redefines` links a
    /// producer copies from the normalized domain package: a redefined field
    /// stays declared but is hidden in every type that also has its
    /// redefiner; when several redefinitions of one field reach a type, only
    /// the one whose owner is a proper descendant of every other stays
    /// exposed, and it stands for the others' slots too. Two exposed
    /// attributes that still stand for one field conflict
    /// ([`DeclarationCause::RedefinitionConflict`]), and two exposed
    /// attributes of one name are two fields, not a redefinition
    /// ([`DeclarationCause::DuplicateMember`]).
    ///
    /// Types are flattened supertypes first (an explicit post-order stack),
    /// each from its own fields and its direct supertypes' finished sets, so
    /// no type re-walks its ancestors and an inherited attribute is shared,
    /// not copied. `budget` is charged every attribute and lineage field a
    /// type's flattening reads.
    fn compute_effective<R: ReservationPolicy>(
        &self,
        table: &FieldTable<'_>,
        budget: &mut WorkBudget,
        reserve: &R,
        check_widening: bool,
    ) -> Admission<EffectiveStorage> {
        let mut effective: OrderedIndex<EffectiveId, Vec<usize>> = OrderedIndex::default();
        let mut slots = Vec::new();
        let mut scratch = Scratch::new(table.len(), table.name_count(), reserve, check_widening)?;
        for (root, declaration) in &self.object_types {
            if effective.contains_key(root) {
                continue;
            }
            let mut path: Vec<(&ObjectTypeDeclaration, usize)> = Vec::new();
            try_push(&mut path, (declaration, 0), reserve)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                if let Some(supertype) = node.supertypes.get(*next) {
                    *next += 1;
                    if !effective.contains_key(supertype) {
                        if let Some(general) = self.object_types.get(supertype) {
                            try_push(&mut path, (general, 0), reserve)?;
                        }
                    }
                    continue;
                }
                path.pop();
                let attributes = match self.flatten(
                    node,
                    &effective,
                    table,
                    &mut scratch,
                    budget,
                    &mut slots,
                    reserve,
                ) {
                    Ok(attributes) => attributes,
                    Err(stopped) => return Err(stopped.at(&node.name, reserve)?),
                };
                effective.try_insert(
                    try_clone_effective(&node.key, reserve)?,
                    attributes,
                    reserve,
                )?;
            }
        }
        Ok(EffectiveStorage {
            index: effective,
            slots,
        })
    }

    /// One object type's effective attribute set, from its own fields and
    /// its direct supertypes' already flattened sets.
    ///
    /// Every attribute standing for a common field is one redefinition
    /// group (a union-find over the fields their lineages name). A group of
    /// one is kept as it is. A larger group keeps only the attribute whose
    /// owner is a proper descendant of every other member's owner, with the
    /// members' lineages merged into it; a group with no such member is
    /// QSpec FR-151's conflict.
    fn flatten<R: ReservationPolicy>(
        &self,
        declaration: &ObjectTypeDeclaration,
        effective: &OrderedIndex<EffectiveId, Vec<usize>>,
        table: &FieldTable<'_>,
        scratch: &mut Scratch,
        budget: &mut WorkBudget,
        slots: &mut Vec<AttributeSlot>,
        reserve: &R,
    ) -> Result<Vec<usize>, Stopped> {
        scratch.next_type();
        let mut candidates: Vec<usize> = Vec::new();
        let mut fresh: Vec<bool> = Vec::new();
        for (field_index, field) in declaration.attributes.iter().enumerate() {
            let attribute = own_attribute(
                &declaration.key,
                field_index,
                field,
                table,
                budget,
                slots,
                reserve,
            )?;
            if let Some(slot) = slots.get(attribute) {
                scratch.claim_identity(slot.identity, candidates.len());
            }
            try_push(&mut candidates, attribute, reserve)?;
            try_push(&mut fresh, true, reserve)?;
        }
        for supertype in &declaration.supertypes {
            let inherited = effective.get(supertype).map_or(&[][..], Vec::as_slice);
            budget.charge(inherited.len())?;
            for &attribute in inherited {
                // A diamond passes one field down two paths: keep it once,
                // with both paths' lineages when they differ.
                let Some(inherited_slot) = slots.get(attribute) else {
                    continue;
                };
                match scratch.identity(inherited_slot.identity) {
                    None => {
                        scratch.claim_identity(inherited_slot.identity, candidates.len());
                        try_push(&mut candidates, attribute, reserve)?;
                        try_push(&mut fresh, false, reserve)?;
                    }
                    Some(kept) => {
                        let Some(&existing) = candidates.get(kept) else {
                            continue;
                        };
                        budget.charge(inherited_slot.members.len())?;
                        if existing == attribute
                            || slots
                                .get(existing)
                                .is_some_and(|slot| slot.members == inherited_slot.members)
                        {
                            continue;
                        }
                        let merged =
                            merge(existing, [existing, attribute], slots, budget, reserve)?;
                        if let (Some(slot), Some(flag)) =
                            (candidates.get_mut(kept), fresh.get_mut(kept))
                        {
                            *slot = merged;
                            *flag = true;
                        }
                    }
                }
            }
        }

        let mut groups = UnionFind::new(candidates.len(), reserve)?;
        for (index, &attribute) in candidates.iter().enumerate() {
            let Some(slot) = slots.get(attribute) else {
                continue;
            };
            budget.charge(slot.members.len())?;
            for &member in &slot.members {
                match scratch.holder(member) {
                    Some(holder) => groups.union(holder, index, member),
                    None => scratch.hold(member, index),
                }
            }
        }

        let mut members_of: OrderedIndex<usize, Vec<usize>> = OrderedIndex::default();
        let mut roots = Vec::new();
        for index in 0..candidates.len() {
            let root = groups.find(index);
            try_push(&mut roots, root, reserve)?;
            if groups.size(root) > 1 {
                if let Some(members) = members_of.get_mut(&root) {
                    try_push(members, index, reserve)?;
                } else {
                    let mut members = Vec::new();
                    try_push(&mut members, index, reserve)?;
                    members_of.try_insert(root, members, reserve)?;
                }
            }
        }
        // Each group's surviving position, and its (possibly merged) attribute.
        let mut survivors: OrderedIndex<usize, (usize, usize)> = OrderedIndex::default();
        for (root, members) in &members_of {
            budget.charge(members.len())?;
            let owner = |index: usize| {
                candidates
                    .get(index)
                    .and_then(|slot| slots.get(*slot))
                    .map(|slot| &slot.owner)
            };
            let properly = |sub: usize, sup: usize| match (owner(sub), owner(sup)) {
                (Some(sub), Some(sup)) => sub != sup && self.conforms_ref(sub, sup),
                _ => false,
            };
            let mut best = members.first().copied().unwrap_or(*root);
            for &member in members {
                if properly(member, best) {
                    best = member;
                }
            }
            let conflict = members
                .iter()
                .any(|&member| member != best && !properly(best, member));
            let Some(&winner) = candidates.get(best) else {
                continue;
            };
            if conflict {
                // A group of two or more was joined over a common field, so
                // `shared` is always set; the winner's own field is named
                // otherwise, never an invented one.
                let mut shared = match groups.shared(*root) {
                    Some(position) => table.reference(position, reserve)?,
                    None => None,
                };
                if shared.is_none() {
                    if let Some(slot) = slots.get(winner) {
                        shared = table.reference(slot.identity, reserve)?;
                    }
                }
                let Some(shared) = shared else {
                    continue;
                };
                return Err(DeclarationCause::RedefinitionConflict(shared).into());
            }
            let merged = merge(
                winner,
                members
                    .iter()
                    .filter_map(|&member| candidates.get(member).copied()),
                slots,
                budget,
                reserve,
            )?;
            if let Some(flag) = fresh.get_mut(best) {
                *flag |= merged != winner;
            }
            survivors.try_insert(*root, (best, merged), reserve)?;
        }

        let mut attributes = Vec::new();
        let mut checked = Vec::new();
        for (index, attribute) in candidates.into_iter().enumerate() {
            let root = roots.get(index).copied().unwrap_or(index);
            let is_fresh = fresh.get(index).copied().unwrap_or(true);
            match survivors.get(&root) {
                Some((best, merged)) if *best == index => {
                    try_push(&mut attributes, *merged, reserve)?;
                    try_push(&mut checked, is_fresh, reserve)?;
                }
                Some(_) => {}
                None => {
                    try_push(&mut attributes, attribute, reserve)?;
                    try_push(&mut checked, is_fresh, reserve)?;
                }
            }
        }
        // An attribute a supertype already admitted unchanged was checked
        // there; only this type's own and merged attributes can widen.
        for (&attribute, &fresh) in attributes.iter().zip(&checked) {
            if fresh && scratch.check_widening {
                if let Some(widened) = self.widened(attribute, slots, table, reserve)? {
                    return Err(DeclarationCause::RedefinitionWidens(widened).into());
                }
            }
        }
        budget.charge(attributes.len())?;
        for &attribute in &attributes {
            let taken = table
                .name_of(
                    slots
                        .get(attribute)
                        .map_or(usize::MAX, |slot| slot.identity),
                )
                .is_some_and(|name| !scratch.claim_name(name));
            if taken {
                let name = slots
                    .get(attribute)
                    .and_then(|slot| table.field(slot.identity))
                    .map_or("", FieldDeclaration::name);
                return Err(
                    DeclarationCause::DuplicateMember(try_clone_str(name, reserve)?).into(),
                );
            }
        }
        Ok(attributes)
    }

    /// Construct a record from its supplied fields. An omitted `?` field is
    /// `absent`.
    pub fn record(
        &self,
        declaration: NodeKey,
        fields: Vec<(&str, FieldValue)>,
    ) -> Result<Value, ConstructionRefusal> {
        let Some(CompositeShape::Record(declared)) = self.shape(declaration.clone()) else {
            return refuse(Component::Value, ConstructionCause::UnknownDeclaration);
        };
        let slots = fill_slots(self, declared, fields)?;
        Ok(composite(declaration, slots))
    }

    /// Construct a tuple of exactly its declared arity.
    pub fn tuple(
        &self,
        declaration: NodeKey,
        positions: Vec<Value>,
    ) -> Result<Value, ConstructionRefusal> {
        let declared = self.tuple_positions(declaration.clone(), positions.len())?;
        for (position, (value_type, value)) in declared.iter().zip(&positions).enumerate() {
            match self.admits_checked(value_type, value) {
                Ok(true) => {}
                Ok(false) => {
                    return refuse(
                        Component::Position(position),
                        ConstructionCause::TypeMismatch,
                    )
                }
                Err(failure) => return refuse(Component::Position(position), failure.into()),
            }
        }
        let slots = positions.into_iter().map(FieldValue::Present).collect();
        Ok(composite(declaration, slots))
    }

    /// Construct a sealed union value for a registry-resolved member, admitting
    /// each payload position against the member's declared type. An unsealed
    /// union grants no construction.
    pub fn union(
        &self,
        declaration: NodeKey,
        variant: VariantId,
        payload: Vec<Value>,
    ) -> Result<Value, ConstructionRefusal> {
        let member = self.union_positions(declaration, variant, payload.len())?;
        for (position, (value_type, value)) in member.positions.iter().zip(&payload).enumerate() {
            match self.admits_checked(value_type, value) {
                Ok(true) => {}
                Ok(false) => {
                    return refuse(
                        Component::Position(position),
                        ConstructionCause::TypeMismatch,
                    )
                }
                Err(failure) => return refuse(Component::Position(position), failure.into()),
            }
        }
        let Some(binding) = member.member() else {
            return refuse(Component::Value, ConstructionCause::TypeMismatch);
        };
        Ok(UnionValue::from_admitted(binding.clone(), payload))
    }

    /// Evaluate payload positions in order on the caller's exclusive cursor.
    /// `describe` provides each checked locus and the fixed continuation of
    /// the current grant. Retain a completed union once, before publication.
    #[implements("FR-113-AC-19", "FR-113-AC-20")]
    pub fn evaluate_union(
        &self,
        declaration: NodeKey,
        variant: VariantId,
        payload: Vec<Deferred<'_>>,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    ) -> Result<Outcome<Value>, CompositeEvaluationError> {
        accounting::check_cancellation(cursor)?;
        let member = self.union_positions(declaration, variant, payload.len())?;
        let Some(binding) = member.member() else {
            return Err(ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TypeMismatch,
            }
            .into());
        };
        let mut values = Vec::new();
        let mut occurrences = Some(1);
        for (index, (value_type, expression)) in member.positions.iter().zip(payload).enumerate() {
            visit_composite_slot(cursor, describe, index, CompositeCheckpoint::Member(index))?;
            let outcome = expression(cursor)?;
            match admitted(self, value_type, outcome, cursor, &|checkpoint, ordinal| {
                describe(
                    CompositeCheckpoint::Membership {
                        slot: index,
                        checkpoint,
                    },
                    ordinal,
                )
            })? {
                Ok(value) => {
                    add_composite_occurrence(&mut occurrences, &value);
                    try_push(&mut values, value, &GlobalReservations)?;
                }
                Err(stop) => return Ok(outcome_from_stop(Err(stop))),
            }
        }
        retain_composite_occurrences(cursor, describe, occurrences)?;
        materialized_composite(UnionValue::from_admitted_with_funding(
            binding.clone(),
            values,
            &mut |_| accounting::check_cancellation(cursor),
        ))
    }

    fn union_positions(
        &self,
        declaration: NodeKey,
        variant: VariantId,
        supplied: usize,
    ) -> Result<&UnionMemberDeclaration, ConstructionRefusal> {
        let Some((_, member)) = self.union_member(declaration, variant) else {
            return refuse(Component::Value, ConstructionCause::TypeMismatch);
        };
        if member.positions.len() != supplied {
            return refuse(
                Component::Value,
                ConstructionCause::WrongArity {
                    declared: member.positions.len(),
                    supplied,
                },
            );
        }
        Ok(member)
    }

    /// Evaluate a record value expression. Every construction refusal is
    /// decided before any field expression runs. Field expressions then run in
    /// declaration order, whatever the source order; the first one that does
    /// not complete becomes the outcome and no later one runs. A completed
    /// record's slots and final retention are admitted on the caller's
    /// exclusive cursor. `describe` binds their checked loci and continuations.
    #[implements("FR-113-AC-4", "FR-113-AC-19", "FR-113-AC-20")]
    pub fn evaluate_record(
        &self,
        declaration: NodeKey,
        fields: Vec<(&str, FieldExpression<'_>)>,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    ) -> Result<Outcome<Value>, CompositeEvaluationError> {
        accounting::check_cancellation(cursor)?;
        let plan = {
            // Admission and name matching perform no logical slot visits.
            // The existing native walker nevertheless observes the original
            // cursor at each actual comparison, reservation and refusal copy.
            let mut poll = |_| accounting::check_cancellation(cursor);
            let funding = NativeFunding::new(&mut poll);
            let shape = self
                .composite_with_comparison(
                    &declaration,
                    &mut || funding.work(1),
                    &mut |left, right| funding.compare(left, right),
                )?
                .map(CompositeDeclaration::shape);
            funding.work(1)?;
            let Some(CompositeShape::Record(declared)) = shape else {
                return Err(ConstructionRefusal {
                    component: Component::Value,
                    cause: ConstructionCause::UnknownDeclaration,
                }
                .into());
            };
            let mut supplied = match match_names_with_funding(declared, fields, &funding) {
                Err(SlotFundingRefusal::Invalid(refusal)) => {
                    // A refusal's diagnostic may have required native copy
                    // work. Observe cancellation again before returning it.
                    funding.work(0)?;
                    return Err(refusal.into());
                }
                other => other?,
            };
            let mut plan = funding.vector(declared.len())?;
            for field in declared {
                funding.work(1)?;
                let expression = supplied.remove_with_comparison(
                    &field.name(),
                    &mut |amount| funding.work(amount),
                    &mut |left, right| funding.compare(left, right),
                )?;
                let refusal = match (&expression, field.presence()) {
                    (None, Presence::Required) => Some(ConstructionCause::MissingField),
                    (Some(FieldExpression::Null), Presence::Required) => {
                        Some(ConstructionCause::NullForRequiredField)
                    }
                    (None | Some(FieldExpression::Null | FieldExpression::Evaluate(_)), _) => None,
                };
                if let Some(cause) = refusal {
                    let refusal = field_refusal(field.name(), cause, &funding)?;
                    funding.work(0)?;
                    return Err(refusal.into());
                }
                funding.push_with_retention(
                    &mut plan,
                    (field, expression),
                    filament_exact::ValueRetention::Temporary,
                )?;
            }
            plan
        };
        let mut slots = Vec::new();
        let mut occurrences = Some(1);
        let mut plan = plan.into_iter();
        loop {
            accounting::check_cancellation(cursor)?;
            let Some((field, expression)) = plan.next() else {
                break;
            };
            let index = slots.len();
            let slot = match expression {
                None => FieldValue::Absent,
                Some(FieldExpression::Null) => {
                    let mut next = CompositeCheckpoint::Retention;
                    for (offset, (_, expression)) in plan.as_slice().iter().enumerate() {
                        accounting::check_cancellation(cursor)?;
                        if expression.is_some() {
                            next = CompositeCheckpoint::Slot(index + offset + 1);
                            break;
                        }
                    }
                    visit_composite_slot(cursor, describe, index, next)?;
                    FieldValue::Null
                }
                Some(FieldExpression::Evaluate(expression)) => {
                    visit_composite_slot(
                        cursor,
                        describe,
                        index,
                        CompositeCheckpoint::Member(index),
                    )?;
                    let outcome = expression(cursor)?;
                    match admitted(
                        self,
                        field.value_type(),
                        outcome,
                        cursor,
                        &|checkpoint, ordinal| {
                            describe(
                                CompositeCheckpoint::Membership {
                                    slot: index,
                                    checkpoint,
                                },
                                ordinal,
                            )
                        },
                    )? {
                        Ok(value) => {
                            add_composite_occurrence(&mut occurrences, &value);
                            FieldValue::Present(value)
                        }
                        Err(stop) => return Ok(outcome_from_stop(Err(stop))),
                    }
                }
            };
            let mut poll = |_| accounting::check_cancellation(cursor);
            NativeFunding::new(&mut poll).push_with_retention(
                &mut slots,
                slot,
                filament_exact::ValueRetention::Temporary,
            )?;
        }
        retain_composite_occurrences(cursor, describe, occurrences)?;
        accounting::check_cancellation(cursor)?;
        materialized_composite(filament_exact::from_admitted_slots_with_funding(
            declaration,
            slots.into_boxed_slice(),
            &mut |_| accounting::check_cancellation(cursor),
        ))
    }

    /// Evaluate a tuple call `T(e, ...)`: the arity is checked first, then the
    /// arguments run in position order under the first-stopped rule, then a
    /// completed tuple pays its retention on the caller's cursor. `describe`
    /// supplies checked loci and the next continuation.
    #[implements("FR-113-AC-4", "FR-113-AC-19", "FR-113-AC-20")]
    pub fn evaluate_tuple(
        &self,
        declaration: NodeKey,
        positions: Vec<Deferred<'_>>,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(CompositeCheckpoint, u64) -> EventDescriptor,
    ) -> Result<Outcome<Value>, CompositeEvaluationError> {
        accounting::check_cancellation(cursor)?;
        let declared = self.tuple_positions(declaration.clone(), positions.len())?;
        let mut slots = Vec::new();
        let mut occurrences = Some(1);
        for (index, (value_type, expression)) in declared.iter().zip(positions).enumerate() {
            visit_composite_slot(cursor, describe, index, CompositeCheckpoint::Member(index))?;
            let outcome = expression(cursor)?;
            match admitted(self, value_type, outcome, cursor, &|checkpoint, ordinal| {
                describe(
                    CompositeCheckpoint::Membership {
                        slot: index,
                        checkpoint,
                    },
                    ordinal,
                )
            })? {
                Ok(value) => {
                    add_composite_occurrence(&mut occurrences, &value);
                    try_push(&mut slots, FieldValue::Present(value), &GlobalReservations)?;
                }
                Err(stop) => return Ok(outcome_from_stop(Err(stop))),
            }
        }
        retain_composite_occurrences(cursor, describe, occurrences)?;
        materialized_composite(filament_exact::from_admitted_slots_with_funding(
            declaration,
            slots.into_boxed_slice(),
            &mut |_| accounting::check_cancellation(cursor),
        ))
    }

    fn tuple_positions(
        &self,
        declaration: NodeKey,
        supplied: usize,
    ) -> Result<&[ValueType], ConstructionRefusal> {
        let Some(CompositeShape::Tuple(declared)) = self.shape(declaration) else {
            return refuse(Component::Value, ConstructionCause::UnknownDeclaration);
        };
        if declared.len() != supplied {
            return refuse(
                Component::Value,
                ConstructionCause::WrongArity {
                    declared: declared.len(),
                    supplied,
                },
            );
        }
        Ok(declared)
    }

    fn shape(&self, declaration: NodeKey) -> Option<&CompositeShape> {
        self.composite(declaration).map(|d| &d.shape)
    }
}

/// Every admitted object type's proper ancestors, as positions in key
/// order: four bytes an ancestor, so the closure of a deep chain stays
/// small.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Ancestry {
    positions: OrderedIndex<EffectiveId, u32>,
    /// By position: that type's proper ancestors, ascending.
    ancestors: Vec<Vec<u32>>,
}

impl Ancestry {
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn of_with_comparison<E>(
        &self,
        key: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&[u32]>, E> {
        let Some(position) = self.positions.get_with_comparison(key, before, compare)? else {
            return Ok(None);
        };
        Ok(self.ancestors.get(*position as usize).map(Vec::as_slice))
    }

    /// Whether `ancestor` is a proper ancestor of `key`.
    fn is_ancestor(&self, key: &EffectiveId, ancestor: &EffectiveId) -> bool {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.is_ancestor_with_work(key, ancestor, &mut no_work) {
            Ok(is_ancestor) => is_ancestor,
            Err(never) => match never {},
        }
    }

    fn is_ancestor_with_work<Error>(
        &self,
        key: &EffectiveId,
        ancestor: &EffectiveId,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.is_ancestor_with_comparison(key, ancestor, before_comparison, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn is_ancestor_with_comparison<E>(
        &self,
        key: &EffectiveId,
        ancestor: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        let ancestors = self.of_with_comparison(key, before, compare)?;
        let position = self
            .positions
            .get_with_comparison(ancestor, before, compare)?;
        match (ancestors, position) {
            (Some(ancestors), Some(position)) => Ok(binary_search_with_work(
                ancestors.len(),
                |index| ancestors[index].cmp(position),
                before,
            )?
            .is_some()),
            _ => Ok(false),
        }
    }
}

/// `field`'s own attribute, declared by `owner`: it stands for itself and
/// every field it redefines, transitively. [`TypeEnvironment::check_redefinitions`]
/// has admitted every link, and each one moves to a proper ancestor of an
/// acyclic graph; `budget` is charged each link all the same.
fn own_attribute<R: ReservationPolicy>(
    owner: &EffectiveId,
    field_index: usize,
    field: &FieldDeclaration,
    table: &FieldTable<'_>,
    budget: &mut WorkBudget,
    slots: &mut Vec<AttributeSlot>,
    reserve: &R,
) -> Result<usize, Stopped> {
    let identity = match table.position_parts(owner, field.name()) {
        Some(identity) => identity,
        None => {
            return Err(DeclarationCause::RedefinitionTarget(FieldRef {
                owner: try_clone_effective(owner, reserve)?,
                name: try_clone_str(field.name(), reserve)?,
            })
            .into())
        }
    };
    let mut members = Vec::new();
    try_push(&mut members, identity, reserve)?;
    let mut next = field.redefines();
    while let Some(target) = next {
        budget.charge(1)?;
        let position = match table.position(target) {
            Some(position) => position,
            None => {
                return Err(DeclarationCause::RedefinitionTarget(try_clone_field_ref(
                    target, reserve,
                )?)
                .into())
            }
        };
        try_push(&mut members, position, reserve)?;
        next = table.field(position).and_then(FieldDeclaration::redefines);
    }
    members.sort_unstable();
    members.dedup();
    let index = slots.len();
    try_push(
        slots,
        AttributeSlot {
            owner: try_clone_effective(owner, reserve)?,
            field_index,
            members,
            identity,
        },
        reserve,
    )?;
    Ok(index)
}

/// `winner` standing for every field any of `group` stands for. `winner`
/// itself, shared, when it already does.
fn merge<R: ReservationPolicy>(
    winner: usize,
    group: impl IntoIterator<Item = usize>,
    slots: &mut Vec<AttributeSlot>,
    budget: &mut WorkBudget,
    reserve: &R,
) -> Result<usize, Stopped> {
    let mut members: Vec<usize> = Vec::new();
    for index in group {
        if let Some(attribute) = slots.get(index) {
            budget.charge(attribute.members.len())?;
            try_extend_clone(&mut members, &attribute.members, reserve)?;
        }
    }
    let Some(winner_slot) = slots.get(winner) else {
        return Ok(winner);
    };
    budget.charge(winner_slot.members.len())?;
    try_extend_clone(&mut members, &winner_slot.members, reserve)?;
    members.sort_unstable();
    members.dedup();
    if members == winner_slot.members {
        return Ok(winner);
    }
    let index = slots.len();
    try_push(
        slots,
        AttributeSlot {
            owner: try_clone_effective(&winner_slot.owner, reserve)?,
            field_index: winner_slot.field_index,
            members,
            identity: winner_slot.identity,
        },
        reserve,
    )?;
    Ok(index)
}

/// Every object-type field of one admission, numbered in [`FieldRef`]
/// order (owner, then name), so a sorted list of positions and the sorted
/// list of the fields they name line up. Names are numbered too, for the
/// duplicate-member check.
struct FieldTable<'e> {
    /// By position: the owner, the declaration and the name's number.
    fields: Vec<(&'e EffectiveId, &'e FieldDeclaration, usize, usize)>,
    names: usize,
}

impl<'e> FieldTable<'e> {
    fn new<R: ReservationPolicy>(
        object_types: &'e OrderedIndex<EffectiveId, ObjectTypeDeclaration>,
        reserve: &R,
    ) -> Admission<Self> {
        let mut fields = Vec::new();
        for declaration in object_types.values() {
            for (field_index, field) in declaration.attributes.iter().enumerate() {
                try_push(
                    &mut fields,
                    (&declaration.key, field, 0, field_index),
                    reserve,
                )?;
            }
        }
        fields.sort_unstable_by(
            |(left_owner, left_field, _, _), (right_owner, right_field, _, _)| {
                (left_owner, left_field.name()).cmp(&(right_owner, right_field.name()))
            },
        );
        let mut names: Vec<&str> = Vec::new();
        reserve_elements(&mut names, fields.len(), reserve)?;
        names.extend(fields.iter().map(|(_, field, _, _)| field.name()));
        names.sort_unstable();
        names.dedup();
        for (_, field, number, _) in &mut fields {
            if let Ok(position) = names.binary_search(&field.name()) {
                *number = position;
            }
        }
        Ok(Self {
            fields,
            names: names.len(),
        })
    }

    fn len(&self) -> usize {
        self.fields.len()
    }

    fn name_count(&self) -> usize {
        self.names
    }

    fn position(&self, field: &FieldRef) -> Option<usize> {
        self.position_parts(&field.owner, field.name.as_str())
    }

    fn position_parts(&self, owner: &EffectiveId, name: &str) -> Option<usize> {
        self.fields
            .binary_search_by(|(stored_owner, declared, _, _)| {
                (*stored_owner, declared.name()).cmp(&(owner, name))
            })
            .ok()
    }

    fn field(&self, position: usize) -> Option<&'e FieldDeclaration> {
        self.fields.get(position).map(|(_, field, _, _)| *field)
    }

    fn name_of(&self, position: usize) -> Option<usize> {
        self.fields.get(position).map(|(_, _, name, _)| *name)
    }

    fn reference<R: ReservationPolicy>(
        &self,
        position: usize,
        reserve: &R,
    ) -> Admission<Option<FieldRef>> {
        self.fields
            .get(position)
            .map(|(owner, field, _, _)| {
                Ok(FieldRef {
                    owner: try_clone_effective(owner, reserve)?,
                    name: try_clone_str(field.name(), reserve)?,
                })
            })
            .transpose()
    }
}

/// Per-type marks for [`TypeEnvironment::flatten`], reused across types:
/// a mark counts only when it carries the current type's epoch, so moving
/// to the next type clears every mark at once.
struct Scratch {
    epoch: u64,
    check_widening: bool,
    /// By field position: the candidate holding that field as its identity.
    identities: Vec<(u64, usize)>,
    /// By field position: the first candidate whose lineage names it.
    holders: Vec<(u64, usize)>,
    /// By name number: whether a kept attribute already has that name.
    names: Vec<u64>,
}

impl Scratch {
    fn new<R: ReservationPolicy>(
        fields: usize,
        names: usize,
        reserve: &R,
        check_widening: bool,
    ) -> Admission<Self> {
        let mut identities = Vec::new();
        reserve_elements(&mut identities, fields, reserve)?;
        identities.resize(fields, (0, 0));
        let mut holders = Vec::new();
        reserve_elements(&mut holders, fields, reserve)?;
        holders.resize(fields, (0, 0));
        let mut marks = Vec::new();
        reserve_elements(&mut marks, names, reserve)?;
        marks.resize(names, 0);
        Ok(Self {
            epoch: 0,
            check_widening,
            identities,
            holders,
            names: marks,
        })
    }

    fn next_type(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
    }

    fn marked(marks: &[(u64, usize)], epoch: u64, position: usize) -> Option<usize> {
        marks
            .get(position)
            .filter(|(mark, _)| *mark == epoch)
            .map(|(_, candidate)| *candidate)
    }

    fn identity(&self, position: usize) -> Option<usize> {
        Self::marked(&self.identities, self.epoch, position)
    }

    fn claim_identity(&mut self, position: usize, candidate: usize) {
        if let Some(mark) = self.identities.get_mut(position) {
            *mark = (self.epoch, candidate);
        }
    }

    fn holder(&self, position: usize) -> Option<usize> {
        Self::marked(&self.holders, self.epoch, position)
    }

    fn hold(&mut self, position: usize, candidate: usize) {
        if let Some(mark) = self.holders.get_mut(position) {
            *mark = (self.epoch, candidate);
        }
    }

    /// Mark `name` taken; `false` when it already was.
    fn claim_name(&mut self, name: usize) -> bool {
        match self.names.get_mut(name) {
            Some(mark) if *mark == self.epoch => false,
            Some(mark) => {
                *mark = self.epoch;
                true
            }
            None => true,
        }
    }
}

/// Redefinition groups: a union-find over one type's candidates, joined
/// whenever two lineages name a common field. Each group remembers the
/// first such field, for the conflict refusal.
struct UnionFind {
    parent: Vec<usize>,
    size: Vec<usize>,
    shared: Vec<Option<usize>>,
}

impl UnionFind {
    fn new<R: ReservationPolicy>(len: usize, reserve: &R) -> Admission<Self> {
        let mut parent = Vec::new();
        reserve_elements(&mut parent, len, reserve)?;
        parent.extend(0..len);
        let mut size = Vec::new();
        reserve_elements(&mut size, len, reserve)?;
        size.resize(len, 1);
        let mut shared = Vec::new();
        reserve_elements(&mut shared, len, reserve)?;
        shared.resize(len, None);
        Ok(Self {
            parent,
            size,
            shared,
        })
    }

    fn find(&mut self, mut node: usize) -> usize {
        loop {
            let parent = self.parent.get(node).copied().unwrap_or(node);
            if parent == node {
                return node;
            }
            let grandparent = self.parent.get(parent).copied().unwrap_or(parent);
            if let Some(slot) = self.parent.get_mut(node) {
                *slot = grandparent;
            }
            node = grandparent;
        }
    }

    /// Join `left`'s and `right`'s groups over the common field `field`.
    fn union(&mut self, left: usize, right: usize, field: usize) {
        let (left, right) = (self.find(left), self.find(right));
        if left == right {
            return;
        }
        let (small, large) = if self.size(left) < self.size(right) {
            (left, right)
        } else {
            (right, left)
        };
        let merged = self.size(small).saturating_add(self.size(large));
        let shared = self.shared(large).or(self.shared(small)).or(Some(field));
        if let Some(slot) = self.parent.get_mut(small) {
            *slot = large;
        }
        if let Some(slot) = self.size.get_mut(large) {
            *slot = merged;
        }
        if let Some(slot) = self.shared.get_mut(large) {
            *slot = shared;
        }
    }

    fn size(&self, root: usize) -> usize {
        self.size.get(root).copied().unwrap_or(1)
    }

    fn shared(&self, root: usize) -> Option<usize> {
        self.shared.get(root).copied().flatten()
    }
}

fn duplicate_name<'a, R: ReservationPolicy>(
    fields: &'a [FieldDeclaration],
    reserve: &R,
) -> Admission<Option<&'a str>> {
    let mut seen: OrderedIndex<&str, ()> = OrderedIndex::default();
    for field in fields {
        if seen.try_insert(field.name(), (), reserve)?.is_some() {
            return Ok(Some(field.name()));
        }
    }
    Ok(None)
}

/// The completed value of a deferred expression, which a checked program
/// guarantees is a member of `value_type`. A stopped child is propagated
/// without running another membership check. The native conformance walk
/// retains its independent storage errors and observes the original cursor's
/// cancellation at its native boundaries.
#[implements("FR-113-AC-4", "FR-113-AC-20")]
fn admitted(
    types: &TypeEnvironment,
    value_type: &ValueType,
    outcome: Outcome<Value>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(StructuralCheckpoint, u64) -> EventDescriptor,
) -> Result<Result<Value, Stop>, CompositeEvaluationError> {
    let value = match outcome_into_stop(outcome) {
        Ok(value) => value,
        Err(stop) => return Ok(Err(stop)),
    };
    accounting::check_cancellation(cursor)?;
    let admitted = types
        .admits_with_cursor(value_type, &value, cursor, describe)
        .map_err(|error| match error {
            AdmissionWorkError::Caller(stop) => CompositeEvaluationError::Accounting(stop),
            AdmissionWorkError::Environment(failure) => {
                CompositeEvaluationError::Environment(failure)
            }
        })?;
    if admitted {
        Ok(Ok(value))
    } else {
        Ok(Err(invariant(
            CheckedInvariantCause::DeferredResultNotAdmitted,
        )))
    }
}

/// The grammar's equality operators.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EqualityOperator {
    /// `=`.
    Equal,
    /// `!=`: the same schedule, retaining the negated Boolean.
    NotEqual,
}

impl EqualityOperator {
    /// Apply the written operator to a completed equality relation. Callers
    /// propagate stops before using this decision.
    pub fn apply_to_equality(self, equal: bool) -> bool {
        equal == (self == Self::Equal)
    }

    fn comparison(self) -> ComparisonOperator {
        match self {
            Self::Equal => ComparisonOperator::Equal,
            Self::NotEqual => ComparisonOperator::NotEqual,
        }
    }
}

/// The static type of one equality operand.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EqualityOperand {
    source: ValueType,
    target: Option<ValueType>,
}

impl EqualityOperand {
    /// An operand `e` of static type `source`.
    pub fn typed(source: ValueType) -> Self {
        Self {
            source,
            target: None,
        }
    }

    /// An operand `convert<target>(e)` for `e` of static type `source`.
    pub fn converted(source: ValueType, target: ValueType) -> Self {
        Self {
            source,
            target: Some(target),
        }
    }

    /// The `convert<target>` target, when the operand converts.
    pub fn target(&self) -> Option<&ValueType> {
        self.target.as_ref()
    }

    /// The comparison type.
    fn comparison_type(&self) -> &ValueType {
        self.target.as_ref().unwrap_or(&self.source)
    }
}

/// The schedule QSpec FR-149 selects from the common type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EqualitySchedule {
    /// A top-level IEEE pair: the FR-148 `numericEqual` schedule.
    Float,
    /// A top-level text pair: the QSpec FR-141 text schedule.
    Text,
    /// A top-level enumeration pair: `enum.*`.
    Enum,
    /// A top-level quantity pair: the QSpec FR-142 comparison schedule.
    Quantity,
    /// Every other common type: the occurrence-pair plan.
    Plan,
}

/// A type-checked equality expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckedEquality {
    operator: EqualityOperator,
    left: EqualityOperand,
    right: EqualityOperand,
    schedule: EqualitySchedule,
    /// The unit of every top-level quantity type the operands name, resolved
    /// at checking, so evaluation reads no package table.
    units: UnitTable,
    /// The checked `VariantId -> EnumValue`
    /// index, captured at checking so `Self::evaluate` needs no extra
    /// argument. Empty and never consulted unless `schedule` is
    /// `EqualitySchedule::Enum`. Filtered to only the compared
    /// operands' own `EnumShape` -- never the whole package's enum-member
    /// index -- so a checked package with many sizeable enums does not
    /// retain O(equality nodes x total enum members) in its checked IR.
    enum_members: EnumMemberIndex,
}

impl TypeEnvironment {
    /// Type-check `left op right` against this environment's unit table.
    /// Every refusal is made before any charge. `enum_members` is the
    /// checked `VariantId -> EnumValue` index:
    /// `TypeEnvironment` itself holds no enum declarations (those are the
    /// checker's scope's), so a
    /// caller checking an `Enum`-scheduled equality supplies it here, once,
    /// rather than [`CheckedEquality::evaluate`] taking it as an extra
    /// argument every caller -- including every non-enum test -- would
    /// otherwise need to thread through. An empty index is correct for any
    /// caller that never checks an enum equality.
    pub fn check_equality(
        &self,
        operator: EqualityOperator,
        left: EqualityOperand,
        right: EqualityOperand,
        enum_members: &EnumMemberIndex,
    ) -> Result<CheckedEquality, IllTyped> {
        self.check_equality_in(
            &UnitScope::new(&self.units),
            operator,
            left,
            right,
            &|shape: &EnumShape| enum_members.filtered(shape.variants().cloned()),
        )
    }

    /// [`Self::check_equality`] against one checking stage's units, which
    /// add the compound units its expressions formed. `enum_members` gives
    /// the member index of one compared enum shape: exactly its own
    /// members. a checker's scope answers it from a table built
    /// once per shape, so an equality does not copy its enum.
    pub fn check_equality_in(
        &self,
        units: &UnitScope<'_>,
        operator: EqualityOperator,
        left: EqualityOperand,
        right: EqualityOperand,
        enum_members: &dyn Fn(&EnumShape) -> EnumMemberIndex,
    ) -> Result<CheckedEquality, IllTyped> {
        let ill_typed = |cause| Err(IllTyped { cause });
        for operand in [&left, &right] {
            for value_type in core::iter::once(&operand.source).chain(operand.target.iter()) {
                let refusal = match self.walk_type_refusal(
                    value_type,
                    &mut |_| Ok::<(), core::convert::Infallible>(()),
                    &EqualityTypeStorage,
                ) {
                    Ok(refusal) => refusal,
                    Err(impossible) => match impossible {},
                };
                if let Some(refusal) = refusal {
                    return ill_typed(refusal.cause());
                }
            }
        }
        let resolve = |operand: EqualityOperand| -> Option<EqualityOperand> {
            Some(EqualityOperand {
                source: self.runtime_type(&operand.source)?,
                target: match operand.target {
                    Some(target) => Some(self.runtime_type(&target)?),
                    None => None,
                },
            })
        };
        let (Some(left), Some(right)) = (resolve(left), resolve(right)) else {
            return ill_typed(IllTypedCause::TypeMismatch);
        };
        for operand in [&left, &right] {
            if let Some(target) = &operand.target {
                if !admits_equality_conversion(&operand.source, target, units) {
                    return ill_typed(IllTypedCause::TypeMismatch);
                }
            }
        }
        // Every top-level quantity type resolves, or the operands name a unit
        // this package has not admitted (as an unknown enum declaration is a
        // type mismatch at checking).
        let mut resolved = UnitTable::default();
        for value_type in [&left.source, &right.source]
            .into_iter()
            .chain(left.target.iter())
            .chain(right.target.iter())
        {
            if let Some(id) = top_level_unit(value_type) {
                let Some(unit) = units.get(id.clone()) else {
                    return ill_typed(IllTypedCause::TypeMismatch);
                };
                resolved.insert_held(id, unit.clone());
            }
        }
        let (left_type, right_type) = (left.comparison_type(), right.comparison_type());
        // QSpec FR-154: a top-level bounded quantity is read as `Quantity<u>`
        // by comparison and equality; the bounds play no part.
        let (left_read, right_read) = (bounded_read(left_type), bounded_read(right_type));
        let left_type = left_read.as_ref().unwrap_or(left_type);
        let right_type = right_read.as_ref().unwrap_or(right_type);
        let schedule = match (left_type, right_type) {
            (ValueType::Float(left), ValueType::Float(right)) if left == right => {
                EqualitySchedule::Float
            }
            (ValueType::Text(l), ValueType::Text(r)) if l.profile() != r.profile() => {
                return ill_typed(IllTypedCause::DistinctTextProfiles)
            }
            (ValueType::Text(_), ValueType::Text(_)) => EqualitySchedule::Text,
            (ValueType::String, ValueType::Text(_)) | (ValueType::Text(_), ValueType::String) => {
                return ill_typed(IllTypedCause::TypeMismatch)
            }
            (ValueType::Enum(l), ValueType::Enum(r)) if l != r => {
                return ill_typed(IllTypedCause::DistinctEnumDeclarations)
            }
            (ValueType::Enum(_), ValueType::Enum(_)) => EqualitySchedule::Enum,
            (ValueType::Quantity(l), ValueType::Quantity(r))
                if resolved
                    .get(l.clone())
                    .zip(resolved.get(r.clone()))
                    .is_some_and(|(l, r)| !l.has_dimension_of(r)) =>
            {
                return ill_typed(IllTypedCause::IncompatibleDimensions)
            }
            (ValueType::Quantity(l), ValueType::Quantity(r)) if l != r => {
                return ill_typed(IllTypedCause::DistinctUnits)
            }
            (ValueType::Quantity(_), ValueType::Quantity(_)) => EqualitySchedule::Quantity,
            // A carried quantity has the same runtime `Value::Quantity`
            // representation, but only identical carried types reach this
            // schedule through the equality-conversion table above.
            (ValueType::CarriedQuantity(left), ValueType::CarriedQuantity(right))
                if left == right =>
            {
                EqualitySchedule::Quantity
            }
            // QSpec FR-153 names a population binding only as the direct operand of
            // `allInstances`/`lookup`, never as an equality operand: refuse it
            // here rather than falling into the `l == r` plan schedule below,
            // which would otherwise accept `p == p` and only fail at
            // evaluation (`plan_pairs`'s own checked-invariant catch-all).
            (ValueType::Population(_), _) | (_, ValueType::Population(_)) => {
                return ill_typed(IllTypedCause::OperatorIneligible)
            }
            // QSpec FR-153-AC-6 / QSpec TC-198 L08: a `Reference<A>` and a
            // `Reference<B>` denote the same real object when one type
            // conforms to the other, as `lookup<A>(p, rb) = rb` does. The
            // plan compares the two references' full identity whatever
            // their static types, so this admits more pairs and decides
            // none differently.
            (ValueType::Reference(l), ValueType::Reference(r))
                if self.conforms(l.clone(), r.clone()) || self.conforms(r.clone(), l.clone()) =>
            {
                EqualitySchedule::Plan
            }
            (l, r) if self.same_type(l, r) => EqualitySchedule::Plan,
            _ => return ill_typed(IllTypedCause::TypeMismatch),
        };
        // Retain only the compared enum declaration's own
        // members (`left_type`'s `EnumShape`, which schedule selection
        // above already confirmed equals `right_type`'s), not a clone of
        // the whole package's `enum_members` index. Computed before `left`
        // moves into the struct literal below, since `left_type` borrows it.
        let enum_members = match (schedule, left_type) {
            (EqualitySchedule::Enum, ValueType::Enum(shape)) => enum_members(shape),
            _ => EnumMemberIndex::default(),
        };
        Ok(CheckedEquality {
            operator,
            left,
            right,
            schedule,
            units: resolved,
            enum_members,
        })
    }
}

impl CheckedEquality {
    /// The selected schedule.
    pub fn schedule(&self) -> EqualitySchedule {
        self.schedule
    }

    /// Evaluate over the two completed operand values, left conversion first.
    /// `types` must be the environment that checked this equality: a
    /// composite operand is admitted by conformance under it, so another
    /// environment (including `TypeEnvironment::default()`) refuses a
    /// conforming child with `EqualityOperandSourceNotAdmitted`.
    /// Neither source value is changed. For the `Enum` schedule, a bare
    /// kernel `Value::Enum` carries only its `VariantId`
    /// and rank, so this resolves each side back to its full declaration/
    /// ordered/case data through the `enum_members` index captured at
    /// checking before calling [`crate::enumeration::compare_enum`],
    /// which needs none of the other schedules' declaration or unit data.
    #[implements("FR-137-AC-1", "FR-137-AC-6")]
    pub fn evaluate(
        &self,
        types: &TypeEnvironment,
        left: &Value,
        right: &Value,
        meter: &mut Meter,
    ) -> Outcome<bool> {
        outcome_from_stop(crate::native_funding::semantic_permitting(|funding| {
            self.run_native(types, left, right, meter, funding)
        }))
    }

    /// Evaluate the selected schedule through the original native owners,
    /// retaining the supplied semantic Meter and caller admission prefix.
    /// # Errors
    /// Caller denial/cancellation and native capacity/allocation errors are
    /// distinct from the original semantic Outcome and invariant refusals.
    #[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn evaluate_with_funding<E>(
        &self,
        types: &TypeEnvironment,
        left: &Value,
        right: &Value,
        meter: &mut Meter,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Outcome<bool>, filament_exact::ValueFundingError<E>> {
        FundedStop::split(self.run_native(types, left, right, meter, &NativeFunding::new(before)))
            .map(outcome_from_stop)
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn run_native<E>(
        &self,
        types: &TypeEnvironment,
        left: &Value,
        right: &Value,
        meter: &mut Meter,
        funding: &NativeFunding<'_, E>,
    ) -> Result<bool, FundedStop<E>> {
        funding.work(1)?;
        let units = UnitScope::new(&self.units);
        let left = operand_value_native(types, &self.left, left, &units, meter, funding)?;
        let right = operand_value_native(types, &self.right, right, &units, meter, funding)?;
        funding.work(1)?;
        let operator = self.operator.comparison();
        let scheduled = match (self.schedule, left.as_ref(), right.as_ref()) {
            (EqualitySchedule::Float, Value::Float(left), Value::Float(right)) => {
                let numeric = filament_exact::compare_ieee_with_funding(
                    filament_exact::IeeeComparison::NumericEqual,
                    *left,
                    *right,
                    meter,
                    &mut |request| funding.request(request),
                )
                .map_err(NativeFunding::native_failure)?
                .map_err(|error| {
                    invariant(CheckedInvariantCause::ScheduledComparisonRefused {
                        cause: error.cause,
                    })
                })?;
                return Ok(
                    outcome_into_stop(numeric)? == (self.operator == EqualityOperator::Equal)
                );
            }
            (EqualitySchedule::Text, Value::Text(left), Value::Text(right)) => {
                filament_exact::compare_text_with_funding(
                    operator,
                    left,
                    right,
                    meter,
                    &mut |request| funding.request(request),
                )
                .map_err(NativeFunding::native_failure)?
            }
            (EqualitySchedule::Enum, Value::Enum(left), Value::Enum(right)) => {
                let (Some(left), Some(right)) = (
                    self.enum_members.resolve_native(left.variant(), funding)?,
                    self.enum_members.resolve_native(right.variant(), funding)?,
                ) else {
                    return Err(
                        invariant(CheckedInvariantCause::EqualityEnumVariantUnresolved).into(),
                    );
                };
                crate::enumeration::compare_enum_native(operator, left, right, meter, funding)?
            }
            (EqualitySchedule::Quantity, Value::Quantity(left), Value::Quantity(right)) => {
                let (Some(left), Some(right)) = (
                    units.resolve_native(left, funding)?,
                    units.resolve_native(right, funding)?,
                ) else {
                    return Err(invariant(CheckedInvariantCause::EqualityUnitUnresolved).into());
                };
                crate::quantity::compare_quantity_native(operator, left, right, meter, funding)?
            }
            (EqualitySchedule::Plan, _, _) => {
                let outcome = filament_exact::planned_equality_with_plan_with_funding(
                    &left,
                    &right,
                    meter,
                    &mut |request| funding.request(request),
                )
                .map_err(NativeFunding::native_failure)?;
                let equal = outcome_into_stop(outcome)?.equal();
                return Ok(self.operator.apply_to_equality(equal));
            }
            (
                EqualitySchedule::Float
                | EqualitySchedule::Text
                | EqualitySchedule::Enum
                | EqualitySchedule::Quantity,
                _,
                _,
            ) => return Err(invariant(CheckedInvariantCause::EqualityScheduleMismatch).into()),
        };
        let outcome = scheduled.map_err(|error| {
            invariant(CheckedInvariantCause::ScheduledComparisonRefused { cause: error.cause })
        })?;
        outcome_into_stop(outcome).map_err(FundedStop::Semantic)
    }
}

fn invariant(cause: CheckedInvariantCause) -> Stop {
    Stop::Refused(Refusal::CheckedInvariant { cause })
}

/// The unit a top-level quantity type names, bounded or not.
fn top_level_unit(value_type: &ValueType) -> Option<UnitId> {
    match value_type {
        ValueType::Quantity(id) => Some(id.clone()),
        ValueType::BoundedQuantity(bounded) => Some(bounded.unit().clone()),
        ValueType::CarriedQuantity(carried) => Some(carried.unit().clone()),
        ValueType::Boolean
        | ValueType::Integer
        | ValueType::Int(_)
        | ValueType::Rational(_)
        | ValueType::Decimal(_)
        | ValueType::Float(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => None,
    }
}

/// QSpec FR-154: the plain `Quantity<u>` a top-level `BoundedQuantity` over
/// `u` is read as by conversion, comparison and equality, the bounds being a
/// run-time invariant. `None` for every other type, which is read as itself.
fn bounded_read(value_type: &ValueType) -> Option<ValueType> {
    match value_type {
        ValueType::BoundedQuantity(bounded) => Some(ValueType::Quantity(bounded.unit().clone())),
        ValueType::Boolean
        | ValueType::Integer
        | ValueType::Int(_)
        | ValueType::Rational(_)
        | ValueType::Decimal(_)
        | ValueType::Float(_)
        | ValueType::Quantity(_)
        | ValueType::CarriedQuantity(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => None,
    }
}

/// Whether (`source`, `target`) is a row of the closed QSpec FR-149
/// equality-conversion table, decided from declared bounds alone and, for a
/// quantity pair, from the units `units` resolves; an unresolved unit admits
/// no conversion.
pub fn admits_equality_conversion(
    source: &ValueType,
    target: &ValueType,
    units: &UnitScope<'_>,
) -> bool {
    // Equal intervals already satisfy inclusion. Keep the other target
    // families behind the general identity and conversion checks.
    match (source, target) {
        (ValueType::Integer, ValueType::Integer) => true,
        (ValueType::Integer, ValueType::Int(_)) => false,
        (ValueType::Int(from), ValueType::Integer) | (ValueType::Int(from), ValueType::Int(_)) => {
            integer_source_admits(from.lower(), from.upper(), target)
        }
        _ => general_equality_conversion(source, target, units),
    }
}

fn general_equality_conversion(
    source: &ValueType,
    target: &ValueType,
    units: &UnitScope<'_>,
) -> bool {
    match (source, target) {
        (source, target) if source == target => true,
        // QSpec FR-154: a bounded quantity is read as `Quantity<u>`; its
        // bounds are a run-time invariant, not a conversion precondition.
        (ValueType::BoundedQuantity(from), target) => {
            admits_equality_conversion(&ValueType::Quantity(from.unit().clone()), target, units)
        }
        // No row converts into a bounded type or a map, or out of a map,
        // except identity above.
        (ValueType::Map(_), _) | (_, ValueType::Map(_) | ValueType::BoundedQuantity(_)) => false,
        (ValueType::Int(interval), target) => {
            integer_source_admits(interval.lower(), interval.upper(), target)
        }
        (ValueType::Rational(from), ValueType::Rational(to)) => {
            to.numerator().lower() <= from.numerator().lower()
                && from.numerator().upper() <= to.numerator().upper()
                && to.denominator().lower() <= from.denominator().lower()
                && from.denominator().upper() <= to.denominator().upper()
        }
        (
            ValueType::Rational(from),
            target @ (ValueType::Integer | ValueType::Int(_) | ValueType::Decimal(_)),
        ) if from.denominator().upper() == &Integer::one() => {
            integer_source_admits(from.numerator().lower(), from.numerator().upper(), target)
        }
        (ValueType::Decimal(from), ValueType::Rational(to)) => {
            let zero = Integer::zero();
            to.numerator().lower() <= from.lower().min(&zero)
                && from.upper().max(&zero) <= to.numerator().upper()
                && to.denominator().lower() <= &Integer::one()
                && compare_shifted(
                    &Integer::one(),
                    u64::from(from.max_scale()),
                    to.denominator().upper(),
                )
                .is_le()
        }
        (ValueType::Decimal(from), ValueType::Decimal(to)) => {
            let zero = Integer::zero();
            to.min_scale() <= from.min_scale()
                && from.max_scale() <= to.max_scale()
                && if to.min_scale() == from.min_scale() {
                    to.lower() <= from.lower() && from.upper() <= to.upper()
                } else {
                    to.lower() <= from.lower().min(&zero) && from.upper().max(&zero) <= to.upper()
                }
        }
        (ValueType::Decimal(from), target @ (ValueType::Integer | ValueType::Int(_)))
            if from.max_scale() == 0 =>
        {
            integer_source_admits(from.lower(), from.upper(), target)
        }
        (ValueType::Quantity(from), ValueType::Quantity(to)) => units
            .get(from.clone())
            .zip(units.get(to.clone()))
            .is_some_and(|(from, to)| from.converts_to(to)),
        _ => false,
    }
}

/// The rows for a source `Int[lo, hi]`.
fn integer_source_admits(lower: &Integer, upper: &Integer, target: &ValueType) -> bool {
    match target {
        ValueType::Integer => true,
        ValueType::Int(to) => to.lower() <= lower && upper <= to.upper(),
        ValueType::Rational(to) => {
            let one = Integer::one();
            to.numerator().lower() <= lower
                && upper <= to.numerator().upper()
                && to.denominator().lower() <= &one
                && &one <= to.denominator().upper()
        }
        ValueType::Decimal(to) => {
            let shift = u64::from(to.min_scale());
            compare_shifted(lower, shift, to.lower()).is_ge()
                && compare_shifted(upper, shift, to.upper()).is_le()
        }
        ValueType::Boolean
        | ValueType::Float(_)
        | ValueType::Quantity(_)
        | ValueType::BoundedQuantity(_)
        | ValueType::CarriedQuantity(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => false,
    }
}

#[cfg(test)]
mod native_type_tests {
    use super::*;
    use filament_exact::{Timestamp, Uuid};
    use ix_trace_rs::trace;

    /// Native kinds are valid declared leaves and admit only their own values.
    #[trace("TC-910", "FR-111-AC-1", "FR-370-AC-1")]
    #[test]
    fn native_type_admission_preserves_distinct_kinds() {
        let types = TypeEnvironment::new([], []).expect("empty environment");
        let uuid = Value::Uuid(
            Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff")
                .expect("canonical UUID"),
        );
        let timestamp =
            Value::Timestamp(Timestamp::from_canonical_text("1").expect("canonical timestamp"));

        let bounded_integer = ValueType::Int(filament_exact::IntegerInterval::spanning(
            Integer::zero(),
            Integer::one(),
        ));
        for value_type in [ValueType::Uuid, ValueType::Timestamp] {
            assert_eq!(types.try_check_type(&value_type), Ok(()));
            assert!(!types.contains_ieee(&value_type));
            assert!(!admits_equality_conversion(
                &bounded_integer,
                &value_type,
                &UnitScope::new(types.units()),
            ));
        }
        assert!(types
            .admits(&ValueType::Uuid, &uuid)
            .expect("admission reserves storage"));
        assert!(types
            .admits(&ValueType::Timestamp, &timestamp)
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::Uuid, &timestamp)
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::Timestamp, &uuid)
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::Uuid, &Value::Integer(Integer::one()))
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::Timestamp, &Value::Integer(Integer::one()))
            .expect("admission reserves storage"));
    }

    /// Native String has exact scalar-sequence equality and never inherits Text normalization.
    #[trace("FR-112-AC-1")]
    #[test]
    fn native_string_admission_and_equality_preserve_scalar_identity() {
        let types = TypeEnvironment::new([], []).expect("empty environment");
        let composed = Value::String("é".into());
        let decomposed = Value::String("e\u{301}".into());
        let equal_copy = Value::String("e\u{301}".into());

        assert_eq!(types.try_check_type(&ValueType::String), Ok(()));
        assert!(!types.contains_ieee(&ValueType::String));
        assert!(types
            .admits(&ValueType::String, &decomposed)
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::String, &composed_as_text())
            .expect("admission reserves storage"));
        assert!(!types
            .admits(&ValueType::Text(text_type()), &decomposed)
            .expect("admission reserves storage"));
        assert!(types
            .admits(&ValueType::String, &equal_copy)
            .expect("admission reserves storage"));

        let enum_members = EnumMemberIndex::default();
        let equality = types
            .check_equality(
                EqualityOperator::Equal,
                EqualityOperand::typed(ValueType::String),
                EqualityOperand::typed(ValueType::String),
                &enum_members,
            )
            .expect("native String has kernel equality");
        assert_eq!(equality.schedule(), EqualitySchedule::Plan);

        let mut meter = Meter::new(filament_exact::ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: 0,
        });
        assert!(matches!(
            equality.evaluate(
                &TypeEnvironment::default(),
                &composed,
                &decomposed,
                &mut meter
            ),
            Outcome::Completed(false)
        ));
        assert!(matches!(
            equality.evaluate(
                &TypeEnvironment::default(),
                &decomposed,
                &equal_copy,
                &mut meter
            ),
            Outcome::Completed(true)
        ));
    }

    /// String and Text are distinct types with no common equality type.
    #[trace("FR-149-AC-22")]
    #[test]
    fn string_text_equality_refuses_with_type_mismatch() {
        let types = TypeEnvironment::new([], []).expect("empty environment");
        let enum_members = EnumMemberIndex::default();
        let pairs = [
            (ValueType::String, ValueType::Text(text_type())),
            (ValueType::Text(text_type()), ValueType::String),
        ];

        for (left, right) in pairs {
            for operator in [EqualityOperator::Equal, EqualityOperator::NotEqual] {
                let refusal = types
                    .check_equality(
                        operator,
                        EqualityOperand::typed(left.clone()),
                        EqualityOperand::typed(right.clone()),
                        &enum_members,
                    )
                    .expect_err("String and Text have no common equality type");
                assert_eq!(refusal.cause, IllTypedCause::TypeMismatch);
            }
        }
    }

    /// A String member is admitted recursively and can be constructed in its declared record.
    #[trace("FR-112-AC-2")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies a checked composite identity without minting one in production"
    )]
    #[test]
    fn native_string_member_is_admitted_and_constructible_in_a_record() {
        let record = crate::test_identity::node(23);
        let types = TypeEnvironment::new(
            [CompositeDeclaration::new(
                record.clone(),
                "StringRecord",
                CompositeShape::Record(vec![FieldDeclaration::new(
                    "label",
                    ValueType::String,
                    Presence::Required,
                )]),
            )],
            [],
        )
        .expect("record with a native String member is admitted");

        let value = types
            .record(
                record.clone(),
                vec![("label", FieldValue::Present(Value::String("hello".into())))],
            )
            .expect("native String field value is admitted");

        let Value::Composite(composite) = &value else {
            panic!("record construction returns a composite value");
        };
        assert!(matches!(
            composite.slots(),
            [FieldValue::Present(Value::String(text))] if text.as_str() == "hello"
        ));
        assert!(types
            .admits(&ValueType::Composite(record.clone()), &value)
            .expect("admission reserves storage"));
    }

    /// A union value is never admitted at a record or tuple composite type,
    /// even when it carries that record's or tuple's key.
    #[trace("TC-913", "FR-113-AC-8")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked composite identities without minting them in production"
    )]
    #[test]
    fn union_value_is_refused_at_record_and_tuple_slots() {
        let record = crate::test_identity::node(31);
        let tuple = crate::test_identity::node(32);
        let holder = crate::test_identity::node(34);
        let pair = crate::test_identity::node(35);
        let types = TypeEnvironment::new(
            [
                CompositeDeclaration::new(
                    record.clone(),
                    "Plain",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "label",
                        ValueType::String,
                        Presence::Required,
                    )]),
                ),
                CompositeDeclaration::new(
                    tuple.clone(),
                    "Pair",
                    CompositeShape::Tuple(vec![ValueType::Integer]),
                ),
                CompositeDeclaration::new(
                    holder.clone(),
                    "Holder",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "member",
                        ValueType::Composite(record.clone()),
                        Presence::Required,
                    )]),
                ),
                CompositeDeclaration::new(
                    pair.clone(),
                    "Holds",
                    CompositeShape::Tuple(vec![ValueType::Composite(tuple.clone())]),
                ),
            ],
            [],
        )
        .expect("record and tuple admit");
        let union_at = |key| {
            filament_exact::UnionValue::from_admitted(
                filament_exact::UnionMember::from_admitted(key, "m").expect("fixture union member"),
                vec![Value::Integer(Integer::one())],
            )
        };
        for key in [record.clone(), tuple.clone()] {
            let value = union_at(key.clone());
            assert!(!types
                .admits(&ValueType::Composite(key.clone()), &value)
                .expect("admission reserves storage"));
            assert!(!types
                .admits(
                    &ValueType::option(ValueType::Composite(key.clone())),
                    &filament_exact::OptionValue::present(
                        ValueType::Composite(key.clone()),
                        value.clone()
                    )
                    .expect("option payload type matches")
                )
                .expect("admission reserves storage"));
        }
        let refusal = types
            .record(
                holder.clone(),
                vec![("member", FieldValue::Present(union_at(record.clone())))],
            )
            .expect_err("a union is not a Plain record");
        assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
        assert_eq!(refusal.component, Component::Field("member".into()));
        let refusal = types
            .tuple(pair.clone(), vec![union_at(tuple.clone())])
            .expect_err("a union is not a Pair tuple");
        assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
        assert_eq!(refusal.component, Component::Position(0));
    }

    /// A composite value keeps its child identity while admitting at an ancestor boundary.
    #[trace("TC-912", "FR-113-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked composite identities without minting them in production"
    )]
    #[test]
    fn composite_child_admits_at_parent_boundary_without_identity_widening() {
        let parent = crate::test_identity::node(31);
        let intermediate = crate::test_identity::node(32);
        let child = crate::test_identity::node(33);
        let unrelated = crate::test_identity::node(34);
        let types = TypeEnvironment::new(
            [
                CompositeDeclaration::new(
                    parent.clone(),
                    "Parent",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "label",
                        ValueType::String,
                        Presence::Required,
                    )]),
                ),
                CompositeDeclaration::new(
                    intermediate.clone(),
                    "Intermediate",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "label",
                        ValueType::String,
                        Presence::Required,
                    )]),
                )
                .with_supertypes(vec![parent.clone()]),
                CompositeDeclaration::new(
                    child.clone(),
                    "Child",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "label",
                        ValueType::String,
                        Presence::Required,
                    )]),
                )
                .with_supertypes(vec![intermediate.clone()]),
                CompositeDeclaration::new(
                    unrelated.clone(),
                    "Unrelated",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "label",
                        ValueType::String,
                        Presence::Required,
                    )]),
                ),
            ],
            [],
        )
        .expect("acyclic composite ancestry admits");
        let value = types
            .record(
                child.clone(),
                vec![("label", FieldValue::Present(Value::String("child".into())))],
            )
            .expect("child record construction succeeds");

        assert!(types.composite_conforms(intermediate.clone(), parent.clone()));
        assert!(types.composite_conforms(child.clone(), intermediate));
        assert!(types.composite_conforms(child.clone(), parent.clone()));
        assert!(!types.composite_conforms(parent.clone(), child.clone()));
        assert!(types
            .admits(&ValueType::Composite(parent.clone()), &value)
            .expect("admission reserves storage"));
        assert!(types
            .admits(&ValueType::Composite(child.clone()), &value)
            .expect("admission reserves storage"));
        assert!(!types
            .admits(
                &ValueType::Composite(child.clone()),
                &record_value(&types, parent.clone())
            )
            .expect("admission reserves storage"));
        assert!(!types
            .admits(
                &ValueType::Composite(parent.clone()),
                &record_value(&types, unrelated)
            )
            .expect("admission reserves storage"));
        let Value::Composite(composite) = &value else {
            panic!("record construction returns a composite value");
        };
        assert_eq!(composite.declaration(), &child);
        assert!(!admits_equality_conversion(
            &ValueType::Composite(child),
            &ValueType::Composite(parent),
            &UnitScope::new(types.units()),
        ));
    }

    /// Composite ancestry rejects cycles and enforces the configured walk ceiling.
    #[trace("TC-912", "FR-113-AC-2")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the fixture supplies checked composite identities without minting them in production"
    )]
    #[test]
    fn composite_ancestry_cycles_and_walks_are_bounded() {
        let a = crate::test_identity::node(34);
        let b = crate::test_identity::node(35);
        let declarations = || {
            [
                CompositeDeclaration::new(a.clone(), "A", CompositeShape::Tuple(vec![]))
                    .with_supertypes(vec![b.clone()]),
                CompositeDeclaration::new(b.clone(), "B", CompositeShape::Tuple(vec![]))
                    .with_supertypes(vec![a.clone()]),
            ]
        };
        let Err(EnvironmentFailure::Refused(refusal)) = TypeEnvironment::new(declarations(), [])
        else {
            panic!("a composite supertype cycle must be refused");
        };
        let DeclarationCause::CompositeGeneralizationCycle { cycle } = &refusal.cause else {
            panic!(
                "expected CompositeGeneralizationCycle, got {:?}",
                refusal.cause
            );
        };
        assert_eq!(cycle.len(), 3);
        assert_eq!(cycle.first(), cycle.last());
        assert_eq!(refusal.code(), IllTyped::CODE);

        let missing = crate::test_identity::node(36);
        assert!(matches!(
            TypeEnvironment::new(
                [CompositeDeclaration::new(
                    a.clone(),
                    "A",
                    CompositeShape::Tuple(vec![]),
                )
                .with_supertypes(vec![missing.clone()])],
                []
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::UnknownDeclaration(key),
                ..
            })) if key == missing.clone()
        ));

        let types = TypeEnvironment::bounded(
            [
                CompositeDeclaration::new(a.clone(), "A", CompositeShape::Tuple(vec![])),
                CompositeDeclaration::new(b.clone(), "B", CompositeShape::Tuple(vec![]))
                    .with_supertypes(vec![a.clone()]),
            ],
            [],
            TypeEnvironmentLimits {
                ancestor_steps: 0,
                ..TypeEnvironmentLimits::default()
            },
        );
        assert!(matches!(
            types,
            Err(EnvironmentFailure::Limit(limit))
                if limit.kind() == EnvironmentLimitKind::AncestorSteps
        ));

        let types = TypeEnvironment::bounded(
            [
                CompositeDeclaration::new(a.clone(), "A", CompositeShape::Tuple(vec![])),
                CompositeDeclaration::new(b.clone(), "B", CompositeShape::Tuple(vec![]))
                    .with_supertypes(vec![a.clone()]),
            ],
            [],
            TypeEnvironmentLimits {
                work_units: 1,
                ..TypeEnvironmentLimits::default()
            },
        );
        assert!(matches!(
            types,
            Err(EnvironmentFailure::Limit(limit))
                if limit.kind() == EnvironmentLimitKind::WorkUnits
        ));
    }

    fn record_value(types: &TypeEnvironment, declaration: NodeKey) -> Value {
        types
            .record(
                declaration,
                vec![("label", FieldValue::Present(Value::String("same".into())))],
            )
            .expect("record fixture matches its declared shape")
    }

    fn text_type() -> filament_exact::TextType {
        filament_exact::TextType::new(0, 4, filament_exact::TextProfile::Nfc)
            .expect("valid Text type")
    }

    fn composed_as_text() -> Value {
        let payload = filament_exact::TextPayload::from_utf8("é".as_bytes()).expect("UTF-8");
        let mut meter = Meter::new(filament_exact::ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: 0,
        });
        match filament_exact::admit_text(&payload, &text_type(), &mut meter) {
            Outcome::Completed(text) => Value::Text(text),
            _ => panic!("valid Text admission"),
        }
    }
}

/// The comparison value of one operand after its admitted conversion, with
/// quantity units read from `units`. `types` must be the environment that
/// checked the equality: a composite operand is admitted by conformance
/// under it, so another environment (including `TypeEnvironment::default()`)
/// refuses a conforming child with `EqualityOperandSourceNotAdmitted`.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
pub fn operand_value(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &Value,
    units: &UnitScope<'_>,
    meter: &mut Meter,
) -> Result<Value, Stop> {
    if let Some(result) = integer_operand(operand, value) {
        return result.map(Value::Integer).map_err(invariant);
    }
    general_operand_value(types, operand, value, units, meter)
}

// The three consumers of standalone conversions share this decision. Neither
// admission charges the semantic meter. The independently caller-funded
// equality walk continues to use operand_value_native and its original grants.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn integer_operand(
    operand: &EqualityOperand,
    value: &Value,
) -> Option<Result<Integer, CheckedInvariantCause>> {
    let (Value::Integer(integer), Some(target)) = (value, operand.target()) else {
        return None;
    };
    let integer_type = |ty: &ValueType| matches!(ty, ValueType::Integer | ValueType::Int(_));
    if !integer_type(&operand.source) || !integer_type(target) {
        return None;
    }
    if let ValueType::Int(source) = &operand.source {
        if !integer_admitted(source, integer) {
            return Some(Err(CheckedInvariantCause::EqualityOperandSourceNotAdmitted));
        }
    }
    if let ValueType::Int(bound) = target {
        if !integer_admitted(bound, integer) {
            return Some(Err(CheckedInvariantCause::EqualityOperandTargetNotAdmitted));
        }
    }
    Some(Ok(integer.clone()))
}

#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn integer_admitted(interval: &filament_exact::IntegerInterval, value: &Integer) -> bool {
    interval.admit(value.clone()).is_ok()
}

#[cfg(any(test, kani))]
mod integer_conversion;

#[cfg(kani)]
mod scalar_equality;

#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn general_operand_value(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &Value,
    units: &UnitScope<'_>,
    meter: &mut Meter,
) -> Result<Value, Stop> {
    crate::native_funding::semantic_permitting(|funding| {
        operand_value_native(types, operand, value, units, meter, funding)
    })
    .map(Cow::into_owned)
}

#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn bounded_read_native<'a, E>(
    value_type: &'a ValueType,
    funding: &NativeFunding<'_, E>,
) -> Result<Cow<'a, ValueType>, FundingFailure<E>> {
    funding.work(1)?;
    match value_type {
        ValueType::BoundedQuantity(bounded) => funding
            .unit_id(bounded.unit())
            .map(ValueType::Quantity)
            .map(Cow::Owned),
        _ => Ok(Cow::Borrowed(value_type)),
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-5", "FR-137-AC-6")]
fn integral_rational_native<E>(
    value: &Rational,
    funding: &NativeFunding<'_, E>,
) -> Result<bool, FundingFailure<E>> {
    // to_u64 reads only the native tag: every LargeDigits integer is outside
    // i128 and cannot fit. No descendant/limb walk or temporary one is made.
    funding.work(1)?;
    Ok(value.denominator().to_u64() == Some(1))
}

#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn operand_value_native<'a, E>(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &'a Value,
    units: &UnitScope<'_>,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Cow<'a, Value>, FundedStop<E>> {
    let source_read = bounded_read_native(&operand.source, funding)?;
    let source = source_read.as_ref();
    let target_read = operand
        .target
        .as_ref()
        .map(|target| bounded_read_native(target, funding))
        .transpose()?;
    funding.work(1)?;
    // Preserve the original Reference kind-only policy; the checked static
    // relation, rather than exact retained object type, admits this read.
    let admitted = match source {
        ValueType::Reference(_) => matches!(value, Value::Reference(_)),
        source => types.admits_native(source, value, funding)?,
    };
    if !admitted {
        return Err(invariant(CheckedInvariantCause::EqualityOperandSourceNotAdmitted).into());
    }
    let Some(target) = target_read.as_ref().map(Cow::as_ref) else {
        return Ok(Cow::Borrowed(value));
    };
    let same_type = source
        .same_with_funding(target, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?;
    let converted = if same_type {
        Cow::Borrowed(value)
    } else {
        match (target, value) {
            (ValueType::Integer | ValueType::Int(_), Value::Integer(_))
            | (ValueType::Rational(_), Value::Rational(_)) => Cow::Borrowed(value),
            (ValueType::Rational(_), Value::Integer(integer)) => {
                let integer = funding.integer(integer)?;
                Cow::Owned(Value::Rational(funding.integer_rational(integer)?))
            }
            (ValueType::Integer | ValueType::Int(_), Value::Rational(rational))
                if integral_rational_native(rational, funding)? =>
            {
                Cow::Owned(Value::Integer(funding.integer(rational.numerator())?))
            }
            (ValueType::Decimal(target), Value::Integer(integer)) => {
                Cow::Owned(integer_to_decimal_native(integer, target, meter, funding)?)
            }
            (ValueType::Decimal(target), Value::Rational(rational))
                if integral_rational_native(rational, funding)? =>
            {
                Cow::Owned(integer_to_decimal_native(
                    rational.numerator(),
                    target,
                    meter,
                    funding,
                )?)
            }
            (ValueType::Rational(_), Value::Decimal(decimal)) => {
                Cow::Owned(decimal_to_rational_native(decimal, meter, funding)?)
            }
            (ValueType::Decimal(target), Value::Decimal(decimal)) => {
                let outcome = filament_exact::evaluate_decimal_with_funding(
                    DecimalOperation::Round(decimal),
                    target,
                    meter,
                    &mut |request| funding.request(request),
                )
                .map_err(NativeFunding::native_failure)?;
                let result = outcome_into_stop(outcome)?;
                Cow::Owned(Value::Decimal(
                    funding.numeric(|budget| result.value().try_clone_with_budget(budget))?,
                ))
            }
            (ValueType::Integer | ValueType::Int(_), Value::Decimal(decimal)) => {
                funding.work(1)?;
                let normalized = decimal.normalized();
                if normalized.scale() != 0 {
                    return Err(invariant(
                        CheckedInvariantCause::EqualityOperandNonIntegralDecimal,
                    )
                    .into());
                }
                Cow::Owned(Value::Integer(funding.integer(normalized.coefficient())?))
            }
            (ValueType::Quantity(id), Value::Quantity(quantity)) => {
                let (Some(source), Some(target)) = (
                    units.resolve_native(quantity, funding)?,
                    units.get_native(id, funding)?,
                ) else {
                    return Err(invariant(CheckedInvariantCause::EqualityUnitUnresolved).into());
                };
                let outcome = crate::quantity::convert_quantity_native(
                    source,
                    target,
                    &QuantityTarget::Exact,
                    meter,
                    funding,
                )?
                .map_err(|error| {
                    invariant(CheckedInvariantCause::EqualityQuantityConversionRejected {
                        cause: error.cause,
                    })
                })?;
                let conversion = outcome_into_stop(outcome)?;
                let ConvertedValue::Exact(exact) = conversion.value() else {
                    return Err(invariant(
                        CheckedInvariantCause::EqualityQuantityNonExactPlacement,
                    )
                    .into());
                };
                Cow::Owned(Value::Quantity(Quantity::new(
                    funding.rational(exact)?,
                    funding.unit_id(id)?,
                )))
            }
            _ => {
                return Err(
                    invariant(CheckedInvariantCause::EqualityConversionShapeMismatch).into(),
                )
            }
        }
    };
    let admitted = if matches!(target, ValueType::CarriedQuantity(_)) {
        types.admits_native(target, &converted, funding)?
    } else {
        target
            .admits_with_funding(&converted, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?
    };
    if admitted {
        Ok(converted)
    } else {
        Err(invariant(CheckedInvariantCause::EqualityOperandTargetNotAdmitted).into())
    }
}

/// `Int[..]` or `Rational[..;d,1]` integer `n` into `Decimal[c1,c2;s1,s2]`,
/// retained as `(n × 10^s1, s1)`.
#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn integer_to_decimal_native<E>(
    value: &Integer,
    target: &DecimalType,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Value, FundedStop<E>> {
    let scale = u64::from(target.min_scale());
    let digits =
        filament_exact::sdigits_with_funding(value, 0, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?;
    let charge = Charge::new(ChargePoint::DecimalOperands)
        .size(LimitKind::IntegerBits, value.magnitude_bits());
    let charge = charge
        .exact_size_with_funding(LimitKind::DecimalDigits, digits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .size_with_funding(LimitKind::ValueOccurrences, 1, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let bits =
        filament_exact::sbits_with_funding(value, scale, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?;
    let digits =
        filament_exact::sdigits_with_funding(value, scale, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?;
    let charge =
        Charge::new(ChargePoint::DecimalScaleExpansion).size(LimitKind::ScaleExpansion, scale);
    let charge = charge
        .exact_size_with_funding(
            LimitKind::IntegerBits,
            funding.integer(&bits)?,
            &mut |request| funding.request(request),
        )
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .exact_size_with_funding(
            LimitKind::DecimalDigits,
            funding.integer(&digits)?,
            &mut |request| funding.request(request),
        )
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let charge = Charge::new(ChargePoint::DecimalArithmetic)
        .exact_size_with_funding(
            LimitKind::IntegerBits,
            funding.integer(&bits)?,
            &mut |request| funding.request(request),
        )
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .exact_size_with_funding(
            LimitKind::DecimalDigits,
            funding.integer(&digits)?,
            &mut |request| funding.request(request),
        )
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let charge =
        Charge::new(ChargePoint::DecimalResultRetain).size(LimitKind::ScaleExpansion, scale);
    let charge = charge
        .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .exact_size_with_funding(LimitKind::DecimalDigits, digits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .size_with_funding(LimitKind::ValueOccurrences, 1, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?
        .results(1);
    funding.charge(meter, charge)?;
    let ten = funding.constant_integer(10)?;
    let exponent = funding.constant_integer(i128::from(scale))?;
    let power = funding.numeric(|reservation| ten.pow_reserved(&exponent, reservation))?;
    let coefficient = funding.numeric(|reservation| value.mul_reserved(&power, reservation))?;
    Decimal::new_with_funding(coefficient, target.min_scale(), &mut |request| {
        funding.request(request)
    })
    .map(Value::Decimal)
    .map_err(NativeFunding::native_failure)
    .map_err(FundedStop::Funding)
}

#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn decimal_to_rational_native<E>(
    value: &Decimal,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Value, FundedStop<E>> {
    funding.work(1)?;
    let representation = value.representation();
    let coefficient = representation.coefficient();
    let scale = u64::from(representation.scale());
    let digits = filament_exact::sdigits_with_funding(coefficient, 0, &mut |request| {
        funding.request(request)
    })
    .map_err(NativeFunding::native_failure)?;
    let charge = Charge::new(ChargePoint::DecimalOperands)
        .size(LimitKind::IntegerBits, coefficient.magnitude_bits());
    let charge = charge
        .exact_size_with_funding(
            LimitKind::DecimalDigits,
            funding.integer(&digits)?,
            &mut |request| funding.request(request),
        )
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .size_with_funding(LimitKind::ValueOccurrences, 1, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let power_bits = filament_exact::power_of_ten_bits_with_funding(scale, &mut |request| {
        funding.request(request)
    })
    .map_err(NativeFunding::native_failure)?;
    let charge = Charge::new(ChargePoint::DecimalScaleExpansion)
        .size(LimitKind::ScaleExpansion, scale)
        .exact_size_with_funding(LimitKind::IntegerBits, power_bits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let bits = funding.constant_integer(i128::from(coefficient.magnitude_bits()))?;
    let power_bits = filament_exact::power_of_ten_bits_with_funding(scale, &mut |request| {
        funding.request(request)
    })
    .map_err(NativeFunding::native_failure)?;
    let bits = if bits
        .compare_with_funding(&power_bits, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
        .is_lt()
    {
        power_bits
    } else {
        bits
    };
    let scale_integer = funding.constant_integer(i128::from(scale))?;
    let one = funding.constant_integer(1)?;
    let scale_digits =
        funding.numeric(|reservation| scale_integer.add_reserved(&one, reservation))?;
    let digits = if digits
        .compare_with_funding(&scale_digits, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
        .is_lt()
    {
        scale_digits
    } else {
        digits
    };
    let charge = Charge::new(ChargePoint::DecimalArithmetic)
        .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    let charge = charge
        .exact_size_with_funding(LimitKind::DecimalDigits, digits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let rational = representation
        .to_rational_with_funding(&mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?;
    funding.charge(
        meter,
        Charge::new(ChargePoint::DecimalResultRetain)
            .size(LimitKind::IntegerBits, rational.max_part_bits())
            .size(LimitKind::ValueOccurrences, 1)
            .results(1),
    )?;
    Ok(Value::Rational(rational))
}

#[cfg(test)]
mod checked_invariant_tests {
    use super::*;
    use crate::enumeration::EnumDeclaration;
    use crate::unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode};
    use filament_exact::{EnumMember, ScalarLimits, UnitId};
    use ix_trace_rs::trace;

    fn meter() -> Meter {
        Meter::new(ScalarLimits {
            integer_bits: 1024,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 1024,
            text_scalars: 1024,
            normalized_scalars: 1024,
            unit_edges: 1024,
            value_occurrences: 1024,
            work_units: 1024,
            result_units: 1024,
            projection_bytes: 0,
        })
    }

    fn checked(
        schedule: EqualitySchedule,
        left: EqualityOperand,
        right: EqualityOperand,
    ) -> CheckedEquality {
        CheckedEquality {
            operator: EqualityOperator::Equal,
            left,
            right,
            schedule,
            units: UnitTable::default(),
            enum_members: EnumMemberIndex::default(),
        }
    }

    fn refusal<T>(result: Result<T, Stop>, expected: CheckedInvariantCause) {
        assert!(matches!(
            result,
            Err(Stop::Refused(Refusal::CheckedInvariant { cause })) if cause == expected
        ));
    }

    #[trace("TC-906", "FR-122-AC-1", "FR-369-AC-5")]
    #[test]
    fn deferred_result_names_failed_admission_and_preserves_prior_stop() {
        let mut account = crate::test_identity::construction_account(1024, 1024);
        let mut cursor = account.cursor();
        let describe = |_, ordinal| crate::test_identity::construction_event(ordinal);
        refusal(
            admitted(
                &TypeEnvironment::default(),
                &ValueType::Boolean,
                Outcome::Completed(Value::Integer(Integer::one())),
                &mut cursor,
                &describe,
            )
            .unwrap(),
            CheckedInvariantCause::DeferredResultNotAdmitted,
        );
        let Err(Stop::Refused(fault)) = admitted(
            &TypeEnvironment::default(),
            &ValueType::Boolean,
            Outcome::Completed(Value::Integer(Integer::one())),
            &mut cursor,
            &describe,
        )
        .unwrap() else {
            panic!("failed admission must return the checked-invariant refusal");
        };
        assert_eq!(fault.code(), None);
        assert_eq!(fault.cause(), None);
        let ordinary = Refusal::IntegerOutOfDomain {
            target: Box::new(filament_exact::IntegerInterval::spanning(
                Integer::zero(),
                Integer::one(),
            )),
        };
        assert_eq!(ordinary.code(), Some("integer_out_of_domain"));
        assert_eq!(ordinary.cause(), Some("outside-domain"));
        assert!(matches!(
            admitted(
                &TypeEnvironment::default(),
                &ValueType::Boolean,
                Outcome::Undefined(filament_exact::Undefined::DivisionByZero),
                &mut cursor,
                &describe,
            )
            .unwrap(),
            Err(Stop::Undefined(filament_exact::Undefined::DivisionByZero))
        ));
    }

    #[trace("TC-906", "FR-122-AC-1", "FR-113-AC-19")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies checked declaration identities without minting them in production"
    )]
    #[test]
    fn deferred_record_and_tuple_evaluation_preserve_admission_and_prior_refusal() {
        use crate::test_identity::{construction_account, construction_event};
        let describe = |_, ordinal| construction_event(ordinal);
        let record = crate::test_identity::node(21);
        let tuple = crate::test_identity::node(22);
        let environment = TypeEnvironment::new(
            [
                CompositeDeclaration::new(
                    record.clone(),
                    "R",
                    CompositeShape::Record(vec![FieldDeclaration::new(
                        "flag",
                        ValueType::Boolean,
                        Presence::Required,
                    )]),
                ),
                CompositeDeclaration::new(
                    tuple.clone(),
                    "T",
                    CompositeShape::Tuple(vec![ValueType::Boolean]),
                ),
            ],
            [],
        )
        .unwrap();

        let good =
            FieldExpression::Evaluate(Box::new(|_| Ok(Outcome::Completed(Value::Boolean(true)))));
        let mut account = construction_account(1024, 1024);
        let result = environment
            .evaluate_record(
                record.clone(),
                vec![("flag", good)],
                &mut account.cursor(),
                &describe,
            )
            .unwrap();
        assert!(matches!(
            result,
            Outcome::Completed(Value::Composite(composite))
                if composite.declaration() == &record
                    && matches!(composite.slots(), [FieldValue::Present(Value::Boolean(true))])
        ));
        assert_eq!(
            account.cursor().snapshot().consumed(LimitKind::WorkUnits),
            Some(1)
        );
        assert_eq!(
            account.cursor().snapshot().consumed(LimitKind::ResultUnits),
            Some(2)
        );
        let bad = FieldExpression::Evaluate(Box::new(|_| {
            Ok(Outcome::Completed(Value::Integer(Integer::one())))
        }));
        assert!(matches!(
            environment.evaluate_record(
                record,
                vec![("flag", bad)],
                &mut construction_account(1024, 1024).cursor(),
                &describe
            ),
            Ok(Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            }))
        ));

        let result = environment
            .evaluate_tuple(
                tuple.clone(),
                vec![Box::new(|_| Ok(Outcome::Completed(Value::Boolean(true))))],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            )
            .unwrap();
        assert!(matches!(
            result,
            Outcome::Completed(Value::Composite(composite))
                if composite.declaration() == &tuple
                    && matches!(composite.slots(), [FieldValue::Present(Value::Boolean(true))])
        ));
        let result = environment
            .evaluate_tuple(
                tuple.clone(),
                vec![Box::new(|_| {
                    Ok(Outcome::Completed(Value::Integer(Integer::one())))
                })],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            )
            .unwrap();
        assert!(matches!(
            result,
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            })
        ));
        let prior = Refusal::IntegerOutOfDomain {
            target: Box::new(filament_exact::IntegerInterval::spanning(
                Integer::zero(),
                Integer::one(),
            )),
        };
        let result = environment
            .evaluate_tuple(
                tuple.clone(),
                vec![Box::new(|_| Ok(Outcome::Refused(prior.clone())))],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            )
            .unwrap();
        assert!(matches!(result, Outcome::Refused(actual) if actual == prior));
        let mut exhausted = construction_account(1024, 0);
        let denied = environment.evaluate_tuple(
            tuple,
            vec![Box::new(|_| Ok(Outcome::Completed(Value::Boolean(true))))],
            &mut exhausted.cursor(),
            &describe,
        );
        assert!(matches!(
            denied,
            Err(CompositeEvaluationError::Accounting(GrantStop::Commit {
                result: filament_exact::accounting_v2::AdmissionResult::Denied(_),
                ..
            }))
        ));
        assert_eq!(
            exhausted.cursor().snapshot().consumed(LimitKind::WorkUnits),
            Some(1)
        );
        assert_eq!(
            exhausted
                .cursor()
                .snapshot()
                .consumed(LimitKind::ResultUnits),
            Some(0)
        );
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies a checked unit identity without minting one in production"
    )]
    #[test]
    fn equality_operand_failures_name_their_distinct_conditions() {
        let units = UnitTable::default();
        let scope = UnitScope::new(&units);
        let mut meter = meter();
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::typed(ValueType::Boolean),
                &Value::Integer(Integer::one()),
                &scope,
                &mut meter,
            ),
            CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        );
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(ValueType::Boolean, ValueType::Integer),
                &Value::Boolean(true),
                &scope,
                &mut meter,
            ),
            CheckedInvariantCause::EqualityConversionShapeMismatch,
        );
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(
                    ValueType::Integer,
                    ValueType::Int(filament_exact::IntegerInterval::spanning(
                        Integer::zero(),
                        Integer::zero(),
                    )),
                ),
                &Value::Integer(Integer::one()),
                &scope,
                &mut meter,
            ),
            CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
        );
        let decimal_type = ValueType::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::from(10_i64),
                1,
                1,
                filament_exact::RoundingMode::Exact,
            )
            .unwrap(),
        );
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(decimal_type, ValueType::Integer),
                &Value::Decimal(Decimal::new(Integer::from(5_i64), 1)),
                &scope,
                &mut meter,
            ),
            CheckedInvariantCause::EqualityOperandNonIntegralDecimal,
        );
        let unresolved = filament_exact::UnitId::declared(crate::test_identity::node(9));
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(
                    ValueType::Quantity(unresolved.clone()),
                    ValueType::Quantity(filament_exact::UnitId::declared(
                        crate::test_identity::node(10),
                    )),
                ),
                &Value::Quantity(Quantity::new(
                    Rational::from_integer(Integer::one()),
                    unresolved.clone(),
                )),
                &scope,
                &mut meter,
            ),
            CheckedInvariantCause::EqualityUnitUnresolved,
        );
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies a checked node identity without minting one in production"
    )]
    #[test]
    fn equality_schedule_distinguishes_shape_and_missing_identity() {
        let mut meter = meter();
        let mismatch = checked(
            EqualitySchedule::Text,
            EqualityOperand::typed(ValueType::Boolean),
            EqualityOperand::typed(ValueType::Boolean),
        );
        assert!(matches!(
            mismatch.evaluate(
                &TypeEnvironment::default(),
                &Value::Boolean(true),
                &Value::Boolean(true),
                &mut meter
            ),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityScheduleMismatch
            })
        ));

        let unit = UnitId::declared(crate::test_identity::node(1));
        let unresolved_unit = checked(
            EqualitySchedule::Quantity,
            EqualityOperand::typed(ValueType::Quantity(unit.clone())),
            EqualityOperand::typed(ValueType::Quantity(unit.clone())),
        );
        let quantity = Value::Quantity(Quantity::new(
            Rational::from_integer(Integer::one()),
            unit.clone(),
        ));
        assert!(matches!(
            unresolved_unit.evaluate(
                &TypeEnvironment::default(),
                &quantity,
                &quantity,
                &mut meter
            ),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityUnitUnresolved
            })
        ));

        let variant = crate::test_identity::variant(2);
        let enum_type = ValueType::Enum(EnumShape::new(true, [variant.clone()]));
        let unresolved_variant = checked(
            EqualitySchedule::Enum,
            EqualityOperand::typed(enum_type.clone()),
            EqualityOperand::typed(enum_type),
        );
        let member = Value::Enum(EnumMember::new(variant.clone(), 0));
        assert!(matches!(
            unresolved_variant.evaluate(&TypeEnvironment::default(), &member, &member, &mut meter),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityEnumVariantUnresolved
            })
        ));
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies checked enum identities without minting them in production"
    )]
    #[test]
    fn scheduled_comparator_preserves_its_ill_typed_cause() {
        let left = EnumDeclaration::new(crate::test_identity::node(1), true, vec!["A".into()])
            .unwrap()
            .member("A", crate::test_identity::node(3))
            .unwrap();
        let right = EnumDeclaration::new(crate::test_identity::node(2), true, vec!["B".into()])
            .unwrap()
            .member("B", crate::test_identity::node(4))
            .unwrap();
        let mut equality = checked(
            EqualitySchedule::Enum,
            EqualityOperand::typed(ValueType::Enum(EnumShape::new(true, [left.variant()]))),
            EqualityOperand::typed(ValueType::Enum(EnumShape::new(true, [right.variant()]))),
        );
        equality.enum_members.record(left.clone());
        equality.enum_members.record(right.clone());
        let mut meter = meter();
        assert!(matches!(
            equality.evaluate(
                &TypeEnvironment::default(),
                &Value::Enum(EnumMember::new(left.variant(), 0)),
                &Value::Enum(EnumMember::new(right.variant(), 0)),
                &mut meter,
            ),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ScheduledComparisonRefused {
                    cause: IllTypedCause::DistinctEnumDeclarations
                }
            })
        ));
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies a checked enum identity without minting it in production"
    )]
    #[test]
    fn scheduled_comparison_keeps_an_earlier_charge_stop() {
        let member = EnumDeclaration::new(crate::test_identity::node(31), true, vec!["A".into()])
            .unwrap()
            .member("A", crate::test_identity::node(32))
            .unwrap();
        let mut equality = checked(
            EqualitySchedule::Enum,
            EqualityOperand::typed(ValueType::Enum(EnumShape::new(true, [member.variant()]))),
            EqualityOperand::typed(ValueType::Enum(EnumShape::new(true, [member.variant()]))),
        );
        equality.enum_members.record(member.clone());
        let value = Value::Enum(EnumMember::new(member.variant(), 0));
        let mut meter = meter().with_injected_denial(filament_exact::InjectedDenial {
            point: ChargePoint::EnumIdentityRead,
            occurrence: core::num::NonZeroU64::new(1).unwrap(),
        });
        assert!(matches!(
            equality.evaluate(&TypeEnvironment::default(), &value, &value, &mut meter),
            Outcome::Incomplete(record) if record.charge_point == ChargePoint::EnumIdentityRead
        ));
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies checked unit identities without minting them in production"
    )]
    #[test]
    fn equality_quantity_conversion_preserves_its_ill_typed_cause() {
        let dimensions = BTreeMap::from([
            (
                crate::test_identity::node(1),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                crate::test_identity::node(2),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
        ]);
        let units = BTreeMap::from([
            (
                crate::test_identity::node(3),
                UnitNode::checked(
                    crate::test_identity::node(1),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                crate::test_identity::node(4),
                UnitNode::checked(
                    crate::test_identity::node(2),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        let graph = UnitGraph::from_checked_nodes(&dimensions, &units).unwrap();
        let table = UnitTable::declared(&graph);
        let scope = UnitScope::new(&table);
        let source = UnitId::declared(crate::test_identity::node(3));
        let target = UnitId::declared(crate::test_identity::node(4));
        refusal(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(
                    ValueType::Quantity(source.clone()),
                    ValueType::Quantity(target),
                ),
                &Value::Quantity(Quantity::new(
                    Rational::from_integer(Integer::one()),
                    source.clone(),
                )),
                &scope,
                &mut meter(),
            ),
            CheckedInvariantCause::EqualityQuantityConversionRejected {
                cause: IllTypedCause::IncompatibleDimensions,
            },
        );
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test supplies checked unit identities without minting them in production"
    )]
    #[test]
    fn quantity_conversion_keeps_charge_stop_and_places_integer_successfully() {
        let dimension = crate::test_identity::node(41);
        let source = UnitId::declared(crate::test_identity::node(42));
        let target = UnitId::declared(crate::test_identity::node(43));
        let dimensions = BTreeMap::from([(
            dimension,
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]);
        let units = BTreeMap::from([
            (
                crate::test_identity::node(42),
                UnitNode::checked(
                    crate::test_identity::node(41),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                crate::test_identity::node(43),
                UnitNode::checked(
                    crate::test_identity::node(41),
                    Some(crate::test_identity::node(42)),
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        let graph = UnitGraph::from_checked_nodes(&dimensions, &units).unwrap();
        let table = UnitTable::declared(&graph);
        let scope = UnitScope::new(&table);
        let quantity = Quantity::new(Rational::from_integer(Integer::one()), source.clone());
        let mut denied = meter().with_injected_denial(filament_exact::InjectedDenial {
            point: ChargePoint::UnitIdentityRead,
            occurrence: core::num::NonZeroU64::new(1).unwrap(),
        });
        assert!(matches!(
            operand_value(
                &TypeEnvironment::default(),
                &EqualityOperand::converted(
                    ValueType::Quantity(source.clone()),
                    ValueType::Quantity(target.clone()),
                ),
                &Value::Quantity(quantity.clone()),
                &scope,
                &mut denied,
            ),
            Err(Stop::Incomplete(record)) if record.charge_point == ChargePoint::UnitIdentityRead
        ));

        let conversion = convert_quantity(
            scope.resolve(&quantity).unwrap(),
            scope.get(target.clone()).unwrap(),
            &QuantityTarget::Integer {
                domain: filament_exact::IntegerInterval::spanning(
                    Integer::zero(),
                    Integer::from(10_i64),
                ),
                rounding: filament_exact::RoundingMode::Exact,
            },
            &mut meter(),
        )
        .unwrap();
        assert!(matches!(
            conversion,
            Outcome::Completed(value)
                if matches!(value.value(), ConvertedValue::Integer { value, loss: None }
                    if value.value() == &Integer::one())
        ));
    }
}

#[cfg(test)]
mod work_budget_tests {
    use super::WorkBudget;
    use super::{EnvironmentLimit, EnvironmentLimitKind};

    /// FSL FR-082: a denied charge names the cumulative total it would have
    /// reached: 3 spent, a budget of 4 and a charge of 2 report 5. The
    /// admitted spend is unchanged.
    #[test]
    fn a_denied_charge_reports_the_total_it_would_have_reached() {
        let cancel = filament_exact::Cancel::new();
        let mut budget = WorkBudget::new(4, Some(&cancel));
        assert_eq!(budget.charge(3), Ok(()));
        assert_eq!(
            budget.charge(2),
            Err(EnvironmentLimit::new(EnvironmentLimitKind::WorkUnits, 4, 5))
        );
        assert_eq!(budget.spent, 3);
        assert_eq!(budget.charge(1), Ok(()));
    }
}

#[cfg(test)]
mod staged_admission_tests {
    use super::*;
    use filament_exact::{ObjectId, ObjectReference};
    use ix_trace_rs::trace;

    #[allow(
        clippy::disallowed_methods,
        reason = "fixtures supply model-minted effective identities"
    )]
    fn id(n: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(n))
    }

    fn parent_child(child_type: ValueType, parent_type: ValueType) -> Vec<ObjectTypeDeclaration> {
        vec![
            ObjectTypeDeclaration::new(
                id(1),
                "Parent",
                vec![FieldDeclaration::new("f", parent_type, Presence::Required)],
            ),
            ObjectTypeDeclaration::new(
                id(2),
                "Child",
                vec![FieldDeclaration::new("f", child_type, Presence::Required)
                    .with_redefines(FieldRef::new(id(1), "f"))],
            )
            .with_supertypes(vec![id(1)]),
        ]
    }

    /// A FSL refusal can abandon a structurally valid widening without FSV
    /// reporting it; completion still refuses the same unsafe field.
    #[trace("TC-909", "FR-110-AC-1", "FR-110-AC-4")]
    #[test]
    fn pending_widening_is_private_until_completion() {
        let cancel = filament_exact::Cancel::new();
        let declarations = || parent_child(ValueType::Boolean, ValueType::Integer);
        let pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations(),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits");
        drop(pending);
        assert!(matches!(
            TypeEnvironment::new([], declarations()),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionWidens(_),
                ..
            }))
        ));
        let pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations(),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits");
        assert!(matches!(
            pending.complete(),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionWidens(_),
                ..
            }))
        ));
    }

    /// All direct entry points retain the same safety checks and completed
    /// effective view while the staged entry point is available.
    #[trace("TC-909", "FR-110-AC-4")]
    #[test]
    fn direct_admission_entry_points_retain_refusals_and_effective_fields() {
        type Entry =
            fn(Vec<ObjectTypeDeclaration>, &filament_exact::Cancel) -> Admission<TypeEnvironment>;
        let entries: [(&str, Entry); 3] = [
            ("new", |types, _| TypeEnvironment::new([], types)),
            ("bounded", |types, _| {
                TypeEnvironment::bounded([], types, TypeEnvironmentLimits::default())
            }),
            ("bounded_with_cancel", |types, cancel| {
                TypeEnvironment::bounded_with_cancel(
                    [],
                    types,
                    TypeEnvironmentLimits::default(),
                    cancel,
                )
            }),
        ];
        let cancel = filament_exact::Cancel::new();
        let invalid_target = || {
            vec![
                ObjectTypeDeclaration::new(id(1), "Parent", vec![]),
                ObjectTypeDeclaration::new(
                    id(2),
                    "Child",
                    vec![
                        FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                            .with_redefines(FieldRef::new(id(1), "missing")),
                    ],
                )
                .with_supertypes(vec![id(1)]),
            ]
        };
        let conflict = || {
            vec![
                ObjectTypeDeclaration::new(
                    id(1),
                    "Root",
                    vec![FieldDeclaration::new(
                        "f",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                ),
                ObjectTypeDeclaration::new(
                    id(2),
                    "Left",
                    vec![
                        FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                            .with_redefines(FieldRef::new(id(1), "f")),
                    ],
                )
                .with_supertypes(vec![id(1)]),
                ObjectTypeDeclaration::new(
                    id(3),
                    "Right",
                    vec![
                        FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                            .with_redefines(FieldRef::new(id(1), "f")),
                    ],
                )
                .with_supertypes(vec![id(1)]),
                ObjectTypeDeclaration::new(id(4), "Join", vec![])
                    .with_supertypes(vec![id(2), id(3)]),
            ]
        };
        let duplicate = || {
            vec![
                ObjectTypeDeclaration::new(
                    id(1),
                    "Left",
                    vec![FieldDeclaration::new(
                        "f",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                ),
                ObjectTypeDeclaration::new(
                    id(2),
                    "Right",
                    vec![FieldDeclaration::new(
                        "f",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                ),
                ObjectTypeDeclaration::new(id(3), "Join", vec![])
                    .with_supertypes(vec![id(1), id(2)]),
            ]
        };
        for (name, entry) in entries {
            assert!(
                matches!(
                    entry(invalid_target(), &cancel),
                    Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        cause: DeclarationCause::RedefinitionTarget(_),
                        ..
                    }))
                ),
                "{name} must reject an invalid target"
            );
            assert!(
                matches!(
                    entry(conflict(), &cancel),
                    Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        cause: DeclarationCause::RedefinitionConflict(_),
                        ..
                    }))
                ),
                "{name} must reject an undominated conflict"
            );
            assert!(
                matches!(
                    entry(duplicate(), &cancel),
                    Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        cause: DeclarationCause::DuplicateMember(member), ..
                    })) if member == "f"
                ),
                "{name} must reject a duplicate effective name"
            );
            assert!(
                matches!(
                    entry(
                        parent_child(ValueType::Boolean, ValueType::Integer),
                        &cancel
                    ),
                    Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        cause: DeclarationCause::RedefinitionWidens(_),
                        ..
                    }))
                ),
                "{name} must reject widening"
            );
            let admitted = entry(
                parent_child(ValueType::Integer, ValueType::Integer),
                &cancel,
            )
            .expect("valid redefinition admits");
            let field = admitted.attribute(id(2), "f").expect("effective field");
            assert_eq!(field.identity(), FieldRef::new(id(2), "f"), "{name}");
            assert!(field.stands_for(&FieldRef::new(id(1), "f")), "{name}");
        }
    }

    /// The pending view keeps the parent's type and the caller's child source.
    #[trace("TC-909", "FR-110-AC-3", "FR-110-AC-5")]
    #[test]
    fn pending_parent_projection_preserves_source_and_charges_budget() {
        let cancel = filament_exact::Cancel::new();
        let declarations = parent_child(ValueType::Integer, ValueType::Integer);
        let direct = TypeEnvironment::new([], declarations.clone()).expect("strict admits");
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations,
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits");
        assert_eq!(pending.spent(), direct.spent());
        assert_eq!(
            pending
                .object_types()
                .expect("budget permits iteration")
                .count(),
            2
        );
        assert!(pending
            .object_type(id(2))
            .expect("budget permits lookup")
            .is_some());
        assert!(pending
            .conforms(id(2), id(1))
            .expect("budget permits ancestry read"));
        let declared = pending.declared_field(id(2), "f").expect("own field");
        assert_eq!(declared.field, FieldRef::new(id(2), "f"));
        assert_eq!(declared.value_type, &ValueType::Integer);
        assert_eq!(declared.presence, Presence::Required);
        assert!(matches!(
            pending.declared_field(id(2), "missing"),
            Err(PendingFieldFailure::UnknownField)
        ));
        let spent = pending.spent();
        let projected = pending
            .parent_field(
                id(2),
                id(1),
                &FieldRef::new(id(1), "f"),
                "child.self.f",
                17_u32,
            )
            .expect("parent field resolves");
        assert_eq!(projected.field, FieldRef::new(id(1), "f"));
        assert_eq!(projected.value_type, &ValueType::Integer);
        assert_eq!(projected.presence, Presence::Required);
        assert_eq!(projected.source, "child.self.f");
        assert_eq!(projected.observation, 17);
        assert!(pending.spent() > spent);
        assert!(matches!(
            pending.parent_field(id(9), id(1), &FieldRef::new(id(1), "f"), "bad.child", 19),
            Err(PendingFieldFailure::UnknownChild(key)) if key == id(9)
        ));
        assert!(matches!(
            pending.parent_field(id(2), id(2), &FieldRef::new(id(1), "f"), "bad.parent", 20),
            Err(PendingFieldFailure::NotImmediateParent { child, parent })
                if child == id(2) && parent == id(2)
        ));
        assert!(matches!(
            pending.parent_field(id(2), id(1), &FieldRef::new(id(1), "missing"), "child.self.missing", 18),
            Err(PendingFieldFailure::UnknownTarget(target)) if target == FieldRef::new(id(1), "missing")
        ));
        let completed = pending.complete().expect("completion admits");
        assert!(completed.spent() > direct.spent());
        assert_eq!(completed, direct);
        let expected = direct.attribute(id(2), "f").expect("direct slot");
        let actual = completed.attribute(id(2), "f").expect("staged slot");
        assert_eq!(actual.identity(), expected.identity());
        assert_eq!(actual.field().value_type(), expected.field().value_type());
        assert!(actual.stands_for(&FieldRef::new(id(1), "f")));
        let other_cancel = filament_exact::Cancel::new();
        let pending = TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            TypeEnvironmentLimits::default(),
            &other_cancel,
        )
        .expect("structure admits before cancellation");
        other_cancel.cancel(filament_exact::CancelCause::Requested);
        assert!(matches!(
            pending.complete(),
            Err(EnvironmentFailure::Limit(found)) if found.kind() == EnvironmentLimitKind::WorkUnits
        ));
        assert_eq!(
            other_cancel.tripped(),
            Some(filament_exact::CancelCause::Requested)
        );
        let original = filament_exact::Cancel::new();
        let shared = original.clone();
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            TypeEnvironmentLimits::default(),
            &original,
        )
        .expect("structure admits");
        drop(original);
        shared.cancel(filament_exact::CancelCause::Requested);
        assert!(matches!(
            pending.declared_field(id(2), "f"),
            Err(PendingFieldFailure::Limit(found)) if found.kind() == EnvironmentLimitKind::WorkUnits
        ));
        assert_eq!(
            shared.tripped(),
            Some(filament_exact::CancelCause::Requested)
        );
    }

    /// Pending declaration reads expose only a type's own field, not an
    /// inherited effective attribute or an evaluator entry point.
    #[trace("TC-909", "FR-110-AC-5", "FR-110-AC-6")]
    #[test]
    fn pending_declared_field_does_not_resolve_inheritance() {
        let cancel = filament_exact::Cancel::new();
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            [
                ObjectTypeDeclaration::new(
                    id(1),
                    "Parent",
                    vec![FieldDeclaration::new(
                        "inherited",
                        ValueType::Boolean,
                        Presence::Required,
                    )],
                ),
                ObjectTypeDeclaration::new(
                    id(2),
                    "Child",
                    vec![FieldDeclaration::new(
                        "own",
                        ValueType::Integer,
                        Presence::Optional,
                    )],
                )
                .with_supertypes(vec![id(1)]),
            ],
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("declarations admit");
        let own = pending
            .declared_field(id(2), "own")
            .expect("own declaration");
        assert_eq!(own.field, FieldRef::new(id(2), "own"));
        assert_eq!(own.presence, Presence::Optional);
        assert!(matches!(
            pending.declared_field(id(2), "inherited"),
            Err(PendingFieldFailure::UnknownField)
        ));
        assert!(matches!(
            pending.declared_field(id(9), "own"),
            Err(PendingFieldFailure::UnknownObjectType(key)) if key == id(9)
        ));
        assert_eq!(
            pending
                .object_type(id(2))
                .expect("budget permits lookup")
                .expect("child")
                .attributes()
                .len(),
            1
        );
    }

    /// Every restricted declaration read shares the admission meter and
    /// observes cancellation, including reads that expose an iterator.
    #[trace("TC-909", "FR-110-AC-2", "FR-110-AC-3", "FR-110-AC-5")]
    #[allow(
        clippy::disallowed_methods,
        reason = "test supplies a checked composite identity"
    )]
    #[test]
    fn pending_declaration_reads_charge_and_observe_cancellation() {
        let cancel = filament_exact::Cancel::new();
        let declarations = parent_child(ValueType::Integer, ValueType::Integer);
        let baseline = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations.clone(),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits")
        .spent();
        let limits = TypeEnvironmentLimits {
            work_units: baseline + 1,
            ..TypeEnvironmentLimits::default()
        };
        let mut pending =
            TypeEnvironment::stage_model_with_cancel([], declarations, limits, &cancel)
                .expect("structure fits exactly before pending reads");
        assert!(pending
            .object_type(id(2))
            .expect("first read fits")
            .is_some());
        assert_eq!(pending.spent(), baseline + 1);
        assert!(matches!(
            pending.conforms(id(2), id(1)),
            Err(PendingFieldFailure::Limit(limit))
                if limit.kind() == EnvironmentLimitKind::WorkUnits
                    && limit.configured_bound() == baseline + 1
                    && limit.actual() == u128::from(baseline + 2)
        ));
        assert_eq!(pending.spent(), baseline + 1);

        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits");
        let before = pending.spent();
        assert_eq!(pending.object_types().expect("iteration fits").count(), 2);
        assert_eq!(pending.spent(), before + 3);
        cancel.cancel(filament_exact::CancelCause::Requested);
        assert!(matches!(
            pending.composite(crate::test_identity::node(1)),
            Err(PendingFieldFailure::Limit(_))
        ));
        assert!(matches!(
            pending.composites(),
            Err(PendingFieldFailure::Limit(_))
        ));
        assert!(matches!(
            pending.object_type(id(2)),
            Err(PendingFieldFailure::Limit(_))
        ));
        assert!(matches!(
            pending.object_types(),
            Err(PendingFieldFailure::Limit(_))
        ));
        assert!(matches!(
            pending.conforms(id(2), id(1)),
            Err(PendingFieldFailure::Limit(_))
        ));
        assert_eq!(pending.spent(), before + 3);
    }

    /// A pending lineage lookup spends for the traversal, so repeated lookups
    /// cannot scan a large field table under a one-unit allowance.
    #[trace("TC-909", "FR-110-AC-2", "FR-110-AC-5")]
    #[test]
    fn pending_parent_field_charges_each_scanned_entry() {
        let cancel = filament_exact::Cancel::new();
        let declarations = parent_child(ValueType::Integer, ValueType::Integer);
        let baseline = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations.clone(),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits")
        .spent();
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations,
            TypeEnvironmentLimits {
                work_units: baseline + 2,
                ..TypeEnvironmentLimits::default()
            },
            &cancel,
        )
        .expect("staging leaves two units");
        assert!(matches!(
            pending.parent_field(id(2), id(1), &FieldRef::new(id(1), "f"), "source", 1_u8),
            Err(PendingFieldFailure::Limit(limit))
                if limit.kind() == EnvironmentLimitKind::WorkUnits
                    && limit.configured_bound() == baseline + 2
                    && limit.actual() == u128::from(baseline + 3)
        ));
        assert_eq!(pending.spent(), baseline + 2);
    }

    /// Each selected immediate parent resolves one proper-ancestor target
    /// through its own private slot lineage.
    #[trace("TC-909", "FR-110-AC-3", "FR-110-AC-5")]
    #[test]
    fn proper_ancestor_target_uses_selected_immediate_parent_slot() {
        let cancel = filament_exact::Cancel::new();
        let target = FieldRef::new(id(1), "x");
        let types = vec![
            ObjectTypeDeclaration::new(
                id(1),
                "A",
                vec![FieldDeclaration::new(
                    "x",
                    ValueType::Integer,
                    Presence::Required,
                )],
            ),
            ObjectTypeDeclaration::new(
                id(2),
                "B1",
                vec![
                    FieldDeclaration::new("y", ValueType::Integer, Presence::Required)
                        .with_redefines(target.clone()),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(
                id(3),
                "B2",
                vec![
                    FieldDeclaration::new("z", ValueType::Integer, Presence::Required)
                        .with_redefines(target.clone()),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(
                id(4),
                "C",
                vec![
                    FieldDeclaration::new("w", ValueType::Integer, Presence::Required)
                        .with_redefines(target.clone()),
                ],
            )
            .with_supertypes(vec![id(2), id(3)]),
        ];
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            types,
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("C dominates both parent redefinitions");
        let initial = pending.spent();
        let left = pending
            .parent_field(id(4), id(2), &target, "C.self.w", 1_u8)
            .expect("B1 lineage resolves");
        assert_eq!(left.field, FieldRef::new(id(2), "y"));
        assert_eq!(left.value_type, &ValueType::Integer);
        assert_eq!(left.presence, Presence::Required);
        assert_eq!(left.source, "C.self.w");
        assert_eq!(left.observation, 1);
        let right = pending
            .parent_field(id(4), id(3), &target, "C.self.w", 2_u8)
            .expect("B2 lineage resolves");
        assert_eq!(right.field, FieldRef::new(id(3), "z"));
        assert_eq!(right.source, "C.self.w");
        assert_eq!(right.observation, 2);
        assert!(pending.spent() > initial + 2);
        assert!(matches!(
            pending.parent_field(id(4), id(1), &target, "C.self.w", 3_u8),
            Err(PendingFieldFailure::NotImmediateParent { child, parent })
                if child == id(4) && parent == id(1)
        ));
        assert!(matches!(
            pending.parent_field(id(4), id(2), &FieldRef::new(id(3), "z"), "C.self.w", 4_u8),
            Err(PendingFieldFailure::UnknownTarget(missing)) if missing == FieldRef::new(id(3), "z")
        ));
        let completed = pending.complete().expect("safe slots complete");
        assert_eq!(
            completed.attribute(id(4), "w").expect("C slot").identity(),
            FieldRef::new(id(4), "w")
        );
    }

    /// The parent projection must not substitute the child's narrowed type
    /// or required presence for the selected parent's declaration.
    #[trace("TC-909", "FR-110-AC-5")]
    #[test]
    fn pending_parent_projection_retains_distinct_parent_type_and_presence() {
        let cancel = filament_exact::Cancel::new();
        let target = FieldRef::new(id(1), "f");
        let declarations = [
            ObjectTypeDeclaration::new(
                id(1),
                "Parent",
                vec![FieldDeclaration::new(
                    "f",
                    ValueType::Reference(id(3)),
                    Presence::Optional,
                )],
            ),
            ObjectTypeDeclaration::new(
                id(2),
                "Child",
                vec![
                    FieldDeclaration::new("f", ValueType::Reference(id(4)), Presence::Required)
                        .with_redefines(target.clone()),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(id(3), "Target", vec![]),
            ObjectTypeDeclaration::new(id(4), "Subtype", vec![]).with_supertypes(vec![id(3)]),
        ];
        let mut pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations,
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("narrowed declaration is structurally valid");
        let child = pending
            .declared_field(id(2), "f")
            .expect("child declaration");
        assert_eq!(child.value_type, &ValueType::Reference(id(4)));
        assert_eq!(child.presence, Presence::Required);
        let projected = pending
            .parent_field(id(2), id(1), &target, "C.self.f", 41_u8)
            .expect("parent lineage resolves");
        assert_eq!(projected.field, target);
        assert_eq!(projected.value_type, &ValueType::Reference(id(3)));
        assert_eq!(projected.presence, Presence::Optional);
        assert_eq!(projected.source, "C.self.f");
        assert_eq!(projected.observation, 41);
    }

    /// The same structural and resource refusals precede the caller verdict.
    #[trace("TC-909", "FR-110-AC-2", "FR-110-AC-6")]
    #[test]
    fn staged_structural_and_resource_failures_keep_typed_causes() {
        let cancel = filament_exact::Cancel::new();
        let unknown_member = [ObjectTypeDeclaration::new(
            id(1),
            "UnknownMember",
            vec![FieldDeclaration::new(
                "f",
                ValueType::Reference(id(9)),
                Presence::Required,
            )],
        )];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [],
                unknown_member,
                TypeEnvironmentLimits::default(),
                &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
                ..
            }))
        ));
        let missing_supertype =
            [ObjectTypeDeclaration::new(id(1), "Missing", vec![]).with_supertypes(vec![id(9)])];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [], missing_supertype, TypeEnvironmentLimits::default(), &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::UnknownObjectType(key), ..
            })) if key == id(9)
        ));
        let supertype_cycle = [
            ObjectTypeDeclaration::new(id(1), "A", vec![]).with_supertypes(vec![id(2)]),
            ObjectTypeDeclaration::new(id(2), "B", vec![]).with_supertypes(vec![id(1)]),
        ];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [], supertype_cycle, TypeEnvironmentLimits::default(), &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::GeneralizationCycle { cycle }, ..
            })) if cycle.len() == 3 && cycle.first() == cycle.last()
        ));
        #[allow(
            clippy::disallowed_methods,
            reason = "test supplies checked composite identities"
        )]
        let composite_key = crate::test_identity::node(17);
        #[allow(
            clippy::disallowed_methods,
            reason = "test supplies checked composite identities"
        )]
        let other_composite_key = crate::test_identity::node(18);
        let composite_cycle = [
            CompositeDeclaration::new(composite_key.clone(), "A", CompositeShape::Tuple(vec![]))
                .with_supertypes(vec![other_composite_key.clone()]),
            CompositeDeclaration::new(
                other_composite_key.clone(),
                "B",
                CompositeShape::Tuple(vec![]),
            )
            .with_supertypes(vec![composite_key.clone()]),
        ];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                composite_cycle, [], TypeEnvironmentLimits::default(), &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::CompositeGeneralizationCycle { cycle }, ..
            })) if cycle.len() == 3 && cycle.first() == cycle.last()
        ));
        let bad_target = vec![
            ObjectTypeDeclaration::new(
                id(2),
                "Child",
                vec![
                    FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                        .with_redefines(FieldRef::new(id(1), "missing")),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(id(1), "Parent", vec![]),
        ];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [],
                bad_target,
                TypeEnvironmentLimits::default(),
                &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionTarget(_),
                ..
            }))
        ));
        let mut unrelated = parent_child(ValueType::Reference(id(5)), ValueType::Reference(id(3)));
        unrelated.push(ObjectTypeDeclaration::new(id(3), "Target", vec![]));
        unrelated.push(ObjectTypeDeclaration::new(id(5), "Other", vec![]));
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [],
                unrelated,
                TypeEnvironmentLimits::default(),
                &cancel
            )
            .expect("unrelated structure admits")
            .complete(),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionWidens(_),
                ..
            }))
        ));
        let limit = TypeEnvironmentLimits {
            ancestor_steps: 0,
            ..TypeEnvironmentLimits::default()
        };
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel([], parent_child(ValueType::Integer, ValueType::Integer), limit, &cancel),
            Err(EnvironmentFailure::Limit(found)) if found.kind() == EnvironmentLimitKind::AncestorSteps
        ));
        let one_edge = TypeEnvironmentLimits {
            ancestor_steps: 1,
            ..TypeEnvironmentLimits::default()
        };
        assert!(TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            one_edge,
            &cancel
        )
        .is_ok());
        let conflict = vec![
            ObjectTypeDeclaration::new(
                id(1),
                "Root",
                vec![FieldDeclaration::new(
                    "f",
                    ValueType::Integer,
                    Presence::Required,
                )],
            ),
            ObjectTypeDeclaration::new(
                id(2),
                "Left",
                vec![
                    FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                        .with_redefines(FieldRef::new(id(1), "f")),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(
                id(3),
                "Right",
                vec![
                    FieldDeclaration::new("f", ValueType::Integer, Presence::Required)
                        .with_redefines(FieldRef::new(id(1), "f")),
                ],
            )
            .with_supertypes(vec![id(1)]),
            ObjectTypeDeclaration::new(id(4), "Join", vec![]).with_supertypes(vec![id(2), id(3)]),
        ];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [],
                conflict,
                TypeEnvironmentLimits::default(),
                &cancel
            ),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionConflict(_),
                ..
            }))
        ));
        let duplicate = vec![
            ObjectTypeDeclaration::new(
                id(1),
                "Left",
                vec![FieldDeclaration::new(
                    "f",
                    ValueType::Integer,
                    Presence::Required,
                )],
            ),
            ObjectTypeDeclaration::new(
                id(2),
                "Right",
                vec![FieldDeclaration::new(
                    "f",
                    ValueType::Integer,
                    Presence::Required,
                )],
            ),
            ObjectTypeDeclaration::new(id(3), "Join", vec![]).with_supertypes(vec![id(1), id(2)]),
        ];
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel([], duplicate, TypeEnvironmentLimits::default(), &cancel),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::DuplicateMember(name), ..
            })) if name == "f"
        ));
        let limit = TypeEnvironmentLimits {
            work_units: 0,
            ..TypeEnvironmentLimits::default()
        };
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel([], parent_child(ValueType::Integer, ValueType::Integer), limit, &cancel),
            Err(EnvironmentFailure::Limit(found)) if found.kind() == EnvironmentLimitKind::WorkUnits && found.configured_bound() == 0 && found.actual() > 0
        ));
        let baseline_spent = TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("staging admits")
        .spent();
        assert!(TypeEnvironment::stage_model_with_cancel(
            [],
            parent_child(ValueType::Integer, ValueType::Integer),
            TypeEnvironmentLimits {
                work_units: baseline_spent,
                ..TypeEnvironmentLimits::default()
            },
            &cancel,
        )
        .is_ok());
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [], parent_child(ValueType::Integer, ValueType::Integer),
                TypeEnvironmentLimits { work_units: baseline_spent - 1, ..TypeEnvironmentLimits::default() },
                &cancel,
            ),
            Err(EnvironmentFailure::Limit(found))
                if found.kind() == EnvironmentLimitKind::WorkUnits
                    && found.configured_bound() == baseline_spent - 1
                    && found.actual() == u128::from(baseline_spent)
        ));
        let cancelled = filament_exact::Cancel::new();
        cancelled.cancel(filament_exact::CancelCause::Requested);
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel([], parent_child(ValueType::Integer, ValueType::Integer), TypeEnvironmentLimits::default(), &cancelled),
            Err(EnvironmentFailure::Limit(found)) if found.kind() == EnvironmentLimitKind::WorkUnits
        ));
        assert_eq!(
            cancelled.tripped(),
            Some(filament_exact::CancelCause::Requested)
        );
    }

    /// A proper reference subtype is safe for the completed parent slot.
    #[trace("TC-909", "FR-110-AC-7")]
    #[test]
    fn reference_redefinition_accepts_only_subtype_and_preserves_identity() {
        let cancel = filament_exact::Cancel::new();
        let declarations = || {
            let mut types = parent_child(ValueType::Reference(id(4)), ValueType::Reference(id(3)));
            types.push(ObjectTypeDeclaration::new(id(3), "Target", vec![]));
            types.push(
                ObjectTypeDeclaration::new(id(4), "Subtype", vec![]).with_supertypes(vec![id(3)]),
            );
            types.push(ObjectTypeDeclaration::new(id(5), "Unrelated", vec![]));
            types
        };
        let completed = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations(),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("structure admits")
        .complete()
        .expect("subtype safety admits");
        let reference = Value::Reference(ObjectReference::new(
            crate::test_identity::universe(7),
            id(4),
            ObjectId::new("object").expect("identity"),
        ));
        let parent_field = completed.attribute(id(1), "f").expect("parent field");
        let child_field = completed
            .attribute(id(2), "f")
            .expect("effective child field");
        assert_eq!(
            parent_field.field().value_type(),
            &ValueType::Reference(id(3))
        );
        assert_eq!(
            child_field.field().value_type(),
            &ValueType::Reference(id(4))
        );
        assert!(child_field.stands_for(&FieldRef::new(id(1), "f")));
        assert!(completed
            .admits(parent_field.field().value_type(), &reference)
            .expect("admission reserves storage"));
        assert!(completed
            .admits(child_field.field().value_type(), &reference)
            .expect("admission reserves storage"));
        let unrelated = Value::Reference(ObjectReference::new(
            crate::test_identity::universe(7),
            id(5),
            ObjectId::new("other").expect("identity"),
        ));
        assert!(!completed
            .admits(parent_field.field().value_type(), &unrelated)
            .expect("admission reserves storage"));
        let Value::Reference(actual) = reference else {
            panic!("reference fixture")
        };
        assert_eq!(actual.object_type(), &id(4));
        let mut reversed = parent_child(ValueType::Reference(id(3)), ValueType::Reference(id(4)));
        reversed.push(ObjectTypeDeclaration::new(id(3), "Target", vec![]));
        reversed.push(
            ObjectTypeDeclaration::new(id(4), "Subtype", vec![]).with_supertypes(vec![id(3)]),
        );
        assert!(matches!(
            TypeEnvironment::stage_model_with_cancel(
                [],
                reversed,
                TypeEnvironmentLimits::default(),
                &cancel
            )
            .expect("reverse structure admits")
            .complete(),
            Err(EnvironmentFailure::Refused(InvalidDeclaration {
                cause: DeclarationCause::RedefinitionWidens(_),
                ..
            }))
        ));
    }
}

#[cfg(test)]
mod ancestor_steps_tests {
    use alloc::format;

    use ix_trace_rs::trace;

    use super::*;

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture needs an EffectiveId; production code mints none"
    )]
    fn id(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    fn object(byte: u8, supertypes: &[u8]) -> ObjectTypeDeclaration {
        ObjectTypeDeclaration::new(id(byte), format!("T{byte}"), vec![])
            .with_supertypes(supertypes.iter().map(|general| id(*general)).collect())
    }

    fn admit(types: Vec<ObjectTypeDeclaration>, ancestor_steps: u64) -> Admission<TypeEnvironment> {
        TypeEnvironment::bounded(
            [],
            types,
            TypeEnvironmentLimits {
                ancestor_steps,
                ..TypeEnvironmentLimits::default()
            },
        )
    }

    /// FSL FR-082-AC-6: `ancestor_steps` counts `supertypes` edges over a
    /// type's closure, never its types or its chain depth. A diamond
    /// `D -> B, C, A; B -> A; C -> A` has five edges over four types and no
    /// chain longer than two, so it admits at 5 and stops at 4. The refusal
    /// names the ceiling and, as its actual counter, the ceiling plus one:
    /// the edge the walk would stop at.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn ancestor_steps_counts_the_closure_edges_not_the_types_or_the_depth() {
        let diamond = || {
            vec![
                object(1, &[]),
                object(2, &[1]),
                object(3, &[1]),
                object(4, &[2, 3, 1]),
            ]
        };
        assert!(admit(diamond(), 5).is_ok());
        let Err(EnvironmentFailure::Limit(limit)) = admit(diamond(), 4) else {
            panic!("four edges are fewer than the diamond's five");
        };
        assert_eq!(limit.kind(), EnvironmentLimitKind::AncestorSteps);
        assert_eq!(limit.configured_bound(), 4);
        assert_eq!(limit.actual(), 5);
    }

    /// A chain of `n` edges admits at `n` and stops at `n - 1`.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn a_chain_of_n_edges_admits_at_n_and_stops_at_n_minus_one() {
        let chain = || {
            vec![
                object(1, &[]),
                object(2, &[1]),
                object(3, &[2]),
                object(4, &[3]),
            ]
        };
        assert!(admit(chain(), 3).is_ok());
        assert!(matches!(
            admit(chain(), 2),
            Err(EnvironmentFailure::Limit(limit)) if limit.actual() == 3
        ));
    }

    /// The default is NFR-012's 16777216 edges.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn the_default_ceiling_is_sixteen_million_edges() {
        assert_eq!(TypeEnvironmentLimits::default().ancestor_steps, 16_777_216);
    }
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "the fixtures supply checked declaration identities without minting them in production"
)]
mod nested_conformance_tests {
    use super::*;
    use crate::supplied_membership::MembershipEvent;
    use filament_exact::{
        form, from_admitted, CollectionKind, CollectionType, ObjectId, ObjectReference,
        OptionValue, ScalarLimits,
    };
    use ix_trace_rs::trace;

    /// The chain `P <- M <- C` (so `C` is a grandchild of `P`), the
    /// unrelated `U` (each a record with one `label` field), a record and a
    /// tuple holding `P` members, and a parent/child object-type pair.
    struct Fixture {
        types: TypeEnvironment,
        p: NodeKey,
        m: NodeKey,
        c: NodeKey,
        u: NodeKey,
        holder_record: NodeKey,
        holder_tuple: NodeKey,
        parent_object: EffectiveId,
        child_object: EffectiveId,
        stranger_object: EffectiveId,
    }

    fn fixture() -> Fixture {
        let [p, m, c, u, holder_record, holder_tuple] =
            [41, 42, 43, 44, 51, 52].map(crate::test_identity::node);
        let [parent_object, child_object, stranger_object] =
            [71, 72, 73].map(crate::test_identity::effective);
        let record = |key, name: &str, supertypes: Vec<NodeKey>| {
            CompositeDeclaration::new(
                key,
                name,
                CompositeShape::Record(vec![FieldDeclaration::new(
                    "label",
                    ValueType::String,
                    Presence::Required,
                )]),
            )
            .with_supertypes(supertypes)
        };
        let parent = ValueType::Composite(p.clone());
        let object = |key, name: &str, supertypes: Vec<EffectiveId>| {
            ObjectTypeDeclaration::new(key, name, vec![]).with_supertypes(supertypes)
        };
        let types = TypeEnvironment::new(
            [
                record(p.clone(), "P", vec![]),
                record(m.clone(), "M", vec![p.clone()]),
                record(c.clone(), "C", vec![m.clone()]),
                record(u.clone(), "U", vec![]),
                CompositeDeclaration::new(
                    holder_record.clone(),
                    "HolderRecord",
                    CompositeShape::Record(vec![
                        FieldDeclaration::new("member", parent.clone(), Presence::Required),
                        FieldDeclaration::new(
                            "maybe",
                            ValueType::option(parent.clone()),
                            Presence::Optional,
                        ),
                    ]),
                ),
                CompositeDeclaration::new(
                    holder_tuple.clone(),
                    "HolderTuple",
                    CompositeShape::Tuple(vec![parent]),
                ),
            ],
            [
                object(parent_object.clone(), "ParentObject", vec![]),
                object(
                    child_object.clone(),
                    "ChildObject",
                    vec![parent_object.clone()],
                ),
                object(stranger_object.clone(), "StrangerObject", vec![]),
            ],
        )
        .expect("acyclic ancestry admits");
        Fixture {
            types,
            p,
            m,
            c,
            u,
            holder_record,
            holder_tuple,
            parent_object,
            child_object,
            stranger_object,
        }
    }

    fn big_meter() -> Meter {
        Meter::new(ScalarLimits {
            integer_bits: 1024,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 1024,
            text_scalars: 1024,
            normalized_scalars: 1024,
            unit_edges: 1024,
            value_occurrences: 1024,
            work_units: 1024,
            result_units: 1024,
            projection_bytes: 0,
        })
    }

    impl Fixture {
        fn value(&self, key: NodeKey, label: &str) -> Value {
            self.types
                .record(
                    key,
                    vec![("label", FieldValue::Present(Value::String(label.into())))],
                )
                .expect("record fixture matches its declared shape")
        }
    }

    /// An `Option<payload_type>` built by the trusted constructor.
    fn option(payload_type: ValueType, payload: Option<Value>) -> Value {
        OptionValue::from_admitted(payload_type, payload)
    }

    fn collection_type(kind: CollectionKind, element: ValueType) -> CollectionType {
        CollectionType::new(kind, element, None)
    }

    /// A collection of `element` built by the trusted constructor.
    fn collection(kind: CollectionKind, element: ValueType, elements: Vec<Value>) -> Value {
        from_admitted(collection_type(kind, element), elements)
    }

    fn collection_kinds() -> [CollectionKind; 4] {
        [
            CollectionKind::Sequence,
            CollectionKind::Set,
            CollectionKind::Bag,
            CollectionKind::OrderedSet,
        ]
    }

    fn key_of(value: &Value) -> NodeKey {
        let Value::Composite(composite) = value else {
            panic!("expected a composite value");
        };
        composite.declaration().clone()
    }

    /// A container of `P` holding a conforming descendant is admitted and
    /// keeps the descendant's key.
    #[trace("TC-913", "FR-113-AC-3")]
    #[test]
    fn container_of_parent_admits_conforming_descendants() {
        let fx = fixture();
        let parent = ValueType::Composite(fx.p.clone());
        let child = fx.value(fx.c.clone(), "child");
        let intermediate = fx.value(fx.m.clone(), "intermediate");

        let present = option(parent.clone(), Some(child.clone()));
        assert!(fx
            .types
            .admits(&ValueType::option(parent.clone()), &present)
            .expect("admission reserves storage"));

        for kind in collection_kinds() {
            let value = collection(
                kind,
                parent.clone(),
                vec![intermediate.clone(), child.clone()],
            );
            let declared = ValueType::collection(collection_type(kind, parent.clone()));
            assert!(
                fx.types
                    .admits(&declared, &value)
                    .expect("admission reserves storage"),
                "{kind:?} of P"
            );
        }
        // The top-level `C` at `P` and `M` already passes.
        assert!(fx
            .types
            .admits(&parent, &child)
            .expect("admission reserves storage"));
        assert!(fx
            .types
            .admits(&ValueType::Composite(fx.m.clone()), &child)
            .expect("admission reserves storage"));
    }

    /// A nonconforming element or payload, a reversed slot and a
    /// retyped container are all refused.
    #[trace("TC-913", "FR-113-AC-3")]
    #[test]
    fn container_of_parent_refuses_nonconforming_contents_and_covariance() {
        let fx = fixture();
        let parent = ValueType::Composite(fx.p.clone());
        let child_type = ValueType::Composite(fx.c.clone());
        let intermediate_type = ValueType::Composite(fx.m.clone());
        let unrelated = fx.value(fx.u.clone(), "unrelated");
        let child = fx.value(fx.c.clone(), "child");
        let plain = fx.value(fx.p.clone(), "parent");

        // `U` inside `Option<P>` and every collection kind of `P`.
        let option_of_unrelated = option(parent.clone(), Some(unrelated.clone()));
        assert!(!fx
            .types
            .admits(&ValueType::option(parent.clone()), &option_of_unrelated)
            .expect("admission reserves storage"));
        for kind in collection_kinds() {
            let value = collection(kind, parent.clone(), vec![unrelated.clone()]);
            let declared = ValueType::collection(collection_type(kind, parent.clone()));
            assert!(
                !fx.types
                    .admits(&declared, &value)
                    .expect("admission reserves storage"),
                "{kind:?} of P holding U"
            );
        }

        // A `P` inside a container recorded and declared at `C` or `M`.
        for slot in [&child_type, &intermediate_type] {
            let held = option(slot.clone(), Some(plain.clone()));
            assert!(!fx
                .types
                .admits(&ValueType::option(slot.clone()), &held)
                .expect("admission reserves storage"));
            for kind in collection_kinds() {
                let value = collection(kind, slot.clone(), vec![plain.clone()]);
                let declared = ValueType::collection(collection_type(kind, slot.clone()));
                assert!(
                    !fx.types
                        .admits(&declared, &value)
                        .expect("admission reserves storage"),
                    "{kind:?} of {slot:?}"
                );
            }
        }

        // No covariance: `Option<C>` and `Sequence<C>` values at `P` slots.
        let option_of_child = option(child_type.clone(), Some(child.clone()));
        assert!(!fx
            .types
            .admits(&ValueType::option(parent.clone()), &option_of_child)
            .expect("admission reserves storage"));
        let sequence_of_child = collection(
            CollectionKind::Sequence,
            child_type.clone(),
            vec![child.clone()],
        );
        let sequence_of_parent =
            ValueType::collection(collection_type(CollectionKind::Sequence, parent.clone()));
        assert!(!fx
            .types
            .admits(&sequence_of_parent, &sequence_of_child)
            .expect("admission reserves storage"));
        // A collection kind never converts to another.
        let set_of_child_in_parent =
            collection(CollectionKind::Set, parent.clone(), vec![child.clone()]);
        assert!(!fx
            .types
            .admits(&sequence_of_parent, &set_of_child_in_parent)
            .expect("admission reserves storage"));
    }

    /// Nesting goes as deep as the value does, and one `U` among conforming
    /// elements refuses the whole value.
    #[trace("TC-913", "FR-113-AC-4")]
    #[test]
    fn nested_option_sequence_option_admits_by_conformance() {
        let fx = fixture();
        let parent = ValueType::Composite(fx.p.clone());
        let inner_option = ValueType::option(parent.clone());
        let sequence = collection_type(CollectionKind::Sequence, inner_option.clone());
        let declared = ValueType::option(ValueType::collection(sequence.clone()));
        let build = |elements: Vec<Value>| {
            let items = elements
                .into_iter()
                .map(|element| option(parent.clone(), Some(element)))
                .collect();
            option(
                ValueType::collection(sequence.clone()),
                Some(from_admitted(sequence.clone(), items)),
            )
        };

        let conforming = build(vec![
            fx.value(fx.c.clone(), "c"),
            fx.value(fx.p.clone(), "p"),
        ]);
        assert!(fx
            .types
            .admits(&declared, &conforming)
            .expect("admission reserves storage"));
        let mixed = build(vec![
            fx.value(fx.c.clone(), "c"),
            fx.value(fx.u.clone(), "u"),
            fx.value(fx.m.clone(), "m"),
        ]);
        assert!(!fx
            .types
            .admits(&declared, &mixed)
            .expect("admission reserves storage"));
    }

    /// A member that completes to a conforming child is kept; a member that
    /// completes to an unrelated composite stops with the checked invariant.
    #[trace("TC-913", "FR-113-AC-4")]
    #[test]
    fn evaluate_record_and_tuple_admit_members_by_conformance() {
        use crate::test_identity::{construction_account, construction_event};
        let describe = |_, ordinal| construction_event(ordinal);
        let fx = fixture();
        let (environment, record, tuple) =
            (&fx.types, fx.holder_record.clone(), fx.holder_tuple.clone());
        let child = fx.value(fx.c.clone(), "child");
        let unrelated = fx.value(fx.u.clone(), "unrelated");

        let supplied = child.clone();
        let result = environment
            .evaluate_record(
                record.clone(),
                vec![(
                    "member",
                    FieldExpression::Evaluate(Box::new(move |_| Ok(Outcome::Completed(supplied)))),
                )],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            )
            .expect("record construction refusals are decided first");
        let Outcome::Completed(Value::Composite(evaluated)) = result else {
            panic!("a conforming child member must complete the record");
        };
        let [FieldValue::Present(member), ..] = evaluated.slots() else {
            panic!("the member slot is present");
        };
        assert_eq!(key_of(member), fx.c.clone());

        let supplied = unrelated.clone();
        assert!(matches!(
            environment.evaluate_record(
                record.clone(),
                vec![(
                    "member",
                    FieldExpression::Evaluate(Box::new(move |_| Ok(Outcome::Completed(supplied)))),
                )],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            ),
            Ok(Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            }))
        ));

        let supplied = child.clone();
        let result = environment
            .evaluate_tuple(
                tuple.clone(),
                vec![Box::new(move |_| Ok(Outcome::Completed(supplied)))],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            )
            .expect("tuple arity matches");
        let Outcome::Completed(Value::Composite(evaluated)) = result else {
            panic!("a conforming child position must complete the tuple");
        };
        let [FieldValue::Present(position)] = evaluated.slots() else {
            panic!("the position is present");
        };
        assert_eq!(key_of(position), fx.c.clone());

        let supplied = unrelated;
        assert!(matches!(
            environment.evaluate_tuple(
                tuple.clone(),
                vec![Box::new(move |_| Ok(Outcome::Completed(supplied)))],
                &mut construction_account(1024, 1024).cursor(),
                &describe,
            ),
            Ok(Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            }))
        ));
    }

    /// Construction holding a `U` where a `P` is declared refuses with
    /// `TypeMismatch` naming the field or position, at the top level and
    /// inside an `Option`.
    #[trace("TC-913", "FR-113-AC-4")]
    #[test]
    fn construction_refuses_nonconforming_member_naming_the_component() {
        let fx = fixture();
        let (environment, record, tuple) =
            (&fx.types, fx.holder_record.clone(), fx.holder_tuple.clone());
        let parent = ValueType::Composite(fx.p.clone());
        let unrelated = fx.value(fx.u.clone(), "unrelated");
        let child = fx.value(fx.c.clone(), "child");

        let refusal = environment
            .record(
                record.clone(),
                vec![("member", FieldValue::Present(unrelated.clone()))],
            )
            .expect_err("a U at a P field is refused");
        assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
        assert_eq!(refusal.component, Component::Field("member".into()));

        let nested = option(parent.clone(), Some(unrelated.clone()));
        let refusal = environment
            .record(
                record.clone(),
                vec![
                    ("member", FieldValue::Present(child.clone())),
                    ("maybe", FieldValue::Present(nested.clone())),
                ],
            )
            .expect_err("a U inside an Option<P> field is refused");
        assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
        assert_eq!(refusal.component, Component::Field("maybe".into()));

        let kept = option(parent, Some(child.clone()));
        environment
            .record(
                record.clone(),
                vec![
                    ("member", FieldValue::Present(child)),
                    ("maybe", FieldValue::Present(kept)),
                ],
            )
            .expect("conforming members construct");

        let refusal = environment
            .tuple(tuple, vec![unrelated])
            .expect_err("a U at a P position is refused");
        assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
        assert_eq!(refusal.component, Component::Position(0));
    }

    fn operand_result(fx: &Fixture, source: ValueType, value: &Value) -> Result<Value, Stop> {
        let units = UnitTable::default();
        operand_value(
            &fx.types,
            &EqualityOperand::typed(source),
            value,
            &UnitScope::new(&units),
            &mut big_meter(),
        )
    }

    /// A composite equality operand is checked by conformance, directly and
    /// through an `Option` payload or collection element, and keeps its key.
    #[trace("TC-913", "FR-113-AC-5")]
    #[test]
    fn operand_value_checks_composite_operands_by_conformance() {
        let fx = fixture();
        let parent = ValueType::Composite(fx.p.clone());

        for key in [fx.c.clone(), fx.m.clone()] {
            let value = fx.value(key.clone(), "held");
            let admitted =
                operand_result(&fx, parent.clone(), &value).expect("conforming operand admits");
            assert_eq!(key_of(&admitted), key);
        }

        let child = fx.value(fx.c.clone(), "child");
        let wrapped = option(parent.clone(), Some(child.clone()));
        let admitted = operand_result(&fx, ValueType::option(parent.clone()), &wrapped)
            .expect("Option<P> holding C admits");
        assert!(matches!(admitted, Value::Option(_)));
        let sequence = collection(
            CollectionKind::Sequence,
            parent.clone(),
            vec![child.clone()],
        );
        let sequence_type =
            ValueType::collection(collection_type(CollectionKind::Sequence, parent.clone()));
        operand_result(&fx, sequence_type.clone(), &sequence)
            .expect("Sequence<P> holding C admits");

        let expected = CheckedInvariantCause::EqualityOperandSourceNotAdmitted;
        let cases = [
            (parent.clone(), fx.value(fx.u.clone(), "u")),
            (
                ValueType::Composite(fx.c.clone()),
                fx.value(fx.p.clone(), "p"),
            ),
            (
                ValueType::option(parent.clone()),
                option(parent.clone(), Some(fx.value(fx.u.clone(), "u"))),
            ),
            (
                sequence_type,
                collection(
                    CollectionKind::Sequence,
                    parent,
                    vec![fx.value(fx.u.clone(), "u")],
                ),
            ),
        ];
        for (source, value) in cases {
            assert!(
                matches!(
                    operand_result(&fx, source.clone(), &value),
                    Err(Stop::Refused(Refusal::CheckedInvariant { cause })) if cause == expected
                ),
                "{source:?}"
            );
        }
    }

    /// A `Reference<T>` operand is still checked by kind only.
    #[trace("TC-913", "FR-113-AC-5")]
    #[test]
    fn operand_value_checks_reference_operand_by_kind_only() {
        let fx = fixture();
        let declared = crate::test_identity::effective(61);
        let other = crate::test_identity::effective(62);
        let reference = Value::Reference(ObjectReference::new(
            crate::test_identity::universe(63),
            other,
            ObjectId::new("object").expect("non-empty identity"),
        ));
        let admitted = operand_result(&fx, ValueType::Reference(declared.clone()), &reference)
            .expect("a reference operand is admitted by kind");
        assert!(matches!(admitted, Value::Reference(_)));
        assert!(matches!(
            operand_result(
                &fx,
                ValueType::Reference(declared.clone()),
                &Value::Boolean(true)
            ),
            Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted
            }))
        ));
    }

    /// A `Reference<T>` inside an `Option` or collection is admitted by
    /// conformance of its object type, not by the recorded type alone.
    #[trace("TC-913", "FR-113-AC-7")]
    #[test]
    fn reference_inside_container_is_admitted_by_object_type_conformance() {
        let fx = fixture();
        let reference = |object_type| {
            Value::Reference(ObjectReference::new(
                crate::test_identity::universe(74),
                object_type,
                ObjectId::new("object").expect("non-empty identity"),
            ))
        };
        let declared_parent = ValueType::Reference(fx.parent_object.clone());
        let declared_child = ValueType::Reference(fx.child_object.clone());
        let option_at = |recorded: &ValueType, held| option(recorded.clone(), Some(held));
        let option_type = ValueType::option(declared_parent.clone());
        // A conforming object type, and the identical one, are admitted.
        for object_type in [fx.child_object.clone(), fx.parent_object.clone()] {
            let held = option_at(&declared_parent, reference(object_type.clone()));
            assert!(
                fx.types
                    .admits(&option_type, &held)
                    .expect("admission reserves storage"),
                "{object_type:?}"
            );
        }
        // An unrelated object type and a supertype at a child slot are refused,
        // although the recorded payload type alone would admit them.
        let stranger = option_at(&declared_parent, reference(fx.stranger_object.clone()));
        assert!(!fx
            .types
            .admits(&option_type, &stranger)
            .expect("admission reserves storage"));
        let reversed = option_at(&declared_child, reference(fx.parent_object.clone()));
        assert!(!fx
            .types
            .admits(&ValueType::option(declared_child.clone()), &reversed)
            .expect("admission reserves storage"));
        // Likewise for a collection element.
        let sequence_type = collection_type(CollectionKind::Sequence, declared_parent.clone());
        let declared = ValueType::collection(sequence_type);
        let conforming = collection(
            CollectionKind::Sequence,
            declared_parent.clone(),
            vec![reference(fx.child_object.clone())],
        );
        assert!(fx
            .types
            .admits(&declared, &conforming)
            .expect("admission reserves storage"));
        let unrelated = collection(
            CollectionKind::Sequence,
            declared_parent,
            vec![
                reference(fx.child_object.clone()),
                reference(fx.stranger_object.clone()),
            ],
        );
        assert!(!fx
            .types
            .admits(&declared, &unrelated)
            .expect("admission reserves storage"));
    }

    /// `Set<P>` and `Bag<P>` holding a `C` and a `P` of equal shared fields
    /// have two elements and are admitted. This vector rests on the
    /// filament-exact collection and equality changes of FR-376 to FR-378.
    #[trace("TC-913", "FR-113-AC-6")]
    #[test]
    fn set_and_bag_of_parent_keep_equal_field_child_and_parent_distinct() {
        let fx = fixture();
        let parent = ValueType::Composite(fx.p.clone());
        for kind in [CollectionKind::Set, CollectionKind::Bag] {
            let collection_type = collection_type(kind, parent.clone());
            let Outcome::Completed(formed) = form(
                &collection_type,
                vec![
                    fx.value(fx.c.clone(), "same"),
                    fx.value(fx.p.clone(), "same"),
                ],
                &mut big_meter(),
            ) else {
                panic!("{kind:?} formation completes");
            };
            let Value::Collection(held) = &formed else {
                panic!("collection value");
            };
            assert_eq!(held.elements().len(), 2, "{kind:?} keeps both");
            assert!(fx
                .types
                .admits(&ValueType::collection(collection_type), &formed)
                .expect("admission reserves storage"));
        }
    }
    /// Walk one occurrence, returning the failure's cause, part and the
    /// descriptor-query events that fired.
    fn walk_failure(
        types: &TypeEnvironment,
        expected: &ValueType,
        value: &Value,
    ) -> (
        Result<(), SuppliedAdmissionError<InvalidMembershipCause>>,
        MembershipPart,
        Vec<MembershipEvent>,
    ) {
        let mut arena = MembershipPathArena::new().expect("arena");
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let mut events = Vec::new();
        let result = types.admits_walk::<InvalidMembershipCause>(
            expected,
            value,
            &mut arena,
            at,
            &mut |event, _| {
                events.push(event);
                Ok(())
            },
            &GlobalReservations,
            membership::SequenceOccurrences::Refuse,
        );
        let part = match &result {
            Err(SuppliedAdmissionError::Invalid { locus, .. }) => {
                arena.resolve(*locus).expect("resolves").part()
            }
            _ => MembershipPart::Value,
        };
        (result, part, events)
    }

    /// Conformance failures and an unsupported union value each carry their
    /// own typed cause, and a conformance check is preceded by a descriptor
    /// query.
    /// Trace: FR-109-AC-4
    #[trace("TC-908", "FR-109-AC-4")]
    #[test]
    fn conformance_and_union_failures_have_distinct_causes() {
        let fx = fixture();
        let cause =
            |result: &Result<(), SuppliedAdmissionError<InvalidMembershipCause>>| match result {
                Err(SuppliedAdmissionError::Invalid { cause, .. }) => Some(*cause),
                _ => None,
            };
        let (composite, part, events) = walk_failure(
            &fx.types,
            &ValueType::Composite(fx.p.clone()),
            &fx.value(fx.u.clone(), "stranger"),
        );
        assert_eq!(
            cause(&composite),
            Some(InvalidMembershipCause::CompositeConformance)
        );
        assert_eq!(part, MembershipPart::Descriptor(0));
        assert_eq!(
            events,
            [
                MembershipEvent::ValueVisit,
                MembershipEvent::DescriptorQuery
            ]
        );
        let reference = Value::Reference(ObjectReference::new(
            crate::test_identity::universe(74),
            fx.stranger_object.clone(),
            ObjectId::new("object").expect("non-empty identity"),
        ));
        let (reference, part, _) = walk_failure(
            &fx.types,
            &ValueType::Reference(fx.parent_object.clone()),
            &reference,
        );
        assert_eq!(
            cause(&reference),
            Some(InvalidMembershipCause::ReferenceConformance)
        );
        assert_eq!(part, MembershipPart::Descriptor(0));
        let union = filament_exact::UnionValue::from_admitted(
            filament_exact::UnionMember::from_admitted(fx.p.clone(), "m")
                .expect("fixture union member"),
            vec![Value::Integer(Integer::one())],
        );
        let (union, part, _) = walk_failure(&fx.types, &ValueType::Composite(fx.p.clone()), &union);
        assert_eq!(
            cause(&union),
            Some(InvalidMembershipCause::UnsupportedUnion)
        );
        assert_eq!(part, MembershipPart::Value);
    }
}

#[cfg(test)]
mod caller_work_query_tests {
    use alloc::format;

    use super::*;
    use ix_trace_rs::trace;

    #[derive(Debug, Eq, PartialEq)]
    enum CallerStop {
        Budget,
        Cancelled,
    }

    fn object_type(id: u64, supertypes: &[u64]) -> ObjectTypeDeclaration {
        let key = crate::test_identity::effective(id);
        ObjectTypeDeclaration::new(key, format!("T{id}"), vec![]).with_supertypes(
            supertypes
                .iter()
                .map(|supertype| crate::test_identity::effective(*supertype))
                .collect(),
        )
    }

    /// Caller denial and cancellation stop the native union-handle and
    /// composite-index lookups before the refused comparison.
    #[trace(
        "FR-113-AC-9",
        "FR-113-AC-11",
        "FR-113-AC-12",
        "FR-113-AC-13",
        "TC-912"
    )]
    #[test]
    fn composite_lookup_charges_each_native_comparison_and_returns_caller_errors() {
        let handle = crate::test_identity::node(1);
        let final_key = crate::test_identity::node(40);
        let member = UnionMemberDeclaration::resolved(
            Identifier::new("Only").expect("fixture union member"),
            vec![],
        );
        let mut environment = TypeEnvironment::new(
            [CompositeDeclaration::new(
                handle.clone(),
                "OnlyUnion",
                CompositeShape::Union(vec![member]),
            )],
            [],
        )
        .expect("fixture union is admitted");
        environment
            .seal_union_verified(
                handle.clone(),
                final_key.clone(),
                vec![
                    UnionMember::from_admitted(final_key.clone(), "Only").expect("fixture binding")
                ],
            )
            .expect("fixture union seals");

        let mut comparisons = 0;
        let mut permit = || {
            comparisons += 1;
            Ok::<(), CallerStop>(())
        };
        let found = environment
            .composite_with_work(final_key.clone(), &mut permit)
            .expect("caller work permits lookup");
        assert_eq!(comparisons, 2);
        assert_eq!(
            found.map(CompositeDeclaration::key),
            environment
                .composite(final_key.clone())
                .map(CompositeDeclaration::key)
        );

        let mut denied = 0;
        let mut stop_for_budget = || {
            denied += 1;
            if denied == 2 {
                Err(CallerStop::Budget)
            } else {
                Ok(())
            }
        };
        assert_eq!(
            environment.composite_with_work(final_key.clone(), &mut stop_for_budget),
            Err(CallerStop::Budget)
        );
        assert_eq!(denied, 2);

        let mut cancelled = 0;
        let mut stop_for_cancel = || {
            cancelled += 1;
            if cancelled == 1 {
                Err(CallerStop::Cancelled)
            } else {
                Ok(())
            }
        };
        assert_eq!(
            environment.composite_with_work(final_key, &mut stop_for_cancel),
            Err(CallerStop::Cancelled)
        );
        assert_eq!(cancelled, 1);
    }

    /// Object identity and ancestry comparisons are caller-funded without
    /// changing reflexive, proper-ancestor, or unknown-key results.
    #[trace(
        "FR-113-AC-10",
        "FR-113-AC-11",
        "FR-113-AC-12",
        "FR-113-AC-13",
        "FR-113-AC-14",
        "TC-912"
    )]
    #[test]
    fn conformance_query_charges_native_comparisons_and_preserves_results() {
        let root = crate::test_identity::effective(1);
        let child = crate::test_identity::effective(3);
        let unknown = crate::test_identity::effective(9);
        let environment = TypeEnvironment::new(
            [],
            vec![
                object_type(1, &[]),
                object_type(2, &[1]),
                object_type(3, &[2]),
            ],
        )
        .expect("fixture ancestry is admitted");

        let mut comparisons = 0;
        let mut permit = || {
            comparisons += 1;
            Ok::<(), CallerStop>(())
        };
        assert!(environment
            .conforms_with_work(child.clone(), root.clone(), &mut permit)
            .expect("caller work permits ancestry query"));
        assert!(comparisons > 1);
        assert_eq!(
            environment.conforms(child.clone(), root.clone()),
            environment
                .conforms_with_work(child.clone(), root.clone(), &mut || Ok::<_, CallerStop>(()))
                .expect("unbounded callback permits query")
        );
        assert!(!environment
            .conforms_with_work(child.clone(), unknown.clone(), &mut || Ok::<_, CallerStop>(
                ()
            ))
            .expect("unknown key is a normal negative result"));

        let mut reflexive_comparisons = 0;
        assert!(environment
            .conforms_with_work(root.clone(), root, &mut || {
                reflexive_comparisons += 1;
                Ok::<(), CallerStop>(())
            })
            .expect("reflexive comparison is permitted"));
        assert_eq!(reflexive_comparisons, 1);

        let mut denied = 0;
        let stop = environment.conforms_with_work(child, unknown, &mut || {
            denied += 1;
            if denied == 2 {
                Err(CallerStop::Cancelled)
            } else {
                Ok(())
            }
        });
        assert_eq!(stop, Err(CallerStop::Cancelled));
        assert_eq!(denied, 2);
    }

    /// Trace: FR-113-AC-17
    #[trace("TC-912", "FR-113-AC-17")]
    #[test]
    fn borrowed_identity_lookup_and_conformance_preserve_the_caller_error() {
        let root = crate::test_identity::effective(1);
        let child_declaration = object_type(3, &[2]);
        let child_key = child_declaration.key_ref();
        assert!(core::ptr::eq(child_key, child_declaration.key_ref()));

        let environment = TypeEnvironment::new(
            [],
            vec![
                object_type(1, &[]),
                object_type(2, &[1]),
                child_declaration.clone(),
            ],
        )
        .expect("fixture ancestry is admitted");
        assert_eq!(
            environment
                .object_type_ref(child_key)
                .map(ObjectTypeDeclaration::key_ref),
            Some(child_key)
        );

        let mut requested = 0;
        let denied = environment.conforms_with_work_ref(child_key, &root, &mut || {
            requested += 1;
            Err::<(), _>(CallerStop::Budget)
        });
        assert_eq!(denied, Err(CallerStop::Budget));
        assert_eq!(requested, 1);
    }

    /// Runtime type membership shares declaration and union resolution with
    /// the materializing route while preserving borrowed funded lookups.
    #[trace("TC-912", "FR-113-AC-18")]
    #[test]
    fn runtime_type_predicate_matches_materialization_and_stops_on_denial() {
        let record = crate::test_identity::node(1);
        let nested_record = crate::test_identity::nested_node();
        let union_handle = crate::test_identity::node(2);
        let union_final = crate::test_identity::node(40);
        let unsealed_union = crate::test_identity::node(50);
        let union_member = UnionMemberDeclaration::resolved(
            Identifier::new("Only").expect("fixture union member"),
            vec![],
        );
        let mut environment = TypeEnvironment::new(
            [
                CompositeDeclaration::new(record.clone(), "Record", CompositeShape::Record(vec![])),
                CompositeDeclaration::new(
                    nested_record.clone(),
                    "NestedRecord",
                    CompositeShape::Record(vec![]),
                ),
                CompositeDeclaration::new(
                    crate::test_identity::node(3),
                    "Tuple",
                    CompositeShape::Tuple(vec![]),
                ),
                CompositeDeclaration::new(
                    union_handle.clone(),
                    "Union",
                    CompositeShape::Union(vec![union_member]),
                ),
                CompositeDeclaration::new(
                    unsealed_union.clone(),
                    "UnsealedUnion",
                    CompositeShape::Union(vec![]),
                ),
            ],
            [],
        )
        .expect("fixture declarations are admitted");
        environment
            .seal_union_verified(
                union_handle.clone(),
                union_final.clone(),
                vec![UnionMember::from_admitted(union_final.clone(), "Only")
                    .expect("fixture binding")],
            )
            .expect("fixture union seals");

        let types = [
            ValueType::Boolean,
            ValueType::option(ValueType::collection(filament_exact::CollectionType::new(
                CollectionKind::Sequence,
                ValueType::Composite(record.clone()),
                None,
            ))),
            ValueType::map(
                filament_exact::MapType::new(
                    ValueType::Integer,
                    ValueType::option(ValueType::Composite(union_handle.clone())),
                    None,
                )
                .expect("primitive map key is valid"),
            ),
            ValueType::Composite(record),
            ValueType::Composite(nested_record.clone()),
            ValueType::Composite(crate::test_identity::node(3)),
            ValueType::Composite(union_handle.clone()),
            ValueType::Composite(union_final.clone()),
            ValueType::Composite(unsealed_union),
            ValueType::Composite(crate::test_identity::node(99)),
        ];
        for value_type in &types {
            let expected = environment.runtime_type(value_type).is_some();
            let mut calls = 0;
            let actual = environment
                .runtime_type_is_representable_with_work(value_type, &mut || {
                    calls += 1;
                    Ok::<(), CallerStop>(())
                })
                .expect("caller permits funded query");
            assert_eq!(actual, expected);
            if matches!(value_type, ValueType::Composite(_)) {
                assert!(calls > 0);
            }
        }
        assert_eq!(
            environment.runtime_type(&ValueType::Composite(union_final.clone())),
            Some(ValueType::Composite(union_final))
        );

        let mut deep_wrapper = ValueType::Composite(nested_record);
        for _ in 0..64 {
            deep_wrapper = ValueType::option(deep_wrapper);
        }
        let mut deep_wrapper_work = 0;
        assert!(environment
            .runtime_type_is_representable_with_work(&deep_wrapper, &mut || {
                deep_wrapper_work += 1;
                Ok::<(), CallerStop>(())
            })
            .expect("caller permits deep wrapper query"));
        assert!(deep_wrapper_work >= 64);

        let nested = ValueType::option(ValueType::Composite(union_handle));
        let mut admitted_work = 0;
        environment
            .runtime_type_is_representable_with_work(&nested, &mut || {
                admitted_work += 1;
                Ok::<(), CallerStop>(())
            })
            .expect("caller permits full query");
        for denied_at in 1..=admitted_work {
            let mut calls = 0;
            let denied = environment.runtime_type_is_representable_with_work(&nested, &mut || {
                calls += 1;
                if calls == denied_at {
                    Err(if denied_at == 1 {
                        CallerStop::Budget
                    } else {
                        CallerStop::Cancelled
                    })
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                denied,
                Err(if denied_at == 1 {
                    CallerStop::Budget
                } else {
                    CallerStop::Cancelled
                })
            );
            assert_eq!(calls, denied_at);
        }
    }
}

#[cfg(test)]
mod index_scaling_tests {
    use super::{
        EnvironmentFailure, GlobalReservations, InjectedReservations, OrderedIndex,
        ReservationDecision, StorageRequest, StorageUnit,
    };
    use core::cell::Cell;
    use core::cmp::Ordering;
    use ix_trace_rs::trace;

    struct Counted<'a>(usize, &'a Cell<usize>);

    impl PartialEq for Counted<'_> {
        fn eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }
    impl Eq for Counted<'_> {}
    impl PartialOrd for Counted<'_> {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Counted<'_> {
        fn cmp(&self, other: &Self) -> Ordering {
            self.1.set(self.1.get() + 1);
            self.0.cmp(&other.0)
        }
    }

    #[trace("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    #[test]
    fn native_index_initialization_is_admitted_before_append_middle_or_replacement_mutation() {
        for (key, occupied, expected_bytes, needs_initialization) in [
            (
                5_u32,
                super::ExistingEntry::Replace,
                core::mem::size_of::<(u32, u64)>(),
                true,
            ),
            (
                3,
                super::ExistingEntry::Replace,
                core::mem::size_of::<(u32, u64)>(),
                true,
            ),
            (2, super::ExistingEntry::Keep, 0, false),
        ] {
            let mut index: OrderedIndex<_, _> = [(2, 20_u64), (4, 40)].into();
            let original = index.clone();
            let mut growths = 0;
            let mut initials = 0;
            let allocations = allocation_counter::measure(|| {
                let result = index.insert_controlled(
                    key,
                    99,
                    &mut |_| Ok::<_, &'static str>(()),
                    &mut |left, right| Ok(left.cmp(right)),
                    (
                        |_| {
                            growths += 1;
                            Ok(())
                        },
                        &mut |bytes| {
                            initials += 1;
                            assert_eq!(bytes, expected_bytes);
                            Err("original initialization denial")
                        },
                    ),
                    occupied,
                );
                if needs_initialization {
                    assert_eq!(result, Err("original initialization denial"));
                } else {
                    assert_eq!(result, Ok(None));
                }
            });
            assert_eq!(allocations.count_total, 0);
            assert_eq!(
                growths, 0,
                "no reserve belongs to a denied initialization or retained existing row"
            );
            assert_eq!(initials, usize::from(needs_initialization));
            assert_eq!(
                index, original,
                "native backing remains unchanged at the declined action"
            );
        }
        let mut index: OrderedIndex<_, _> = [(2_u32, 20_u64), (4, 40)].into();
        let mut work = 0;
        assert_eq!(
            index.insert_controlled(
                2,
                99,
                &mut |_| {
                    work += 1;
                    Ok::<_, &str>(())
                },
                &mut |left, right| Ok(left.cmp(right)),
                (
                    |_| panic!("a moved replacement grows no storage"),
                    &mut |_| panic!("a moved replacement initializes no new logical length")
                ),
                super::ExistingEntry::Replace,
            ),
            Ok(Some(20))
        );
        assert_eq!(index.get(&2), Some(&99));
        for denied_at in 0..work {
            let mut index: OrderedIndex<_, _> = [(2_u32, 20_u64), (4, 40)].into();
            let original = index.clone();
            let mut visited = 0;
            let result = index.insert_controlled(
                2,
                99,
                &mut |_| {
                    let at = visited;
                    visited += 1;
                    if at == denied_at {
                        Err("original replacement action denial")
                    } else {
                        Ok(())
                    }
                },
                &mut |left, right| Ok(left.cmp(right)),
                (|_| panic!("a replacement grows no storage"), &mut |_| {
                    panic!("a replacement rebills no moved payload")
                }),
                super::ExistingEntry::Replace,
            );
            assert_eq!(result, Err("original replacement action denial"));
            assert_eq!(index, original);
            assert_eq!(visited, denied_at + 1);
        }
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn lookup_insert_and_remove_preserve_the_first_error_from_the_comparison_owner() {
        #[derive(Debug, Eq, PartialEq)]
        struct OriginalStop(usize);
        let native_comparisons = Cell::new(0);
        for route in 0..3 {
            let mut control = OrderedIndex::default();
            for key in (0..16).step_by(2) {
                control
                    .try_insert(Counted(key, &native_comparisons), key, &GlobalReservations)
                    .unwrap();
            }
            let comparisons = Cell::new(0);
            let mut compare = |left: &Counted<'_>, right: &Counted<'_>| {
                comparisons.set(comparisons.get() + 1);
                Ok::<_, OriginalStop>(left.cmp(right))
            };
            let key = Counted(3, &native_comparisons);
            match route {
                0 => assert_eq!(
                    control.get_with_comparison(&key, &mut || Ok(()), &mut compare),
                    Ok(None)
                ),
                1 => assert_eq!(
                    control.remove_with_comparison(&key, &mut |_| Ok(()), &mut compare),
                    Ok(None)
                ),
                2 => assert_eq!(
                    control.insert_with_comparison(
                        key,
                        3,
                        &mut |_| Ok(()),
                        &mut compare,
                        |entries| {
                            entries.try_reserve_exact(1).unwrap();
                            Ok(())
                        }
                    ),
                    Ok(None)
                ),
                _ => unreachable!(),
            }
            let actual_comparisons = comparisons.get();
            assert!(actual_comparisons > 0);
            for stop in 0..actual_comparisons {
                let mut index = OrderedIndex::default();
                for key in (0..16).step_by(2) {
                    index
                        .try_insert(Counted(key, &native_comparisons), key, &GlobalReservations)
                        .unwrap();
                }
                native_comparisons.set(0);
                let original_prefix = Cell::new(17);
                let calls = Cell::new(0);
                let mut compare = |left: &Counted<'_>, right: &Counted<'_>| {
                    calls.set(calls.get() + 1);
                    if original_prefix.get() == 17 + stop {
                        return Err(OriginalStop(original_prefix.get()));
                    }
                    original_prefix.set(original_prefix.get() + 1);
                    Ok(left.cmp(right))
                };
                let measured = allocation_counter::measure(|| {
                    let key = Counted(3, &native_comparisons);
                    match route {
                        0 => assert_eq!(
                            index.get_with_comparison(&key, &mut || Ok(()), &mut compare),
                            Err(OriginalStop(17 + stop))
                        ),
                        1 => assert_eq!(
                            index.remove_with_comparison(&key, &mut |_| Ok(()), &mut compare),
                            Err(OriginalStop(17 + stop))
                        ),
                        2 => assert_eq!(
                            index.insert_with_comparison(
                                key,
                                3,
                                &mut |_| Ok(()),
                                &mut compare,
                                |_| {
                                    panic!("a declined comparison cannot reach storage acquisition")
                                }
                            ),
                            Err(OriginalStop(17 + stop))
                        ),
                        _ => unreachable!(),
                    }
                });
                assert_eq!(measured.count_total, 0);
                assert_eq!(original_prefix.get(), 17 + stop);
                assert_eq!(
                    native_comparisons.get(),
                    stop,
                    "the declined or later key comparison never executes"
                );
                assert_eq!(calls.get(), stop + 1);
                assert_eq!(index.len(), 8);
                assert!(index
                    .iter()
                    .map(|(key, value)| (key.0, *value))
                    .eq((0..16).step_by(2).map(|n| (n, n))));
            }
        }
    }

    #[trace("FR-137-AC-2", "FR-137-AC-6")]
    #[test]
    fn ordinary_and_reserved_indexes_share_the_same_native_growth() {
        let mut ordinary = OrderedIndex::default();
        let ordinary_allocations = allocation_counter::measure(|| {
            for key in 0..4096 {
                ordinary.insert(key, key);
            }
        });
        let mut reserved = OrderedIndex::default();
        let reserved_allocations = allocation_counter::measure(|| {
            for key in 0..4096 {
                reserved.try_insert(key, key, &GlobalReservations).unwrap();
            }
        });
        assert_eq!(
            ordinary_allocations.count_total,
            reserved_allocations.count_total
        );
        assert_eq!(
            ordinary_allocations.bytes_total,
            reserved_allocations.bytes_total
        );
        assert!(ordinary.iter().eq(reserved.iter()));
        assert!(
            ordinary_allocations.count_total < 64,
            "ascending native growth must amortize allocation across rows"
        );
    }

    #[trace("FR-108-AC-1")]
    #[test]
    fn ascending_registry_insertion_uses_linear_key_comparisons() {
        for count in [128, 512, 2_048] {
            let compared = Cell::new(0);
            let mut index = OrderedIndex::default();
            let observed = Cell::new(None);
            let deny = |request| {
                observed.set(Some(request));
                ReservationDecision::AllocationDenied
            };
            let denied = index
                .try_insert(
                    Counted(0, &compared),
                    0,
                    &InjectedReservations { decide: &deny },
                )
                .map_err(EnvironmentFailure::from);
            let request = StorageRequest::new(1, StorageUnit::AdditionalElements);
            assert_eq!(observed.get(), Some(request));
            assert_eq!(denied, Err(EnvironmentFailure::Allocation(request)));
            assert_eq!(index.len(), 0);
            for n in 0..count {
                assert_eq!(
                    index.try_insert(Counted(n, &compared), n, &GlobalReservations),
                    Ok(None)
                );
            }
            assert!(
                compared.get() < count * 2,
                "{} key comparisons for {count} ascending insertions",
                compared.get()
            );
            assert_eq!(
                index
                    .keys()
                    .map(|key| key.0)
                    .collect::<alloc::vec::Vec<_>>(),
                (0..count).collect::<alloc::vec::Vec<_>>()
            );
            assert_eq!(
                index.try_insert(Counted(0, &compared), count, &GlobalReservations),
                Ok(Some(0))
            );
            assert_eq!(index.get(&Counted(0, &compared)), Some(&count));
        }
    }
}
