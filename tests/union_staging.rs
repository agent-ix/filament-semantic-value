// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resolved topology and verified sealing through the real shared registry.
//! Fixture keys are producer-supplied identities, not a digest-minting oracle.

mod common;

use filament_exact::{
    CollectionKind, CollectionType, FieldValue, FloatType, Identifier, IeeeWidth, IllTypedCause,
    Integer, Meter, NodeKey, ObjectId, ObjectReference, OptionValue, Outcome, Presence,
    ScalarLimits, UnionMember, UnionValue, Value, ValueType, VariantId,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, DeclarationCause, EnvironmentFailure, EqualityOperand,
    EqualityOperator, FieldDeclaration, ObjectTypeDeclaration, RecursionEdges, StorageRequest,
    StorageUnit, TypeEnvironment, UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::object_closure::{ObjectClosure, ObjectClosureCause};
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
    VariantId::new(owner, name).expect("fixture variant")
}

fn resolved(name: &str, positions: Vec<ValueType>) -> UnionMemberDeclaration {
    UnionMemberDeclaration::resolved(Identifier::new(name).unwrap(), positions)
}

fn binding(final_key: NodeKey, name: &str) -> UnionMember {
    UnionMember::from_admitted(final_key, name).expect("fixture union member")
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

fn meter() -> Meter {
    Meter::new(ScalarLimits {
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
    })
}

/// Trace: FR-321-AC-1, FR-115-AC-1
#[trace("FR-321-AC-1", "TC-915", "FR-115-AC-1")]
#[test]
fn resolved_topology_is_visible_and_unsealed_union_grants_nothing() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let (position, rect) = env.union_member_named(key(1), "Rect").unwrap();
    assert_eq!(position, 1);
    assert_eq!(rect.identifier(), "Rect");
    assert_eq!(rect.positions(), &[ValueType::Integer, ValueType::Integer]);
    assert!(rect.member().is_none());
    assert_eq!(env.union_key(key(1)), None);
    assert_eq!(env.runtime_type(&ValueType::Composite(key(1))), None);
    assert!(env
        .union_member(key(1), variant(key(40), "Empty"))
        .is_none());
    assert_eq!(
        env.check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(1))),
            &EnumMemberIndex::default()
        )
        .unwrap_err()
        .cause,
        IllTypedCause::TypeMismatch
    );
    assert!(env
        .union(key(1), variant(key(40), "Empty"), vec![])
        .is_err());
    let supplied = UnionValue::from_admitted(binding(key(40), "Empty"), vec![]);
    assert!(!env
        .admits(&ValueType::Composite(key(1)), &supplied)
        .unwrap());
    let calls = std::cell::Cell::new(0);
    assert!(env
        .evaluate_union(
            key(1),
            variant(key(40), "Rect"),
            vec![
                Box::new(|_| {
                    calls.set(calls.get() + 1);
                    Ok(Outcome::Completed(integer(2)))
                }),
                Box::new(|_| {
                    calls.set(calls.get() + 1);
                    Ok(Outcome::Completed(integer(3)))
                }),
            ],
            &mut common::construction_account(u64::MAX, u64::MAX).cursor(),
            &|_, ordinal| common::construction_event(ordinal),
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
    let mut env = TypeEnvironment::new([shape()], []).unwrap();
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    assert_eq!(env.try_check_type(&ValueType::Composite(key(1))), Ok(()));
    assert_eq!(env.try_check_type(&ValueType::Composite(key(40))), Ok(()));
    for declaration in [key(1), key(40)] {
        for slots in [vec![], vec![FieldValue::Present(integer(1))]] {
            let carrier =
                filament_exact::from_admitted_slots(declaration.clone(), slots.into_boxed_slice());
            for ty in [key(1), key(40)] {
                assert!(!env
                    .admits(&ValueType::Composite(ty.clone()), &carrier)
                    .unwrap());
                let wrapped = OptionValue::present(
                    ValueType::Composite(declaration.clone()),
                    carrier.clone(),
                )
                .unwrap();
                assert!(!env
                    .admits(&ValueType::option(ValueType::Composite(ty)), &wrapped)
                    .unwrap());
            }
        }
    }
    assert!(!env.composite_conforms(key(40), key(40)));
}

/// Trace: FR-321-AC-1, FR-115-AC-2
#[trace("FR-321-AC-1", "TC-915", "FR-115-AC-2")]
#[test]
fn sealed_union_carrier_is_admitted_by_handle_and_final_key() {
    let mut env = TypeEnvironment::new([shape()], []).unwrap();
    let supplied = UnionValue::from_admitted(binding(key(40), "Empty"), vec![]);
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    assert_eq!(env.union_key(key(1)), Some(key(40)));
    assert_eq!(env.union_handle(key(40)), Some(key(1)));
    assert_eq!(env.composite(key(40)).unwrap().key(), key(1));
    let (position, rect) = env.union_member(key(40), variant(key(40), "Rect")).unwrap();
    assert_eq!(position, 1);
    assert_eq!(rect.member().unwrap().declaration(), &key(40));
    assert_eq!(rect.member().unwrap().variant(), &variant(key(40), "Rect"));
    assert!(env
        .admits(&ValueType::Composite(key(1)), &supplied)
        .unwrap());
    assert!(env
        .admits(&ValueType::Composite(key(40)), &supplied)
        .unwrap());
    let value = env
        .union(
            key(1),
            variant(key(40), "Rect"),
            vec![integer(2), integer(3)],
        )
        .unwrap();
    let Value::Union(value) = value else {
        panic!("sealed union carrier required");
    };
    assert_eq!(value.declaration(), &key(40));
    assert_eq!(value.payload().len(), 2);
    let wrong_handle_value = UnionValue::from_admitted(binding(key(1), "Empty"), vec![]);
    assert!(!env
        .admits(&ValueType::Composite(key(1)), &wrong_handle_value)
        .unwrap());
}

/// A two-position sealed member takes six events: union visit, descriptor
/// query, two child schedules and two payload visits. The last denied event
/// remains rooted at the second payload, with the caller's spent work intact.
/// Trace: FR-109-AC-1, FR-109-AC-4, FR-115-AC-2
#[trace("TC-908", "TC-915", "FR-109-AC-1", "FR-109-AC-4", "FR-115-AC-2")]
#[test]
fn sealed_union_payload_uses_one_rooted_supplied_budget() {
    let mut env = TypeEnvironment::new([shape()], []).unwrap();
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    let value = UnionValue::from_admitted(binding(key(40), "Rect"), vec![integer(2), integer(3)]);
    let expected = ValueType::Composite(key(1));
    let cancel = filament_exact::Cancel::new();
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
            &cancel,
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

/// Trace: FR-109-AC-5
#[trace("TC-908", "FR-109-AC-5")]
#[test]
fn public_supplied_reservation_denial_retains_request_and_locus() {
    let mut env = TypeEnvironment::new([shape()], []).unwrap();
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    let value = UnionValue::from_admitted(binding(key(40), "Rect"), vec![integer(2), integer(3)]);
    let expected = ValueType::Composite(key(1));
    let cancel = filament_exact::Cancel::new();
    let mut arena = MembershipPathArena::new().unwrap();
    let at = MembershipLocus {
        path: arena.root(7),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(10);
    let observed = std::cell::Cell::new(None);
    let denied = env.admit_supplied_with_reservation::<InvalidMembershipCause>(
        &expected,
        &value,
        &mut arena,
        at,
        &mut budget,
        &cancel,
        &|request| {
            observed.set(Some(request));
            false
        },
    );
    let Err(SuppliedAdmissionError::Allocation { request, locus }) = denied else {
        panic!("expected measured supplied allocation denial: {denied:?}");
    };
    assert_eq!(observed.get(), Some(request));
    assert_eq!(
        request,
        StorageRequest::new(2, StorageUnit::AdditionalElements)
    );
    let resolved = arena.resolve(locus).unwrap();
    assert_eq!(resolved.argument(), 7);
    assert_eq!(
        resolved.part(),
        MembershipPart::Child(PathStep::UnionPayload(1))
    );
    assert_eq!(resolved.steps_from_leaf().count(), 0);
    assert_eq!(budget.spent(), 2);

    let mut retry_arena = MembershipPathArena::new().unwrap();
    let mut retry_budget = SuppliedMembershipBudget::new(10);
    let retry_at = MembershipLocus {
        path: retry_arena.root(7),
        part: MembershipPart::Value,
    };
    assert_eq!(
        env.admit_supplied::<InvalidMembershipCause>(
            &expected,
            &value,
            &mut retry_arena,
            retry_at,
            &mut retry_budget,
            &cancel,
        ),
        Ok(())
    );
    assert_eq!(retry_budget.spent(), 6);
}

/// A supplied union's wrong member or arity fails at the descriptor query;
/// a wrong positional value fails at that payload's rooted occurrence.
/// Trace: FR-109-AC-4
#[trace("TC-908", "FR-109-AC-4")]
#[test]
fn invalid_union_member_and_payload_keep_distinct_rooted_causes() {
    let mut env = TypeEnvironment::new([shape()], []).unwrap();
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    let cases = [
        (
            UnionValue::from_admitted(binding(key(41), "Rect"), vec![integer(2), integer(3)]),
            InvalidMembershipCause::Member,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            UnionValue::from_admitted(binding(key(40), "Spoof"), vec![integer(2), integer(3)]),
            InvalidMembershipCause::Member,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            UnionValue::from_admitted(binding(key(40), "Rect"), vec![integer(2)]),
            InvalidMembershipCause::Payload,
            MembershipPart::Descriptor(0),
            None,
            2,
        ),
        (
            UnionValue::from_admitted(
                binding(key(40), "Rect"),
                vec![integer(2), Value::Boolean(true)],
            ),
            InvalidMembershipCause::Kind,
            MembershipPart::Value,
            Some(PathStep::UnionPayload(1)),
            6,
        ),
    ];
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
            &filament_exact::Cancel::new(),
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
    let original = TypeEnvironment::new([shape()], []).unwrap();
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
        let mut env = original.clone();
        let Err(EnvironmentFailure::Refused(actual)) =
            env.seal_union_verified(key(1), key(40), members)
        else {
            panic!("invalid seal must refuse");
        };
        assert_eq!(actual.declaration, "Shape");
        assert_eq!(actual.cause, cause);
        assert_eq!(env, original);
    }
    let mut env = original;
    env.seal_union_verified(key(1), key(40), bindings(key(40)))
        .unwrap();
    let sealed = env.clone();
    let Err(EnvironmentFailure::Refused(actual)) =
        env.seal_union_verified(key(1), key(41), bindings(key(41)))
    else {
        panic!("resealing must refuse");
    };
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env, sealed);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn final_key_collisions_cannot_alias_records_or_another_union() {
    let mut env = TypeEnvironment::new(
        [
            shape(),
            CompositeDeclaration::new(
                key(2),
                "Other",
                CompositeShape::Union(vec![resolved("Empty", vec![])]),
            ),
            CompositeDeclaration::new(key(40), "Record", CompositeShape::Record(vec![])),
        ],
        [],
    )
    .unwrap();
    let original = env.clone();
    let Err(EnvironmentFailure::Refused(actual)) =
        env.seal_union_verified(key(1), key(40), bindings(key(40)))
    else {
        panic!("record key collision must refuse");
    };
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env, original);
    env.seal_union_verified(key(1), key(41), bindings(key(41)))
        .unwrap();
    let sealed = env.clone();
    let Err(EnvironmentFailure::Refused(actual)) =
        env.seal_union_verified(key(2), key(41), vec![binding(key(41), "Empty")])
    else {
        panic!("another union cannot acquire the same final key");
    };
    assert_eq!(actual.cause, DeclarationCause::DuplicateKey);
    assert_eq!(env, sealed);
    let record = env.record(key(40), vec![]).unwrap();
    assert!(env.admits(&ValueType::Composite(key(40)), &record).unwrap());
    assert_eq!(
        env.runtime_type(&ValueType::Composite(key(40))),
        Some(ValueType::Composite(key(40)))
    );
}

/// Trace: FR-323-AC-3, FR-321-AC-4
#[trace("FR-323-AC-3", "FR-321-AC-4")]
#[test]
fn ieee_and_named_escape_checks_run_before_any_binding_exists() {
    let env = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key(1),
            "Tree",
            CompositeShape::Union(vec![
                resolved(
                    "Leaf",
                    vec![ValueType::Float(FloatType::exact(IeeeWidth::Binary64))],
                ),
                resolved(
                    "Node",
                    vec![ValueType::option(ValueType::Composite(key(1)))],
                ),
            ]),
        )],
        [],
    )
    .unwrap();
    assert_eq!(env.union_key(key(1)), None);
    assert!(env.contains_ieee(&ValueType::Composite(key(1))));
    let set = ValueType::collection(CollectionType::new(
        CollectionKind::Set,
        ValueType::Composite(key(1)),
        None,
    ));
    assert_eq!(
        env.try_check_type(&set).unwrap_err(),
        filament_semantic_value::declaration::TypeCheckError::Refused(filament_exact::IllTyped {
            cause: IllTypedCause::OperatorIneligible
        })
    );
    let sequence = ValueType::collection(CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Composite(key(1)),
        None,
    ));
    assert_eq!(env.try_check_type(&sequence), Ok(()));
    let Err(EnvironmentFailure::Refused(actual)) = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key(1),
            "Loop",
            CompositeShape::Union(vec![resolved("Next", vec![ValueType::Composite(key(1))])]),
        )],
        [],
    ) else {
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
                    vec![ValueType::option(ValueType::Composite(key(other)))],
                ),
            ]),
        )
    };
    let mut env =
        TypeEnvironment::new([declaration(1, "A", 2), declaration(2, "B", 1)], []).unwrap();
    env.seal_union_verified(
        key(1),
        key(40),
        vec![binding(key(40), "End"), binding(key(40), "Next")],
    )
    .unwrap();
    assert_eq!(
        env.runtime_type(&ValueType::option(ValueType::Composite(key(2)))),
        None
    );
    env.seal_union_verified(
        key(2),
        key(41),
        vec![binding(key(41), "End"), binding(key(41), "Next")],
    )
    .unwrap();
    let end = env.union(key(2), variant(key(41), "End"), vec![]).unwrap();
    let child = OptionValue::present(ValueType::Composite(key(41)), end).unwrap();
    let value = env
        .union(key(1), variant(key(40), "Next"), vec![child])
        .unwrap();
    assert!(env.admits(&ValueType::Composite(key(1)), &value).unwrap());
    assert!(env.admits(&ValueType::Composite(key(40)), &value).unwrap());
    assert_eq!(
        env.runtime_type(&ValueType::option(ValueType::Composite(key(2)))),
        Some(ValueType::option(ValueType::Composite(key(41))))
    );
    let equality = env
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(40))),
            &EnumMemberIndex::default(),
        )
        .unwrap();
    let independent_end = env.union(key(41), variant(key(41), "End"), vec![]).unwrap();
    let independent = env
        .union(
            key(40),
            variant(key(40), "Next"),
            vec![OptionValue::present(ValueType::Composite(key(41)), independent_end).unwrap()],
        )
        .unwrap();
    assert!(matches!(
        equality.evaluate(&env, &value, &independent, &mut meter()),
        Outcome::Completed(true)
    ));
    let expected_collection = ValueType::collection(CollectionType::new(
        CollectionKind::Sequence,
        ValueType::option(ValueType::Composite(key(1))),
        None,
    ));
    let actual_collection = CollectionType::new(
        CollectionKind::Sequence,
        ValueType::option(ValueType::Composite(key(40))),
        None,
    );
    assert_eq!(
        env.runtime_type(&expected_collection),
        Some(ValueType::collection(actual_collection.clone()))
    );
    let contained = OptionValue::present(ValueType::Composite(key(40)), value.clone()).unwrap();
    let collection = filament_exact::from_admitted(actual_collection, vec![contained]);
    assert!(env.admits(&expected_collection, &collection).unwrap());
    let wrong = UnionValue::from_admitted(
        binding(key(1), "Next"),
        vec![OptionValue::none(ValueType::Composite(key(2)))],
    );
    assert!(!env.admits(&ValueType::Composite(key(1)), &wrong).unwrap());
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn ten_thousand_supplied_links_follow_sealed_keys_with_internal_position_types() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let (env, handle_type, supplied) = sealed_tree_10k_supplied_fixture();
            let final_type = ValueType::Composite(key(40));
            let left = supplied();
            let right = supplied();
            assert_eq!(left.occ(), Integer::from(20_001_u64));
            // Work includes type validation, payload scheduling and option
            // type comparison, not just kernel occurrence count.
            assert_eq!(env.admits(&handle_type, &left), Ok(true));
            assert_eq!(env.admits(&final_type, &left), Ok(true));
            let equality = env
                .check_equality(
                    EqualityOperator::Equal,
                    EqualityOperand::typed(handle_type),
                    EqualityOperand::typed(final_type),
                    &EnumMemberIndex::default(),
                )
                .unwrap();
            assert!(matches!(
                equality.evaluate(&env, &left, &right, &mut meter()),
                Outcome::Completed(true)
            ));
            assert_eq!(
                filament_exact::compare_keys(&left, &right),
                Some(std::cmp::Ordering::Equal)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

const TREE_LINK_COUNT: usize = 10_000;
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
fn sealed_tree_10k_supplied_fixture() -> (TypeEnvironment, ValueType, impl Fn() -> Value) {
    let handle_type = ValueType::Composite(key(1));
    let final_type = ValueType::Composite(key(40));
    let mut env = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key(1),
            "Tree",
            CompositeShape::Union(vec![
                resolved("End", vec![]),
                resolved("Next", vec![ValueType::option(handle_type.clone())]),
            ]),
        )],
        [],
    )
    .unwrap();
    env.seal_union_verified(
        key(1),
        key(40),
        vec![binding(key(40), "End"), binding(key(40), "Next")],
    )
    .unwrap();
    let end = env
        .union_member(key(1), variant(key(40), "End"))
        .unwrap()
        .1
        .member()
        .unwrap()
        .clone();
    let next = env
        .union_member(key(40), variant(key(40), "Next"))
        .unwrap()
        .1
        .member()
        .unwrap()
        .clone();
    let supplied = move || {
        let mut value = UnionValue::from_admitted(end.clone(), vec![]);
        for _ in 0..TREE_LINK_COUNT {
            value = UnionValue::from_admitted(
                next.clone(),
                vec![OptionValue::from_admitted(final_type.clone(), Some(value))],
            );
        }
        assert_eq!(
            value.occ(),
            Integer::from(u64::try_from(TREE_STEP_COUNT + 1).unwrap()),
            "Tree fixture must have exactly {TREE_LINK_COUNT} links"
        );
        value
    };
    (env, handle_type, supplied)
}

/// Trace: FR-109-AC-1, FR-321-AC-4
#[trace("TC-908", "FR-109-AC-1", "FR-321-AC-4")]
#[test]
fn sealed_tree_10k_budgeted_admission_spends_exact_n_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let (env, expected, supplied) = sealed_tree_10k_supplied_fixture();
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
                &filament_exact::Cancel::new(),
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
fn sealed_tree_10k_budgeted_admission_denies_last_event_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let (env, expected, supplied) = sealed_tree_10k_supplied_fixture();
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
                &filament_exact::Cancel::new(),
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
    let mut env = TypeEnvironment::new(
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
    )
    .unwrap();
    env.seal_union_verified(key(1), key(40), vec![binding(key(40), "Some")])
        .unwrap();
    let reference = |name| {
        ObjectReference::new(
            common::universe(9),
            object_type.clone(),
            ObjectId::new(name).unwrap(),
        )
    };
    let owner = reference("owner");
    let target = reference("target");
    let owner_value = env
        .union(
            key(1),
            variant(key(40), "Some"),
            vec![Value::Reference(target.clone())],
        )
        .unwrap();
    let target_value = env
        .union(
            key(40),
            variant(key(40), "Some"),
            vec![Value::Reference(owner.clone())],
        )
        .unwrap();
    let closure = ObjectClosure::new(
        &env,
        [
            (
                owner.clone(),
                vec![("holder", FieldValue::Present(owner_value.clone()))],
            ),
            (
                target.clone(),
                vec![("holder", FieldValue::Present(target_value))],
            ),
        ],
        &[],
    )
    .unwrap();
    assert!(closure.contains(&owner));
    assert!(closure.contains(&target));
    let bad = ObjectClosure::new(
        &env,
        [(
            owner.clone(),
            vec![("holder", FieldValue::Present(owner_value))],
        )],
        &[],
    )
    .unwrap_err();
    assert_eq!(*bad.object, owner);
    assert_eq!(
        bad.cause,
        ObjectClosureCause::DanglingReference(Box::new(target))
    );
    assert!(env
        .union(key(1), variant(key(40), "Some"), vec![Value::Boolean(true)])
        .is_err());
}

/// Trace: FR-321-AC-4, FR-115-AC-4
#[trace("FR-321-AC-4", "TC-915", "FR-115-AC-4")]
#[test]
fn full_size_resolved_registry_can_be_sealed_without_replacing_topology() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut deep = ValueType::Composite(key(1));
            for _ in 0..1_000 {
                deep = ValueType::option(deep);
            }
            let mut members: Vec<_> = (0..4_999)
                .map(|i| resolved(&format!("M{i}"), vec![]))
                .collect();
            members.push(resolved("Deep", vec![deep.clone()]));
            let mut env = TypeEnvironment::new(
                [CompositeDeclaration::new(
                    key(1),
                    "Wide",
                    CompositeShape::Union(members),
                )],
                [],
            )
            .unwrap();
            let CompositeShape::Union(members) = env.composite(key(1)).unwrap().shape() else {
                panic!("resolved union required");
            };
            assert_eq!(members.len(), 5_000);
            assert!(members.iter().all(|member| member.member().is_none()));
            assert_eq!(
                env.union_member_named(key(1), "Deep")
                    .unwrap()
                    .1
                    .positions(),
                &[deep.clone()]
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
            env.seal_union_verified(key(1), key(40), bindings())
                .unwrap();
            assert_eq!(
                env.union_member(key(40), variant(key(40), "Deep"))
                    .unwrap()
                    .0,
                4_999
            );
            assert_eq!(
                env.union_member_named(key(1), "Deep")
                    .unwrap()
                    .1
                    .positions(),
                &[deep.clone()]
            );
            let mut expected = ValueType::Composite(key(40));
            for _ in 0..1_000 {
                expected = ValueType::option(expected);
            }
            assert_eq!(env.runtime_type(&deep), Some(expected));
            assert_eq!(env.composite(key(40)).unwrap().key(), key(1));
        })
        .unwrap()
        .join()
        .unwrap();
}
