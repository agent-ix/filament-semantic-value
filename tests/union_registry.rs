// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared registry/admission tests, distinct from trusted kernel construction.
//! Structural fixture keys are already-verified inputs, not FR-441 minting evidence.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    compare_keys, planned_equality, Bounds, Cancel, CancelCause, CheckedInvariantCause,
    CollectionKind, CollectionType, Deferred, FieldValue, FloatType, IeeeWidth, IllTypedCause,
    Integer, NodeKey, Outcome, PhysicalStop, Presence, Refusal, SemanticStop, Stop, StorageBudget,
    StorageClass, Undefined, Value, ValueType, VariantId,
};
use filament_semantic_value::containment::{
    GraphCause, GraphError, GraphNode, GraphNodeId, GraphSlot, ValueGraph,
};
use filament_semantic_value::declaration::{
    Component, CompositeDeclaration, CompositeShape, ConstructionCause, DeclarationCause,
    EnvironmentError, EnvironmentFailure, EqualityOperand, EqualityOperator, FieldDeclaration,
    ObjectTypeDeclaration, RecursionEdges, TypeEnvironment, TypeEnvironmentLimits,
    UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::object_closure::{
    ObjectClosure, ObjectClosureCause, ObjectClosureError,
};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn member(declaration: NodeKey, name: &str, positions: Vec<ValueType>) -> UnionMemberDeclaration {
    UnionMemberDeclaration::from_verified(environment::union_member(declaration, name), positions)
}

fn shape() -> CompositeDeclaration {
    CompositeDeclaration::new(
        key(1),
        "Shape",
        CompositeShape::Union(vec![
            member(key(1), "Rect", vec![ValueType::Integer, ValueType::Integer]),
            member(key(1), "Empty", vec![]),
            member(key(1), "Circle", vec![ValueType::Integer]),
        ]),
    )
}

fn integer(n: i64) -> Value {
    Value::Integer(Integer::from(n))
}

fn variant(owner: NodeKey, name: &str) -> VariantId {
    environment::variant(owner, name)
}

/// Admit under generous bounds; a failure is a test failure.
fn env(composites: impl IntoIterator<Item = CompositeDeclaration>) -> TypeEnvironment {
    environment::environment(composites, [])
}

fn union(types: &TypeEnvironment, declaration: NodeKey, name: &str, payload: Vec<Value>) -> Value {
    environment::construct_union(
        types,
        declaration.clone(),
        variant(declaration, name),
        payload,
    )
    .expect("the union constructs")
}

fn admits(types: &TypeEnvironment, value_type: &ValueType, value: &Value) -> bool {
    environment::admits(types, value_type, value)
}

/// The refusal of a failed construction, whatever the registry.
fn union_refusal(
    types: &TypeEnvironment,
    declaration: NodeKey,
    variant: VariantId,
    payload: Vec<Value>,
) -> filament_semantic_value::declaration::ConstructionRefusal {
    environment::refusal(environment::construct_union(
        types,
        declaration,
        variant,
        payload,
    ))
}

/// Trace: FR-115-AC-1, FR-115-AC-2
#[trace("TC-915", "FR-115-AC-1", "FR-115-AC-2")]
#[test]
fn native_union_positions_preserve_released_leaf_kinds_and_equality() {
    let environment = env([CompositeDeclaration::new(
        key(1),
        "Native",
        CompositeShape::Union(vec![member(
            key(1),
            "Both",
            vec![ValueType::Uuid, ValueType::Timestamp],
        )]),
    )]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let payload = || {
        vec![
            Value::Uuid(
                filament_exact::Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff")
                    .unwrap(),
            ),
            Value::Timestamp(
                filament_exact::Timestamp::from_canonical_text("1", &bounds, &storage).unwrap(),
            ),
        ]
    };
    let left = union(&environment, key(1), "Both", payload());
    let right = union(&environment, key(1), "Both", payload());
    assert_eq!(environment::occurrences(&left), Integer::from(3_u64));
    assert!(admits(&environment, &ValueType::Composite(key(1)), &left));
    let mut reversed = payload();
    reversed.reverse();
    let refusal = union_refusal(&environment, key(1), variant(key(1), "Both"), reversed);
    assert_eq!(refusal.component, Component::Position(0));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
    let equality = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(1))),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .unwrap();
    assert_eq!(
        equality.evaluate(&environment, &left, &right, &bounds, &storage),
        Outcome::Completed(true)
    );
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn ordered_resolution_and_real_construction_validate_positions() {
    let env = env([shape()]);
    let (position, rect) = env
        .union_member_named(&key(1), "Rect", &common::bounds(), &common::storage())
        .unwrap()
        .unwrap();
    assert_eq!(position, 0);
    assert_eq!(rect.positions(), &[ValueType::Integer, ValueType::Integer]);
    assert_eq!(rect.member().unwrap().variant(), &variant(key(1), "Rect"));
    assert_eq!(
        env.union_member(&key(1), &variant(key(1), "Empty"), &common::bounds())
            .unwrap()
            .unwrap()
            .0,
        1
    );
    assert!(env
        .union_member_named(&key(1), "rect", &common::bounds(), &common::storage())
        .unwrap()
        .is_none());
    let empty = union(&env, key(1), "Empty", vec![]);
    assert_eq!(environment::occurrences(&empty), Integer::one());
    let value = union(&env, key(1), "Rect", vec![integer(2), integer(3)]);
    assert!(admits(&env, &ValueType::Composite(key(1)), &value));
    assert_eq!(environment::occurrences(&value), Integer::from(3_u64));
    let Value::Union(value) = value else {
        panic!("union carrier required");
    };
    assert_eq!(value.member().identifier(), "Rect");
    assert_eq!(value.payload().len(), 2);
    assert!(matches!(&value.payload()[0], Value::Integer(n) if n == &Integer::from(2_u64)));
    assert!(matches!(&value.payload()[1], Value::Integer(n) if n == &Integer::from(3_u64)));
    let wrong = union_refusal(&env, key(1), variant(key(1), "Rect"), vec![integer(2)]);
    assert_eq!(wrong.component, Component::Value);
    assert_eq!(
        wrong.cause,
        ConstructionCause::WrongArity {
            declared: 2,
            supplied: 1
        }
    );
    let wrong = union_refusal(
        &env,
        key(1),
        variant(key(1), "Rect"),
        vec![integer(2), Value::Boolean(true)],
    );
    assert_eq!(wrong.component, Component::Position(1));
    assert_eq!(wrong.cause, ConstructionCause::TypeMismatch);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn supplied_trusted_carriers_still_require_registry_admission() {
    let env = env([shape()]);
    let ty = ValueType::Composite(key(1));
    let int2 = || [ValueType::Integer, ValueType::Integer];
    for bad in [
        environment::trusted_union(key(2), "Rect", &int2(), vec![integer(2), integer(3)]),
        environment::trusted_union(key(1), "Spoof", &int2(), vec![integer(2), integer(3)]),
        environment::trusted_union(key(1), "Rect", &[ValueType::Integer], vec![integer(2)]),
        environment::trusted_union(
            key(1),
            "Circle",
            &[ValueType::Boolean],
            vec![Value::Boolean(true)],
        ),
        environment::enum_value(variant(key(1), "Rect"), 0),
        environment::trusted_slots(key(1), vec![]),
    ] {
        assert!(!admits(&env, &ty, &bad));
    }
    assert!(
        environment::construct_union(&env, key(1), variant(key(1), "Unknown"), vec![]).is_err()
    );
    assert!(environment::construct_union(&env, key(2), variant(key(1), "Rect"), vec![]).is_err());
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn sealed_supplied_union_carrier_is_admitted() {
    let env = env([shape()]);
    let ty = ValueType::Composite(key(1));
    let supplied = environment::trusted_union(
        key(1),
        "Rect",
        &[ValueType::Integer, ValueType::Integer],
        vec![integer(2), integer(3)],
    );
    assert!(admits(&env, &ty, &supplied));
}

/// A Record or Tuple carrier keyed with a union declaration is never a member of
/// that union's type, on the handle or the final key.
///
/// Trace: FR-115-AC-5
#[trace("TC-915", "FR-115-AC-5")]
#[test]
fn record_and_tuple_carriers_are_not_admitted_at_a_union_type() {
    let env = env([shape()]);
    let record = || environment::trusted_slots(key(1), vec![]);
    let tuple = || environment::trusted_slots(key(1), vec![FieldValue::Present(integer(1))]);
    for build in [record, tuple] {
        assert!(!admits(&env, &ValueType::Composite(key(1)), &build()));
        let optional = environment::option_of(ValueType::Composite(key(1)), Some(build()));
        assert!(!admits(
            &env,
            &common::option(ValueType::Composite(key(1))),
            &optional
        ));
    }
    assert!(!env
        .composite_conforms(&key(1), &key(1), &common::bounds(), &common::storage())
        .unwrap());
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn duplicate_names_keys_foreign_bindings_and_unknown_types_refuse() {
    let declare = |members| CompositeDeclaration::new(key(1), "U", CompositeShape::Union(members));
    for (members, expected) in [
        (
            vec![member(key(1), "A", vec![]), member(key(1), "A", vec![])],
            DeclarationCause::DuplicateMember("A".into()),
        ),
        (
            vec![member(key(2), "A", vec![])],
            DeclarationCause::Type(IllTypedCause::TypeMismatch),
        ),
        (
            vec![member(key(1), "A", vec![ValueType::Composite(key(99))])],
            DeclarationCause::UnknownDeclaration(key(99)),
        ),
    ] {
        let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(actual))) =
            environment::try_environment([declare(members)], [])
        else {
            panic!("invalid registry must refuse");
        };
        assert_eq!(actual.declaration, "U");
        assert_eq!(actual.cause, expected);
    }
}

/// Trace: FR-323-AC-3
#[trace("FR-323-AC-3")]
#[test]
fn unused_ieee_member_is_admitted_for_keyed_collection_elements() {
    let env = env([CompositeDeclaration::new(
        key(1),
        "F",
        CompositeShape::Union(vec![
            member(key(1), "Empty", vec![]),
            member(
                key(1),
                "Measured",
                vec![ValueType::Float(FloatType::exact(IeeeWidth::Binary64))],
            ),
        ]),
    )]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    assert!(env.contains_ieee(&ValueType::Composite(key(1))));
    let empty = union(&env, key(1), "Empty", vec![]);
    assert!(admits(&env, &ValueType::Composite(key(1)), &empty));
    for kind in [
        CollectionKind::Set,
        CollectionKind::Bag,
        CollectionKind::OrderedSet,
    ] {
        assert!(env
            .try_check_type(
                &common::collection(CollectionType::new(
                    kind,
                    ValueType::Composite(key(1)),
                    None,
                )),
                &bounds,
                &storage
            )
            .is_ok());
    }
    assert_eq!(
        env.try_check_type(
            &common::collection(CollectionType::new(
                CollectionKind::Sequence,
                ValueType::Composite(key(1)),
                None,
            )),
            &bounds,
            &storage
        ),
        Ok(())
    );
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn named_union_edges_require_escape_and_report_exact_cycle() {
    let declare = |key_id, name, next, escape| {
        CompositeDeclaration::new(
            key(key_id),
            name,
            CompositeShape::Union(vec![member(
                key(key_id),
                "Next",
                vec![if escape {
                    common::option(ValueType::Composite(key(next)))
                } else {
                    ValueType::Composite(key(next))
                }],
            )]),
        )
    };
    let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(actual))) =
        environment::try_environment([declare(1, "A", 2, false), declare(2, "B", 1, false)], [])
    else {
        panic!("non-escaping named cycle must refuse");
    };
    assert_eq!(actual.declaration, "A");
    assert_eq!(
        actual.cause,
        DeclarationCause::Recursion {
            edges: RecursionEdges::NonEscaping,
            cycle: vec!["A".into(), "B".into(), "A".into()],
        }
    );
    let env = env([declare(1, "A", 2, false), declare(2, "B", 1, true)]);
    assert_eq!(env.composites().count(), 2);
    let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(actual))) =
        environment::try_environment(
            [CompositeDeclaration::new(
                key(1),
                "Tuple",
                CompositeShape::Tuple(vec![common::option(ValueType::Composite(key(1)))]),
            )],
            [],
        )
    else {
        panic!("unnamed recursion still refuses");
    };
    assert_eq!(
        actual.cause,
        DeclarationCause::Recursion {
            edges: RecursionEdges::Unnamed,
            cycle: vec!["Tuple".into(), "Tuple".into()],
        }
    );
}

/// A cancelled handle stops union topology admission as the kernel's own
/// cancellation stop, and a fresh handle admits the same declarations.
///
/// Trace: FR-115-AC-4
#[trace("TC-915", "FR-115-AC-4")]
#[test]
fn cancelled_handle_stops_union_topology_admission() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let bounds = Bounds::new(environment::limits(), cancel);
    let storage = environment::storage();
    let Err(EnvironmentError::Stopped(stop)) = TypeEnvironment::bounded(
        [shape()],
        [],
        TypeEnvironmentLimits::default(),
        &bounds,
        &storage,
    ) else {
        panic!("cancelled union admission must stop");
    };
    assert_eq!(
        stop,
        Stop::Cancelled {
            cause: CancelCause::Requested
        }
    );
    assert_eq!(storage.live(), 0);
    assert!(TypeEnvironment::bounded(
        [shape()],
        [],
        TypeEnvironmentLimits::default(),
        &environment::bounds(),
        &environment::storage(),
    )
    .is_ok());
}

/// Trace: FR-321-AC-4, FR-115-AC-4
#[trace("FR-321-AC-4", "TC-915", "FR-115-AC-4")]
#[test]
fn five_thousand_members_and_thousand_options_admit_and_a_small_storage_bound_stops() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let declarations = || {
                let mut ty = ValueType::Integer;
                for _ in 0..1_000 {
                    ty = common::option(ty);
                }
                let mut members: Vec<_> = (0..4_999)
                    .map(|i| member(key(1), &format!("M{i}"), vec![]))
                    .collect();
                members.push(member(key(1), "Deep", vec![ty]));
                [CompositeDeclaration::new(
                    key(1),
                    "Wide",
                    CompositeShape::Union(members),
                )]
            };
            let env = env(declarations());
            let CompositeShape::Union(members) = env
                .composite(&key(1), &common::bounds(), &common::storage())
                .unwrap()
                .unwrap()
                .shape()
            else {
                panic!("union registry required");
            };
            assert_eq!(members.len(), 5_000);
            assert_eq!(
                env.union_member_named(&key(1), "Deep", &common::bounds(), &common::storage())
                    .unwrap()
                    .unwrap()
                    .0,
                4_999
            );

            let small = StorageBudget::new(StorageClass::Workspace, 1024);
            let Err(EnvironmentError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound,
                ..
            }))) = TypeEnvironment::bounded(
                declarations(),
                [],
                TypeEnvironmentLimits::default(),
                &environment::bounds(),
                &small,
            )
            else {
                panic!("a small storage bound must stop admission");
            };
            assert_eq!(bound, 1024);
            assert_eq!(small.live(), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn thousand_supplied_union_links_are_admitted_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let ty = || ValueType::Composite(key(1));
            let env = env([CompositeDeclaration::new(
                key(1),
                "Tree",
                CompositeShape::Union(vec![
                    member(key(1), "Leaf", vec![]),
                    member(key(1), "Node", vec![common::option(ty())]),
                ]),
            )]);
            let node_shape = [common::option(ty())];
            // Deliberately bypass checked construction to exercise supplied-value validation.
            let wrap = |inner: Value| {
                environment::trusted_union(
                    key(1),
                    "Node",
                    &node_shape,
                    vec![environment::option_of(ty(), Some(inner))],
                )
            };
            let mut value = environment::trusted_union(key(1), "Leaf", &[], vec![]);
            for _ in 0..1_000 {
                value = wrap(value);
            }
            let mut independent = union(&env, key(1), "Leaf", vec![]);
            for _ in 0..1_000 {
                independent = wrap(independent);
            }
            let (bounds, storage) = (environment::bounds(), environment::storage());
            assert_eq!(
                planned_equality(&value, &independent, &bounds, &storage),
                Outcome::Completed(true)
            );
            assert_eq!(
                compare_keys(&value, &independent, &bounds, &storage),
                Ok(Some(std::cmp::Ordering::Equal))
            );
            assert_eq!(environment::occurrences(&value), Integer::from(2_001_u64));
            assert!(admits(&env, &ty(), &value));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trace: FR-321-AC-2
#[trace("FR-321-AC-2")]
#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies object identities; production mints none"
)]
#[test]
fn union_references_close_and_dangling_payloads_name_the_target() {
    let object_type = common::effective(1);
    let reference = |name| {
        common::object_reference(
            common::universe(9),
            object_type.clone(),
            common::object_id(name),
        )
    };
    let owner = reference("owner");
    let target = reference("target");
    let env = environment::environment(
        [CompositeDeclaration::new(
            key(1),
            "Holder",
            CompositeShape::Union(vec![
                member(
                    key(1),
                    "Some",
                    vec![ValueType::Reference(object_type.clone())],
                ),
                member(key(1), "Nothing", vec![]),
            ]),
        )],
        [ObjectTypeDeclaration::new(
            object_type,
            "Object",
            vec![FieldDeclaration::new(
                "holder",
                ValueType::Composite(key(1)),
                Presence::Required,
            )],
        )],
    );
    let some = || union(&env, key(1), "Some", vec![Value::Reference(target.clone())]);
    let nothing = union(&env, key(1), "Nothing", vec![]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let closure = ObjectClosure::new(
        &env,
        [
            (owner.clone(), vec![("holder", FieldValue::Present(some()))]),
            (
                target.clone(),
                vec![("holder", FieldValue::Present(nothing))],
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
        [(owner.clone(), vec![("holder", FieldValue::Present(some()))])],
        &[],
        &bounds,
        &storage,
    ) else {
        panic!("the dangling payload must refuse");
    };
    assert_eq!(bad.object, owner);
    assert_eq!(bad.cause, ObjectClosureCause::DanglingReference(target));
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn union_graph_construction_preserves_cycle_locus_and_positional_payloads() {
    let env = env([shape()]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let graph = ValueGraph::new([(
        GraphNodeId(1),
        GraphNode::Union {
            declaration: key(1),
            variant: variant(key(1), "Rect"),
            positions: vec![GraphSlot::Value(integer(2)), GraphSlot::Value(integer(3))],
        },
    )])
    .unwrap();
    let value = env.build(graph, GraphNodeId(1), &bounds, &storage).unwrap();
    assert!(admits(&env, &ValueType::Composite(key(1)), &value));
    let cycle = ValueGraph::new([(
        GraphNodeId(7),
        GraphNode::Union {
            declaration: key(1),
            variant: variant(key(1), "Rect"),
            positions: vec![
                GraphSlot::Node(GraphNodeId(7)),
                GraphSlot::Value(integer(3)),
            ],
        },
    )])
    .unwrap();
    let Err(GraphError::Refused(refusal)) = env.build(cycle, GraphNodeId(7), &bounds, &storage)
    else {
        panic!("the cycle must refuse");
    };
    assert_eq!(refusal.node, GraphNodeId(7));
    assert_eq!(refusal.cause, GraphCause::ContainmentCycle);
}

/// Trace: FR-323-AC-1
#[trace("FR-323-AC-1")]
#[test]
fn registry_binding_drives_identifier_key_order_and_checked_equality() {
    let env = env([shape()]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let rect = union(&env, key(1), "Rect", vec![integer(2), integer(3)]);
    let same = union(&env, key(1), "Rect", vec![integer(2), integer(3)]);
    let circle = union(&env, key(1), "Circle", vec![integer(5)]);
    let empty = union(&env, key(1), "Empty", vec![]);
    // Declaration position is Rect, Empty, Circle; structural variant key order
    // follows case text: Circle, Empty, Rect.
    assert_eq!(
        compare_keys(&circle, &empty, &bounds, &storage),
        Ok(Some(std::cmp::Ordering::Less))
    );
    assert_eq!(
        compare_keys(&empty, &rect, &bounds, &storage),
        Ok(Some(std::cmp::Ordering::Less))
    );
    let equality = env
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(1))),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .unwrap();
    assert_eq!(
        equality.evaluate(&env, &rect, &same, &bounds, &storage),
        Outcome::Completed(true)
    );
    assert_eq!(
        equality.evaluate(&env, &rect, &circle, &bounds, &storage),
        Outcome::Completed(false)
    );
    let changed = union(&env, key(1), "Rect", vec![integer(3), integer(2)]);
    assert_eq!(
        equality.evaluate(&env, &rect, &changed, &bounds, &storage),
        Outcome::Completed(false)
    );
    let Err(filament_semantic_value::declaration::EqualityCheckError::IllTyped(refusal)) = env
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(2))),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
    else {
        panic!("distinct composites are ill-typed");
    };
    assert_eq!(refusal.cause, IllTypedCause::TypeMismatch);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn nested_union_admission_traverses_record_tuple_option_and_collection() {
    let env = env([
        shape(),
        CompositeDeclaration::new(
            key(2),
            "Record",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "shape",
                ValueType::Composite(key(1)),
                Presence::Required,
            )]),
        ),
        CompositeDeclaration::new(
            key(3),
            "Tuple",
            CompositeShape::Tuple(vec![ValueType::Composite(key(2))]),
        ),
    ]);
    // Built through the checked constructors: a Record or Tuple holds only members
    // admitted at construction, and the admission walk stops at a conforming
    // composite (FR-113).
    let wrap = |shape| -> Result<Value, filament_semantic_value::declaration::ConstructionError> {
        let record = environment::construct_record(
            &env,
            key(2),
            vec![("shape", FieldValue::Present(shape))],
        )?;
        let tuple = environment::construct_tuple(&env, key(3), vec![record])?;
        let ty = || ValueType::Composite(key(3));
        let collection = environment::collection_of(CollectionKind::Sequence, ty(), vec![tuple]);
        Ok(environment::option_of(
            common::collection(CollectionType::new(CollectionKind::Sequence, ty(), None)),
            Some(collection),
        ))
    };
    let ty = common::option(common::collection(CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Composite(key(3)),
        None,
    )));
    let good = wrap(union(&env, key(1), "Empty", vec![])).unwrap();
    assert!(admits(&env, &ty, &good));
    let bad = environment::refusal(wrap(environment::trusted_union(
        key(1),
        "Circle",
        &[ValueType::Boolean],
        vec![Value::Boolean(true)],
    )));
    assert_eq!(bad.cause, ConstructionCause::TypeMismatch);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn registry_evaluation_orders_payloads_and_propagates_first_stop() {
    use std::cell::RefCell;
    let env = env([shape()]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let visits = RefCell::new(Vec::new());
    let first = |_: &Bounds| {
        visits.borrow_mut().push(0);
        Outcome::Completed(integer(2))
    };
    let second = |_: &Bounds| {
        visits.borrow_mut().push(1);
        Outcome::Completed(integer(3))
    };
    let payload: Vec<Deferred<'_>> = vec![Box::new(first), Box::new(second)];
    let result = env
        .evaluate_union(key(1), variant(key(1), "Rect"), payload, &bounds, &storage)
        .unwrap();
    let Outcome::Completed(value) = result else {
        panic!("completed registry construction required");
    };
    assert_eq!(*visits.borrow(), vec![0, 1]);
    assert_eq!(environment::occurrences(&value), Integer::from(3_u64));
    visits.borrow_mut().clear();
    let stop = |_: &Bounds| {
        visits.borrow_mut().push(0);
        Outcome::Stopped(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero,
        )))
    };
    let second = |_: &Bounds| {
        visits.borrow_mut().push(1);
        Outcome::Completed(integer(3))
    };
    let stopped = env
        .evaluate_union(
            key(1),
            variant(key(1), "Rect"),
            vec![Box::new(stop), Box::new(second)],
            &bounds,
            &storage,
        )
        .unwrap();
    assert!(matches!(
        stopped,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero
        )))
    ));
    assert_eq!(*visits.borrow(), vec![0]);
    let wrong = |_: &Bounds| Outcome::Completed(Value::Boolean(true));
    let refused = env
        .evaluate_union(
            key(1),
            variant(key(1), "Circle"),
            vec![Box::new(wrong)],
            &bounds,
            &storage,
        )
        .unwrap();
    assert!(matches!(
        refused,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            }
        )))
    ));
    let empty = env
        .evaluate_union(key(1), variant(key(1), "Empty"), vec![], &bounds, &storage)
        .unwrap();
    let Outcome::Completed(empty) = empty else {
        panic!("an empty member completes");
    };
    assert_eq!(environment::occurrences(&empty), Integer::one());
}

/// A sealed union-member lookup returns the recorded cancellation cause, never
/// an absent member.
#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_union_member_lookup_returns_its_stop() {
    let env = env([shape()]);
    let (owner, variant) = (key(1), variant(key(1), "Empty"));
    assert!(env
        .union_member(&owner, &variant, &common::bounds())
        .unwrap()
        .is_some());
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let cancel = filament_exact::Cancel::new();
        cancel.cancel(cause);
        assert!(matches!(
            env.union_member(&owner, &variant, &common::bounds_with(&cancel)),
            Err(filament_exact::Stop::Cancelled { cause: actual }) if actual == cause
        ));
    }
}
