// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resolved topology and verified sealing through the real shared registry.
//! Fixture keys are producer-supplied identities, not a digest-minting oracle.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    compare_keys_bounded, Bounds, Cancel, CancelCause, CollectionKind, CollectionType, FieldValue,
    FloatType, IeeeWidth, IllTypedCause, Integer, NodeKey, Outcome, PhysicalStop, Presence, Stop,
    StorageBudget, StorageClass, UnionMember, Value, ValueType, VariantId,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, DeclarationCause, EnvironmentError, EnvironmentFailure,
    EqualityCheckError, EqualityOperand, EqualityOperator, FieldDeclaration, ObjectTypeDeclaration,
    RecursionEdges, TypeCheckError, TypeEnvironment, UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::object_closure::{
    ObjectClosure, ObjectClosureCause, ObjectClosureError,
};
use filament_semantic_value::supplied_membership::{
    InvalidMembershipCause, MembershipEvent, MembershipLocus, MembershipPart, MembershipPathArena,
    PathStep, SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn variant(owner: NodeKey, name: &str) -> VariantId {
    environment::variant(owner, name)
}

fn resolved(name: &str, positions: Vec<ValueType>) -> UnionMemberDeclaration {
    UnionMemberDeclaration::resolved(environment::identifier(name), positions)
}

fn binding(final_key: NodeKey, name: &str) -> UnionMember {
    environment::union_member(final_key, name)
}

fn shape() -> CompositeDeclaration {
    CompositeDeclaration::new(
        key(1),
        "Shape",
        CompositeShape::Union(vec![
            resolved("Empty", vec![]),
            resolved("Rect", vec![ValueType::Integer, ValueType::Integer]),
        ]),
    )
}

fn bindings(final_key: NodeKey) -> Vec<UnionMember> {
    vec![
        binding(final_key.clone(), "Empty"),
        binding(final_key, "Rect"),
    ]
}

fn integer(n: i64) -> Value {
    Value::Integer(Integer::from(n))
}

/// Admit under generous bounds; a failure is a test failure.
fn env(composites: impl IntoIterator<Item = CompositeDeclaration>) -> TypeEnvironment {
    environment::environment(composites, [])
}

fn seal(
    env: &mut TypeEnvironment,
    handle: NodeKey,
    final_key: NodeKey,
    members: Vec<UnionMember>,
) -> Result<(), EnvironmentError> {
    env.seal_union_verified(
        handle,
        final_key,
        members,
        &environment::bounds(),
        &environment::storage(),
    )
}

fn refused_seal(
    env: &mut TypeEnvironment,
    handle: NodeKey,
    final_key: NodeKey,
    members: Vec<UnionMember>,
) -> filament_semantic_value::declaration::InvalidDeclaration {
    match seal(env, handle, final_key, members) {
        Err(EnvironmentError::Failure(EnvironmentFailure::Refused(actual))) => actual,
        other => panic!("the seal must refuse: {other:?}"),
    }
}

fn admits(types: &TypeEnvironment, value_type: &ValueType, value: &Value) -> bool {
    environment::admits(types, value_type, value)
}

fn runtime(types: &TypeEnvironment, value_type: &ValueType) -> Option<ValueType> {
    types
        .runtime_type(value_type, &environment::bounds(), &environment::storage())
        .expect("generous bounds")
}

fn check_type(types: &TypeEnvironment, value_type: &ValueType) -> Result<(), TypeCheckError> {
    types.try_check_type(value_type, &environment::bounds(), &environment::storage())
}

fn equality_cause(
    types: &TypeEnvironment,
    left: ValueType,
    right: ValueType,
) -> Result<(), IllTypedCause> {
    match types.check_equality(
        EqualityOperator::Equal,
        EqualityOperand::typed(left),
        EqualityOperand::typed(right),
        &EnumMemberIndex::default(),
        &environment::bounds(),
        &environment::storage(),
    ) {
        Ok(_) => Ok(()),
        Err(EqualityCheckError::IllTyped(refusal)) => Err(refusal.cause),
        Err(other) => panic!("unexpected stop: {other:?}"),
    }
}

fn union(
    types: &TypeEnvironment,
    handle: NodeKey,
    member: VariantId,
    payload: Vec<Value>,
) -> Value {
    environment::construct_union(types, handle, member, payload).expect("the union constructs")
}

/// Nothing sealed: no final key, no sealed member bindings.
fn assert_unsealed(env: &TypeEnvironment) {
    assert_eq!(env.union_key(key(1)), None);
    assert_eq!(env.union_handle(key(40)), None);
    let CompositeShape::Union(members) = env
        .composite(&key(1), &common::bounds(), &common::storage())
        .unwrap()
        .unwrap()
        .shape()
    else {
        panic!("union registry required");
    };
    assert!(members.iter().all(|member| member.member().is_none()));
}

/// Trace: FR-321-AC-1, FR-115-AC-1
#[trace("FR-321-AC-1", "TC-915", "FR-115-AC-1")]
#[test]
fn resolved_topology_is_visible_and_unsealed_union_grants_nothing() {
    let env = env([shape()]);
    let (position, rect) = env
        .union_member_named(&key(1), "Rect", &common::bounds(), &common::storage())
        .unwrap()
        .unwrap();
    assert_eq!(position, 1);
    assert_eq!(rect.identifier(), "Rect");
    assert_eq!(rect.positions(), &[ValueType::Integer, ValueType::Integer]);
    assert!(rect.member().is_none());
    assert_eq!(env.union_key(key(1)), None);
    assert_eq!(runtime(&env, &ValueType::Composite(key(1))), None);
    assert!(env
        .union_member(&key(1), &variant(key(40), "Empty"), &common::bounds())
        .unwrap()
        .is_none());
    assert_eq!(
        equality_cause(
            &env,
            ValueType::Composite(key(1)),
            ValueType::Composite(key(1))
        ),
        Err(IllTypedCause::TypeMismatch)
    );
    assert!(environment::construct_union(&env, key(1), variant(key(40), "Empty"), vec![]).is_err());
    let supplied = environment::trusted_union(key(40), "Empty", &[], vec![]);
    assert!(!admits(&env, &ValueType::Composite(key(1)), &supplied));
    let calls = std::cell::Cell::new(0);
    assert!(env
        .evaluate_union(
            key(1),
            variant(key(40), "Rect"),
            vec![
                Box::new(|_| {
                    calls.set(calls.get() + 1);
                    Outcome::Completed(integer(2))
                }),
                Box::new(|_| {
                    calls.set(calls.get() + 1);
                    Outcome::Completed(integer(3))
                }),
            ],
            &environment::bounds(),
            &environment::storage()
        )
        .is_err());
    assert_eq!(calls.get(), 0);
}

/// A Record or Tuple carrier keyed with a sealed union's handle or final key
/// fails direct and Option-wrapped membership on either type key.
///
/// Trace: FR-115-AC-5
#[trace("TC-915", "FR-115-AC-5", "TC-929", "FR-132-AC-1")]
#[test]
fn sealed_union_final_key_never_admits_a_record_or_tuple_carrier() {
    let mut env = env([shape()]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    assert_eq!(check_type(&env, &ValueType::Composite(key(1))), Ok(()));
    assert_eq!(check_type(&env, &ValueType::Composite(key(40))), Ok(()));
    for declaration in [key(1), key(40)] {
        for with_slot in [false, true] {
            let carrier = || {
                environment::trusted_slots(
                    declaration.clone(),
                    if with_slot {
                        vec![FieldValue::Present(integer(1))]
                    } else {
                        vec![]
                    },
                )
            };
            for ty in [key(1), key(40)] {
                assert!(!admits(&env, &ValueType::Composite(ty.clone()), &carrier()));
                let wrapped = environment::option_of(
                    ValueType::Composite(declaration.clone()),
                    Some(carrier()),
                );
                assert!(!admits(
                    &env,
                    &common::option(ValueType::Composite(ty)),
                    &wrapped
                ));
            }
        }
    }
    assert!(!env
        .composite_conforms(&key(40), &key(40), &common::bounds(), &common::storage())
        .unwrap());
}

/// Trace: FR-321-AC-1, FR-115-AC-2
#[trace("FR-321-AC-1", "TC-915", "FR-115-AC-2")]
#[test]
fn sealed_union_carrier_is_admitted_by_handle_and_final_key() {
    let mut env = env([shape()]);
    let supplied = environment::trusted_union(key(40), "Empty", &[], vec![]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    assert_eq!(env.union_key(key(1)), Some(key(40)));
    assert_eq!(env.union_handle(key(40)), Some(key(1)));
    assert_eq!(
        env.composite(&key(40), &common::bounds(), &common::storage())
            .unwrap()
            .unwrap()
            .key(),
        key(1)
    );
    let (position, rect) = env
        .union_member(&key(40), &variant(key(40), "Rect"), &common::bounds())
        .unwrap()
        .unwrap();
    assert_eq!(position, 1);
    assert_eq!(rect.member().unwrap().declaration(), &key(40));
    assert_eq!(rect.member().unwrap().variant(), &variant(key(40), "Rect"));
    assert!(admits(&env, &ValueType::Composite(key(1)), &supplied));
    assert!(admits(&env, &ValueType::Composite(key(40)), &supplied));
    let value = union(
        &env,
        key(1),
        variant(key(40), "Rect"),
        vec![integer(2), integer(3)],
    );
    let Value::Union(value) = value else {
        panic!("sealed union carrier required");
    };
    assert_eq!(value.declaration(), &key(40));
    assert_eq!(value.payload().len(), 2);
    let wrong_handle_value = environment::trusted_union(key(1), "Empty", &[], vec![]);
    assert!(!admits(
        &env,
        &ValueType::Composite(key(1)),
        &wrong_handle_value
    ));
}

/// A two-position sealed member takes six events: union visit, descriptor
/// query, two child schedules and two payload visits. The last denied event
/// remains rooted at the second payload, with the caller's spent count intact.
/// Trace: FR-109-AC-1, FR-109-AC-4, FR-115-AC-2
#[trace("TC-908", "TC-915", "FR-109-AC-1", "FR-109-AC-4", "FR-115-AC-2")]
#[test]
fn sealed_union_payload_uses_one_rooted_supplied_budget() {
    let mut env = env([shape()]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    let value = environment::trusted_union(
        key(40),
        "Rect",
        &[ValueType::Integer, ValueType::Integer],
        vec![integer(2), integer(3)],
    );
    let expected = ValueType::Composite(key(1));
    let (bounds, storage) = (environment::bounds(), environment::storage());
    for ceiling in [0, 5, 6] {
        let mut arena = MembershipPathArena::new().unwrap();
        let at = MembershipLocus {
            path: arena.root(7),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(ceiling);
        let result = env.admit_supplied::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut arena,
            at,
            &mut budget,
            &bounds,
            &storage,
        );
        if ceiling == 6 {
            assert_eq!(result, Ok(()));
            assert_eq!(budget.spent(), 6);
        } else {
            let Err(SuppliedAdmissionError::Limit {
                ceiling: reported,
                spent,
                requested,
                event,
                locus,
            }) = result
            else {
                panic!("expected union event limit: {result:?}");
            };
            assert_eq!((reported, spent, requested), (ceiling, ceiling, 1));
            let resolved = arena.resolve(locus).unwrap();
            assert_eq!(resolved.argument(), 7);
            if ceiling == 0 {
                assert_eq!(
                    (event, resolved.part()),
                    (MembershipEvent::ValueVisit, MembershipPart::Value)
                );
            } else {
                assert_eq!(
                    (event, resolved.part()),
                    (MembershipEvent::ValueVisit, MembershipPart::Value)
                );
                assert_eq!(
                    resolved.steps_from_leaf().collect::<Vec<_>>(),
                    vec![PathStep::UnionPayload(1)]
                );
            }
        }
    }
}

/// Supplied admission under a storage bound stops with the kernel stop at a
/// locus of its own path, leaves nothing live, and admits at a large enough
/// bound. A tripped handle stops it as the cancellation cause.
/// Trace: FR-109-AC-5
#[trace("TC-908", "FR-109-AC-5")]
#[test]
fn supplied_admission_storage_and_cancellation_stops_keep_the_kernel_stop_and_locus() {
    let mut env = env([shape()]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    let value = || {
        environment::trusted_union(
            key(40),
            "Rect",
            &[ValueType::Integer, ValueType::Integer],
            vec![integer(2), integer(3)],
        )
    };
    let expected = ValueType::Composite(key(1));
    let bounds = environment::bounds();
    let mut admitted = None;
    for bytes in 0..65_536_u64 {
        let storage = StorageBudget::new(StorageClass::Workspace, bytes);
        let mut arena = MembershipPathArena::new().unwrap();
        let at = MembershipLocus {
            path: arena.root(7),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(10);
        let result = env.admit_supplied::<InvalidMembershipCause>(
            &expected,
            &value(),
            &mut arena,
            at,
            &mut budget,
            &bounds,
            &storage,
        );
        assert_eq!(
            storage.live(),
            arena.retained_bytes(),
            "only the arena's own lease stays live"
        );
        match result {
            Ok(()) => {
                assert_eq!(budget.spent(), 6);
                admitted = Some(bytes);
                drop(arena);
                assert_eq!(storage.live(), 0, "dropping the arena releases its lease");
                break;
            }
            Err(SuppliedAdmissionError::Stopped {
                stop: Stop::Physical(PhysicalStop::WorkspaceLimit { bound, .. }),
                locus,
            }) => {
                assert_eq!(bound, bytes);
                assert_eq!(arena.resolve(locus).unwrap().argument(), 7);
            }
            Err(other) => panic!("unexpected failure at {bytes} bytes: {other:?}"),
        }
        drop(arena);
        assert_eq!(storage.live(), 0, "dropping the arena releases its lease");
    }
    admitted.expect("a finite storage bound admits the value");

    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = Cancel::new();
        cancel.cancel(cause);
        let bounds = Bounds::new(environment::limits(), cancel);
        let storage = environment::storage();
        let mut arena = MembershipPathArena::new().unwrap();
        let at = MembershipLocus {
            path: arena.root(7),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(10);
        let result = env.admit_supplied::<InvalidMembershipCause>(
            &expected,
            &value(),
            &mut arena,
            at,
            &mut budget,
            &bounds,
            &storage,
        );
        let Err(SuppliedAdmissionError::Stopped { stop, .. }) = result else {
            panic!("a tripped handle must stop admission: {result:?}");
        };
        assert_eq!(stop, Stop::Cancelled { cause });
        assert_eq!(budget.spent(), 0);
    }
}

/// A supplied union's wrong member or arity fails at the descriptor query;
/// a wrong positional value fails at that payload's rooted occurrence.
/// Trace: FR-109-AC-4
#[trace("TC-908", "FR-109-AC-4")]
#[test]
fn invalid_union_member_and_payload_keep_distinct_rooted_causes() {
    let mut env = env([shape()]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    let int2 = || [ValueType::Integer, ValueType::Integer];
    let cases = [
        (
            environment::trusted_union(key(41), "Rect", &int2(), vec![integer(2), integer(3)]),
            InvalidMembershipCause::Member,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            environment::trusted_union(key(40), "Spoof", &int2(), vec![integer(2), integer(3)]),
            InvalidMembershipCause::Member,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            environment::trusted_union(key(40), "Rect", &[ValueType::Integer], vec![integer(2)]),
            InvalidMembershipCause::Payload,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            environment::trusted_union(
                key(40),
                "Rect",
                &[ValueType::Integer, ValueType::Boolean],
                vec![integer(2), Value::Boolean(true)],
            ),
            InvalidMembershipCause::Kind,
            MembershipPart::Value,
            Some(PathStep::UnionPayload(1)),
            6,
        ),
    ];
    let (bounds, storage) = (environment::bounds(), environment::storage());
    for (value, expected_cause, expected_part, expected_step, expected_spent) in cases {
        let mut arena = MembershipPathArena::new().unwrap();
        let at = MembershipLocus {
            path: arena.root(9),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(10);
        let result = env.admit_supplied::<InvalidMembershipCause>(
            &ValueType::Composite(key(1)),
            &value,
            &mut arena,
            at,
            &mut budget,
            &bounds,
            &storage,
        );
        let Err(SuppliedAdmissionError::Invalid { cause, locus }) = result else {
            panic!("expected typed union refusal: {result:?}");
        };
        assert_eq!(cause, expected_cause);
        assert_eq!(budget.spent(), expected_spent);
        let resolved = arena.resolve(locus).unwrap();
        assert_eq!(resolved.argument(), 9);
        assert_eq!(resolved.part(), expected_part);
        assert_eq!(resolved.steps_from_leaf().next(), expected_step);
        assert_eq!(
            resolved.steps_from_leaf().count(),
            usize::from(expected_step.is_some())
        );
    }
}

/// Trace: FR-321-AC-1, FR-115-AC-2
#[trace("FR-321-AC-1", "TC-915", "FR-115-AC-2")]
#[test]
fn invalid_seals_leave_every_descriptor_and_join_unchanged() {
    for (members, cause) in [
        (
            vec![binding(key(40), "Empty")],
            DeclarationCause::Type(IllTypedCause::TypeMismatch),
        ),
        (
            vec![binding(key(40), "Rect"), binding(key(40), "Empty")],
            DeclarationCause::Type(IllTypedCause::TypeMismatch),
        ),
        (
            vec![binding(key(40), "Empty"), binding(key(41), "Rect")],
            DeclarationCause::Type(IllTypedCause::TypeMismatch),
        ),
    ] {
        let mut env = env([shape()]);
        let actual = refused_seal(&mut env, key(1), key(40), members);
        assert_eq!(actual.declaration, "Shape");
        assert_eq!(actual.cause, cause);
        assert_unsealed(&env);
    }
    let mut env = env([shape()]);
    seal(&mut env, key(1), key(40), bindings(key(40))).unwrap();
    let actual = refused_seal(&mut env, key(1), key(41), bindings(key(41)));
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env.union_key(key(1)), Some(key(40)));
    assert_eq!(env.union_handle(key(41)), None);
    assert!(env
        .union_member(&key(41), &variant(key(41), "Rect"), &common::bounds())
        .unwrap()
        .is_none());
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn final_key_collisions_cannot_alias_records_or_another_union() {
    let mut env = env([
        shape(),
        CompositeDeclaration::new(
            key(2),
            "Other",
            CompositeShape::Union(vec![resolved("Empty", vec![])]),
        ),
        CompositeDeclaration::new(key(40), "Record", CompositeShape::Record(vec![])),
    ]);
    let actual = refused_seal(&mut env, key(1), key(40), bindings(key(40)));
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env.union_key(key(1)), None);
    seal(&mut env, key(1), key(41), bindings(key(41))).unwrap();
    let actual = refused_seal(&mut env, key(2), key(41), vec![binding(key(41), "Empty")]);
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env.union_key(key(1)), Some(key(41)));
    assert_eq!(env.union_key(key(2)), None);
    let record = environment::construct_record(&env, key(40), vec![]).unwrap();
    assert!(admits(&env, &ValueType::Composite(key(40)), &record));
    assert_eq!(
        runtime(&env, &ValueType::Composite(key(40))),
        Some(ValueType::Composite(key(40)))
    );
}

/// Trace: FR-323-AC-3, FR-321-AC-4
#[trace("FR-323-AC-3", "FR-321-AC-4")]
#[test]
fn ieee_and_named_escape_checks_run_before_any_binding_exists() {
    let env = env([CompositeDeclaration::new(
        key(1),
        "Tree",
        CompositeShape::Union(vec![
            resolved(
                "Leaf",
                vec![ValueType::Float(FloatType::exact(IeeeWidth::Binary64))],
            ),
            resolved("Node", vec![common::option(ValueType::Composite(key(1)))]),
        ]),
    )]);
    assert_eq!(env.union_key(key(1)), None);
    assert!(env.contains_ieee(&ValueType::Composite(key(1))));
    let set = common::collection(CollectionType::new(
        CollectionKind::Set,
        ValueType::Composite(key(1)),
        None,
    ));
    // FR-149: a keyed collection of a float-bearing element is admitted; only a
    // map-bearing float element is ineligible.
    assert_eq!(check_type(&env, &set), Ok(()));
    let sequence = common::collection(CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Composite(key(1)),
        None,
    ));
    assert_eq!(check_type(&env, &sequence), Ok(()));
    let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(actual))) =
        environment::try_environment(
            [CompositeDeclaration::new(
                key(1),
                "Loop",
                CompositeShape::Union(vec![resolved("Next", vec![ValueType::Composite(key(1))])]),
            )],
            [],
        )
    else {
        panic!("non-escaping resolved topology must refuse");
    };
    assert_eq!(actual.declaration, "Loop");
    assert_eq!(
        actual.cause,
        DeclarationCause::Recursion {
            edges: RecursionEdges::NonEscaping,
            cycle: vec!["Loop".into(), "Loop".into()],
        }
    );
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn recursive_handle_final_key_joins_admit_payloads_and_checked_equality() {
    let declaration = |handle, name, other| {
        CompositeDeclaration::new(
            key(handle),
            name,
            CompositeShape::Union(vec![
                resolved("End", vec![]),
                resolved(
                    "Next",
                    vec![common::option(ValueType::Composite(key(other)))],
                ),
            ]),
        )
    };
    let mut env = env([declaration(1, "A", 2), declaration(2, "B", 1)]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    seal(
        &mut env,
        key(1),
        key(40),
        vec![binding(key(40), "End"), binding(key(40), "Next")],
    )
    .unwrap();
    assert_eq!(
        runtime(&env, &common::option(ValueType::Composite(key(2)))),
        None
    );
    seal(
        &mut env,
        key(2),
        key(41),
        vec![binding(key(41), "End"), binding(key(41), "Next")],
    )
    .unwrap();
    let end = union(&env, key(2), variant(key(41), "End"), vec![]);
    let child = environment::option_of(ValueType::Composite(key(41)), Some(end));
    let value = union(&env, key(1), variant(key(40), "Next"), vec![child]);
    assert!(admits(&env, &ValueType::Composite(key(1)), &value));
    assert!(admits(&env, &ValueType::Composite(key(40)), &value));
    assert_eq!(
        runtime(&env, &common::option(ValueType::Composite(key(2)))),
        Some(common::option(ValueType::Composite(key(41))))
    );
    let equality = env
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(40))),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .unwrap();
    let independent_end = union(&env, key(41), variant(key(41), "End"), vec![]);
    let independent = union(
        &env,
        key(40),
        variant(key(40), "Next"),
        vec![environment::option_of(
            ValueType::Composite(key(41)),
            Some(independent_end),
        )],
    );
    assert_eq!(
        equality.evaluate(&env, &value, &independent, &bounds, &storage),
        Outcome::Completed(true)
    );
    let expected_collection = common::collection(CollectionType::new(
        CollectionKind::Sequence,
        common::option(ValueType::Composite(key(1))),
        None,
    ));
    let actual_element = || common::option(ValueType::Composite(key(40)));
    assert_eq!(
        runtime(&env, &expected_collection),
        Some(common::collection(CollectionType::new(
            CollectionKind::Sequence,
            actual_element(),
            None,
        )))
    );
    let contained = environment::option_of(ValueType::Composite(key(40)), Some(value));
    let collection =
        environment::collection_of(CollectionKind::Sequence, actual_element(), vec![contained]);
    assert!(admits(&env, &expected_collection, &collection));
    let wrong = environment::trusted_union(
        key(1),
        "Next",
        &[common::option(ValueType::Composite(key(2)))],
        vec![environment::option_of(ValueType::Composite(key(2)), None)],
    );
    assert!(!admits(&env, &ValueType::Composite(key(1)), &wrong));
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn thousand_supplied_links_follow_sealed_keys_with_internal_position_types() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let (env, handle_type, supplied) = sealed_tree_1k_supplied_fixture();
            let final_type = ValueType::Composite(key(40));
            let left = supplied();
            let right = supplied();
            let (bounds, storage) = (environment::bounds(), environment::storage());
            assert_eq!(environment::occurrences(&left), Integer::from(2_001_u64));
            assert!(admits(&env, &handle_type, &left));
            assert!(admits(&env, &final_type, &left));
            let equality = env
                .check_equality(
                    EqualityOperator::Equal,
                    EqualityOperand::typed(handle_type),
                    EqualityOperand::typed(final_type),
                    &EnumMemberIndex::default(),
                    &bounds,
                    &storage,
                )
                .unwrap();
            assert_eq!(
                equality.evaluate(&env, &left, &right, &bounds, &storage),
                Outcome::Completed(true)
            );
            assert_eq!(
                compare_keys_bounded(&left, &right, &bounds),
                Ok(Some(std::cmp::Ordering::Equal))
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

const TREE_LINK_COUNT: usize = 1_000;
const TREE_EVENTS_PER_LINK: u64 = 6;
const TREE_END_EVENTS: u64 = 2;
const TREE_STEPS_PER_LINK: usize = 2;
const TREE_EVENT_COUNT: u64 = TREE_LINK_COUNT as u64 * TREE_EVENTS_PER_LINK + TREE_END_EVENTS;
const TREE_STEP_COUNT: usize = TREE_LINK_COUNT * TREE_STEPS_PER_LINK;

/// The sealed Tree has 10,000 Next unions and one End union. Each Next costs
/// six events: union visit and descriptor query, option child schedule and
/// visit, one retained composite type comparison, and nested union schedule.
/// End costs a visit and descriptor query, so N = 10,000 * 6 + 2 = 60,002.
/// Each link adds an Option and union path step: 10,000 * 2 = 20,000 steps.
fn sealed_tree_1k_supplied_fixture() -> (TypeEnvironment, ValueType, impl Fn() -> Value) {
    let handle_type = || ValueType::Composite(key(1));
    let final_type = || ValueType::Composite(key(40));
    let mut env = env([CompositeDeclaration::new(
        key(1),
        "Tree",
        CompositeShape::Union(vec![
            resolved("End", vec![]),
            resolved("Next", vec![common::option(handle_type())]),
        ]),
    )]);
    seal(
        &mut env,
        key(1),
        key(40),
        vec![binding(key(40), "End"), binding(key(40), "Next")],
    )
    .unwrap();
    let next_shape = [common::option(final_type())];
    let supplied = move || {
        let mut value = environment::trusted_union(key(40), "End", &[], vec![]);
        for _ in 0..TREE_LINK_COUNT {
            value = environment::trusted_union(
                key(40),
                "Next",
                &next_shape,
                vec![environment::option_of(final_type(), Some(value))],
            );
        }
        assert_eq!(
            environment::occurrences(&value),
            Integer::from(u64::try_from(TREE_STEP_COUNT + 1).unwrap()),
            "Tree fixture must have exactly {TREE_LINK_COUNT} links"
        );
        value
    };
    (env, handle_type(), supplied)
}

/// Trace: FR-109-AC-1, FR-321-AC-4
#[trace("TC-908", "FR-109-AC-1", "FR-321-AC-4")]
#[test]
fn sealed_tree_1k_budgeted_admission_spends_exact_n_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let (env, expected, supplied) = sealed_tree_1k_supplied_fixture();
            let value = supplied();
            let mut arena = MembershipPathArena::new().unwrap();
            let at = MembershipLocus {
                path: arena.root(7),
                part: MembershipPart::Value,
            };
            let mut budget = SuppliedMembershipBudget::new(TREE_EVENT_COUNT);
            let result = env.admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &environment::bounds(),
                &environment::storage(),
            );
            assert_eq!(result, Ok(()));
            assert_eq!(budget.spent(), TREE_EVENT_COUNT);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trace: FR-109-AC-1
#[trace("TC-908", "FR-109-AC-1")]
#[test]
fn sealed_tree_1k_budgeted_admission_denies_last_event_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let (env, expected, supplied) = sealed_tree_1k_supplied_fixture();
            let value = supplied();
            let mut arena = MembershipPathArena::new().unwrap();
            let at = MembershipLocus {
                path: arena.root(7),
                part: MembershipPart::Value,
            };
            let mut budget = SuppliedMembershipBudget::new(TREE_EVENT_COUNT - 1);
            let result = env.admit_supplied::<InvalidMembershipCause>(
                &expected,
                &value,
                &mut arena,
                at,
                &mut budget,
                &environment::bounds(),
                &environment::storage(),
            );
            let Err(SuppliedAdmissionError::Limit {
                ceiling,
                spent,
                requested,
                event,
                locus,
            }) = result
            else {
                panic!("expected final descriptor query denial: {result:?}");
            };
            assert_eq!(
                (ceiling, spent, requested),
                (TREE_EVENT_COUNT - 1, TREE_EVENT_COUNT - 1, 1)
            );
            assert_eq!(budget.spent(), TREE_EVENT_COUNT - 1);
            assert_eq!(event, MembershipEvent::DescriptorQuery);
            let resolved = arena.resolve(locus).unwrap();
            assert_eq!(resolved.argument(), 7);
            assert_eq!(resolved.part(), MembershipPart::Descriptor(0));
            assert_eq!(resolved.steps_from_leaf().count(), TREE_STEP_COUNT);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trace: FR-321-AC-2
#[trace("FR-321-AC-2")]
#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies object identity; production mints none"
)]
#[test]
fn sealed_reference_positions_validate_conformance_and_closure() {
    let object_type = common::effective(1);
    let mut env = environment::environment(
        [CompositeDeclaration::new(
            key(1),
            "Holder",
            CompositeShape::Union(vec![resolved(
                "Some",
                vec![ValueType::Reference(object_type.clone())],
            )]),
        )],
        [ObjectTypeDeclaration::new(
            object_type.clone(),
            "Object",
            vec![FieldDeclaration::new(
                "holder",
                ValueType::Composite(key(1)),
                Presence::Required,
            )],
        )],
    );
    seal(&mut env, key(1), key(40), vec![binding(key(40), "Some")]).unwrap();
    let reference = |name| {
        common::object_reference(
            common::universe(9),
            object_type.clone(),
            common::object_id(name),
        )
    };
    let owner = reference("owner");
    let target = reference("target");
    let owner_value = || {
        union(
            &env,
            key(1),
            variant(key(40), "Some"),
            vec![Value::Reference(target.clone())],
        )
    };
    let target_value = union(
        &env,
        key(40),
        variant(key(40), "Some"),
        vec![Value::Reference(owner.clone())],
    );
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let closure = ObjectClosure::new(
        &env,
        [
            (
                owner.clone(),
                vec![("holder", FieldValue::Present(owner_value()))],
            ),
            (
                target.clone(),
                vec![("holder", FieldValue::Present(target_value))],
            ),
        ],
        &[],
        &bounds,
        &storage,
    )
    .unwrap();
    assert!(closure.contains(&owner));
    assert!(closure.contains(&target));
    let Err(ObjectClosureError::Invalid(bad)) = ObjectClosure::new(
        &env,
        [(
            owner.clone(),
            vec![("holder", FieldValue::Present(owner_value()))],
        )],
        &[],
        &bounds,
        &storage,
    ) else {
        panic!("the dangling payload must refuse");
    };
    assert_eq!(bad.object, owner);
    assert_eq!(bad.cause, ObjectClosureCause::DanglingReference(target));
    assert!(environment::construct_union(
        &env,
        key(1),
        variant(key(40), "Some"),
        vec![Value::Boolean(true)]
    )
    .is_err());
}

/// Trace: FR-321-AC-4, FR-115-AC-4
#[trace("FR-321-AC-4", "TC-915", "FR-115-AC-4")]
#[test]
fn full_size_resolved_registry_can_be_sealed_without_replacing_topology() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let deep = || {
                let mut deep = ValueType::Composite(key(1));
                for _ in 0..1_000 {
                    deep = common::option(deep);
                }
                deep
            };
            let mut members: Vec<_> = (0..4_999)
                .map(|i| resolved(&format!("M{i}"), vec![]))
                .collect();
            members.push(resolved("Deep", vec![deep()]));
            let mut env = env([CompositeDeclaration::new(
                key(1),
                "Wide",
                CompositeShape::Union(members),
            )]);
            let CompositeShape::Union(members) = env
                .composite(&key(1), &common::bounds(), &common::storage())
                .unwrap()
                .unwrap()
                .shape()
            else {
                panic!("resolved union required");
            };
            assert_eq!(members.len(), 5_000);
            assert!(members.iter().all(|member| member.member().is_none()));
            assert_eq!(
                env.union_member_named(&key(1), "Deep", &common::bounds(), &common::storage())
                    .unwrap()
                    .unwrap()
                    .1
                    .positions(),
                &[deep()]
            );
            let bindings = || {
                (0..5_000)
                    .map(|i| {
                        binding(
                            key(40),
                            if i == 4_999 {
                                "Deep".to_owned()
                            } else {
                                format!("M{i}")
                            }
                            .as_str(),
                        )
                    })
                    .collect()
            };
            seal(&mut env, key(1), key(40), bindings()).unwrap();
            assert_eq!(
                env.union_member(&key(40), &variant(key(40), "Deep"), &common::bounds())
                    .unwrap()
                    .unwrap()
                    .0,
                4_999
            );
            assert_eq!(
                env.union_member_named(&key(1), "Deep", &common::bounds(), &common::storage())
                    .unwrap()
                    .unwrap()
                    .1
                    .positions(),
                &[deep()]
            );
            let mut expected = ValueType::Composite(key(40));
            for _ in 0..1_000 {
                expected = common::option(expected);
            }
            assert_eq!(runtime(&env, &deep()), Some(expected));
            assert_eq!(
                env.composite(&key(40), &common::bounds(), &common::storage())
                    .unwrap()
                    .unwrap()
                    .key(),
                key(1)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

fn seal_under(env: &mut TypeEnvironment, bound: u64) -> Result<(), EnvironmentError> {
    env.seal_union_verified(
        key(1),
        key(40),
        bindings(key(40)),
        &common::bounds(),
        &StorageBudget::new(StorageClass::Workspace, bound),
    )
}

/// Under every storage bound below the exact fit, sealing is denied with the
/// byte request of the reservation that failed and exposes no partial binding
/// or join; the identical input then seals under the fit and under generous
/// bounds.
/// Trace: FR-115-AC-3
#[trace("TC-915", "FR-115-AC-3")]
#[test]
fn a_denied_seal_reservation_exposes_nothing_and_retries_identically() {
    let fits = |bound: u64| seal_under(&mut env([shape()]), bound).is_ok();
    assert!(fits(1 << 20));
    let fit = (0..1 << 20)
        .find(|bound| fits(*bound))
        .expect("a seal fits");
    assert!(fit > 0, "sealing reserves storage");
    for bound in 0..fit {
        let mut env = env([shape()]);
        let denied = seal_under(&mut env, bound).expect_err("a bound below the fit denies");
        let EnvironmentError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
            bound: reported,
            requested,
            ..
        })) = denied
        else {
            panic!("a workspace denial at bound {bound}: {denied:?}");
        };
        assert_eq!(reported, bound);
        assert!(matches!(
            requested,
            filament_exact::Needed::Exact(bytes) | filament_exact::Needed::AtLeast(bytes)
                if bytes > bound
        ));
        assert_unsealed(&env);
        seal(&mut env, key(1), key(40), bindings(key(40)))
            .expect("the identical input seals once the denial is removed");
        assert_eq!(env.union_key(key(1)), Some(key(40)));
    }
}
