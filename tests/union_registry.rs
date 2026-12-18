// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared registry/admission tests, distinct from trusted kernel construction.
//! Structural fixture keys are already-verified inputs, not FR-441 minting evidence.

mod common;

use filament_exact::{
    CollectionKind, CollectionType, EnumMember, FieldValue, FloatType, IeeeWidth, IllTypedCause,
    Integer, NodeKey, ObjectId, ObjectReference, OptionValue, Presence, UnionMember, UnionValue,
    Value, ValueType, VariantId,
};
use filament_semantic_value::containment::{
    GraphCause, GraphNode, GraphNodeId, GraphSlot, ValueGraph,
};
use filament_semantic_value::declaration::{
    Component, CompositeDeclaration, CompositeShape, ConstructionCause, DeclarationCause,
    EnvironmentFailure, EnvironmentLimitKind, FieldDeclaration, ObjectTypeDeclaration,
    RecursionEdges, TypeEnvironment, TypeEnvironmentLimits, UnionMemberDeclaration,
};
use filament_semantic_value::object_closure::{ObjectClosure, ObjectClosureCause};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn member(declaration: NodeKey, name: &str, positions: Vec<ValueType>) -> UnionMemberDeclaration {
    UnionMemberDeclaration::from_verified(
        UnionMember::from_admitted(declaration, name).expect("fixture union member"),
        positions,
    )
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

/// Trace: FR-115-AC-1, FR-115-AC-2
#[trace("TC-915", "FR-115-AC-1", "FR-115-AC-2")]
#[test]
fn native_union_positions_preserve_released_leaf_kinds_and_equality() {
    let environment = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key(1),
            "Native",
            CompositeShape::Union(vec![member(
                key(1),
                "Both",
                vec![ValueType::Uuid, ValueType::Timestamp],
            )]),
        )],
        [],
    )
    .unwrap();
    let payload = || {
        vec![
            Value::Uuid(
                filament_exact::Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff")
                    .unwrap(),
            ),
            Value::Timestamp(filament_exact::Timestamp::from_canonical_text("1").unwrap()),
        ]
    };
    let left = environment
        .union(key(1), variant(key(1), "Both"), payload())
        .unwrap();
    let right = environment
        .union(key(1), variant(key(1), "Both"), payload())
        .unwrap();
    assert_eq!(left.occ(), Integer::from(3_u64));
    assert!(environment
        .admits(&ValueType::Composite(key(1)), &left)
        .unwrap());
    let mut reversed = payload();
    reversed.reverse();
    let refusal = environment
        .union(key(1), variant(key(1), "Both"), reversed)
        .unwrap_err();
    assert_eq!(refusal.component, Component::Position(0));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
    let equality = environment
        .check_equality(
            filament_semantic_value::declaration::EqualityOperator::Equal,
            filament_semantic_value::declaration::EqualityOperand::typed(ValueType::Composite(
                key(1),
            )),
            filament_semantic_value::declaration::EqualityOperand::typed(ValueType::Composite(
                key(1),
            )),
            &filament_semantic_value::enumeration::EnumMemberIndex::default(),
        )
        .unwrap();
    assert!(matches!(
        equality.evaluate(
            &environment,
            &left,
            &right,
            &mut filament_exact::Meter::new(filament_exact::ScalarLimits {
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
        ),
        filament_exact::Outcome::Completed(true)
    ));
}
fn variant(owner: NodeKey, name: &str) -> VariantId {
    VariantId::new(owner, name).expect("fixture variant")
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn ordered_resolution_and_real_construction_validate_positions() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let (position, rect) = env.union_member_named(key(1), "Rect").unwrap();
    assert_eq!(position, 0);
    assert_eq!(rect.positions(), &[ValueType::Integer, ValueType::Integer]);
    assert_eq!(rect.member().unwrap().variant(), &variant(key(1), "Rect"));
    assert_eq!(
        env.union_member(key(1), variant(key(1), "Empty"))
            .unwrap()
            .0,
        1
    );
    assert!(env.union_member_named(key(1), "rect").is_none());
    let empty = env.union(key(1), variant(key(1), "Empty"), vec![]).unwrap();
    assert_eq!(empty.occ(), Integer::one());
    let value = env
        .union(
            key(1),
            variant(key(1), "Rect"),
            vec![integer(2), integer(3)],
        )
        .unwrap();
    assert!(env.admits(&ValueType::Composite(key(1)), &value).unwrap());
    assert_eq!(value.occ(), Integer::from(3_u64));
    let Value::Union(value) = value else {
        panic!("union carrier required");
    };
    assert_eq!(value.member().identifier(), "Rect");
    assert_eq!(value.payload().len(), 2);
    assert!(matches!(&value.payload()[0], Value::Integer(n) if n == &Integer::from(2_u64)));
    assert!(matches!(&value.payload()[1], Value::Integer(n) if n == &Integer::from(3_u64)));
    let wrong = env
        .union(key(1), variant(key(1), "Rect"), vec![integer(2)])
        .unwrap_err();
    assert_eq!(wrong.component, Component::Value);
    assert_eq!(
        wrong.cause,
        ConstructionCause::WrongArity {
            declared: 2,
            supplied: 1
        }
    );
    let wrong = env
        .union(
            key(1),
            variant(key(1), "Rect"),
            vec![integer(2), Value::Boolean(true)],
        )
        .unwrap_err();
    assert_eq!(wrong.component, Component::Position(1));
    assert_eq!(wrong.cause, ConstructionCause::TypeMismatch);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn supplied_trusted_carriers_still_require_registry_admission() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let ty = ValueType::Composite(key(1));
    let supplied = |decl, name, payload| {
        UnionValue::from_admitted(
            member(decl, name, vec![]).member().unwrap().clone(),
            payload,
        )
    };
    for bad in [
        supplied(key(2), "Rect", vec![integer(2), integer(3)]),
        supplied(key(1), "Spoof", vec![integer(2), integer(3)]),
        supplied(key(1), "Rect", vec![integer(2)]),
        supplied(key(1), "Circle", vec![Value::Boolean(true)]),
        Value::Enum(EnumMember::new(variant(key(1), "Rect"), 0)),
        filament_exact::from_admitted_slots(key(1), vec![].into_boxed_slice()),
    ] {
        assert!(!env.admits(&ty, &bad).unwrap());
    }
    assert!(env
        .union(key(1), variant(key(1), "Unknown"), vec![])
        .is_err());
    assert!(env.union(key(2), variant(key(1), "Rect"), vec![]).is_err());
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn sealed_supplied_union_carrier_is_admitted() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let ty = ValueType::Composite(key(1));
    let supplied = |decl, name, payload| {
        UnionValue::from_admitted(
            member(decl, name, vec![]).member().unwrap().clone(),
            payload,
        )
    };
    assert!(env
        .admits(&ty, &supplied(key(1), "Rect", vec![integer(2), integer(3)]))
        .unwrap());
}

/// A Record or Tuple carrier keyed with a union declaration is never a member of
/// that union's type, on the handle or the final key.
///
/// Trace: FR-115-AC-5
#[trace("TC-915", "FR-115-AC-5")]
#[test]
fn record_and_tuple_carriers_are_not_admitted_at_a_union_type() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let record = || filament_exact::from_admitted_slots(key(1), vec![].into_boxed_slice());
    let tuple = || {
        filament_exact::from_admitted_slots(
            key(1),
            vec![FieldValue::Present(integer(1))].into_boxed_slice(),
        )
    };
    for carrier in [record(), tuple()] {
        assert!(!env.admits(&ValueType::Composite(key(1)), &carrier).unwrap());
        assert!(!env
            .admits(
                &ValueType::option(ValueType::Composite(key(1))),
                &OptionValue::present(ValueType::Composite(key(1)), carrier.clone()).unwrap()
            )
            .unwrap());
    }
    assert!(!env.composite_conforms(key(1), key(1)));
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
        let Err(EnvironmentFailure::Refused(actual)) = TypeEnvironment::new([declare(members)], [])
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
    let env = TypeEnvironment::new(
        [CompositeDeclaration::new(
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
        )],
        [],
    )
    .unwrap();
    assert!(env.contains_ieee(&ValueType::Composite(key(1))));
    let empty = env.union(key(1), variant(key(1), "Empty"), vec![]).unwrap();
    assert!(env.admits(&ValueType::Composite(key(1)), &empty).unwrap());
    for kind in [
        CollectionKind::Set,
        CollectionKind::Bag,
        CollectionKind::OrderedSet,
    ] {
        assert!(env
            .try_check_type(&ValueType::collection(CollectionType::new(
                kind,
                ValueType::Composite(key(1)),
                None,
            )))
            .is_ok());
    }
    assert_eq!(
        env.try_check_type(&ValueType::collection(CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Composite(key(1)),
            None,
        ))),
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
                    ValueType::option(ValueType::Composite(key(next)))
                } else {
                    ValueType::Composite(key(next))
                }],
            )]),
        )
    };
    let Err(EnvironmentFailure::Refused(actual)) =
        TypeEnvironment::new([declare(1, "A", 2, false), declare(2, "B", 1, false)], [])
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
    let env =
        TypeEnvironment::new([declare(1, "A", 2, false), declare(2, "B", 1, true)], []).unwrap();
    assert_eq!(env.composites().count(), 2);
    let Err(EnvironmentFailure::Refused(actual)) = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key(1),
            "Tuple",
            CompositeShape::Tuple(vec![ValueType::option(ValueType::Composite(key(1)))]),
        )],
        [],
    ) else {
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

/// A cancelled handle stops union topology admission as the named work limit.
///
/// Trace: FR-115-AC-4
#[trace("TC-915", "FR-115-AC-4")]
#[test]
fn cancelled_handle_stops_union_topology_admission() {
    let cancel = filament_exact::Cancel::new();
    cancel.cancel(filament_exact::CancelCause::Requested);
    let Err(EnvironmentFailure::Limit(limit)) = TypeEnvironment::bounded_with_cancel(
        [shape()],
        [],
        TypeEnvironmentLimits::default(),
        &cancel,
    ) else {
        panic!("cancelled union admission must stop with the work limit");
    };
    assert_eq!(limit.kind(), EnvironmentLimitKind::WorkUnits);
    assert_eq!(
        cancel.tripped(),
        Some(filament_exact::CancelCause::Requested)
    );
    assert!(TypeEnvironment::bounded_with_cancel(
        [shape()],
        [],
        TypeEnvironmentLimits::default(),
        &filament_exact::Cancel::new(),
    )
    .is_ok());
}

/// Trace: FR-321-AC-4, FR-115-AC-4
#[trace("FR-321-AC-4", "TC-915", "FR-115-AC-4")]
#[test]
fn five_thousand_members_and_thousand_options_use_named_work_limit() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let declarations = || {
                let mut ty = ValueType::Integer;
                for _ in 0..1_000 {
                    ty = ValueType::option(ty);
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
            let env = TypeEnvironment::bounded(
                declarations(),
                [],
                TypeEnvironmentLimits {
                    // Registration 6002; member/type checking 6002;
                    // two recursion graphs/traversals 6005 each.
                    work_units: 24_014,
                    ..TypeEnvironmentLimits::default()
                },
            )
            .unwrap();
            let CompositeShape::Union(members) = env.composite(key(1)).unwrap().shape() else {
                panic!("union registry required");
            };
            assert_eq!(members.len(), 5_000);
            assert_eq!(env.union_member_named(key(1), "Deep").unwrap().0, 4_999);
            let Err(EnvironmentFailure::Limit(limit)) = TypeEnvironment::bounded(
                declarations(),
                [],
                TypeEnvironmentLimits {
                    work_units: 24_013,
                    ..TypeEnvironmentLimits::default()
                },
            ) else {
                panic!("N minus one must deny");
            };
            assert_eq!(limit.kind(), EnvironmentLimitKind::WorkUnits);
            assert_eq!(limit.configured_bound(), 24_013);
            assert_eq!(limit.actual(), 24_014);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Trace: FR-321-AC-4
#[trace("FR-321-AC-4")]
#[test]
fn ten_thousand_supplied_union_links_are_admitted_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let ty = ValueType::Composite(key(1));
            let env = TypeEnvironment::new(
                [CompositeDeclaration::new(
                    key(1),
                    "Tree",
                    CompositeShape::Union(vec![
                        member(key(1), "Leaf", vec![]),
                        member(key(1), "Node", vec![ValueType::option(ty.clone())]),
                    ]),
                )],
                [],
            )
            .unwrap();
            let leaf = env
                .union_member_named(key(1), "Leaf")
                .unwrap()
                .1
                .member()
                .unwrap()
                .clone();
            let node = env
                .union_member_named(key(1), "Node")
                .unwrap()
                .1
                .member()
                .unwrap()
                .clone();
            // Deliberately bypass checked construction to exercise supplied-value validation.
            let mut value = UnionValue::from_admitted(leaf, vec![]);
            for _ in 0..10_000 {
                value = UnionValue::from_admitted(
                    node.clone(),
                    vec![OptionValue::from_admitted(ty.clone(), Some(value))],
                );
            }
            let mut independent = env.union(key(1), variant(key(1), "Leaf"), vec![]).unwrap();
            for _ in 0..10_000 {
                independent = UnionValue::from_admitted(
                    node.clone(),
                    vec![OptionValue::from_admitted(ty.clone(), Some(independent))],
                );
            }
            assert_eq!(
                filament_exact::plan_equality(&value, &independent)
                    .unwrap()
                    .pair_events(),
                &Integer::from(20_001_u64)
            );
            assert_eq!(
                filament_exact::compare_keys(&value, &independent),
                Some(std::cmp::Ordering::Equal)
            );
            assert_eq!(value.occ(), Integer::from(20_001_u64));
            assert!(env.admits(&ty, &value).unwrap());
            // 20001 value visits, 20000 scheduled payloads, 10000
            // option-type comparisons, plus one initial type check.
            assert_eq!(env.admits(&ty, &value), Ok(true));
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
        ObjectReference::new(
            common::universe(9),
            object_type.clone(),
            ObjectId::new(name).unwrap(),
        )
    };
    let owner = reference("owner");
    let target = reference("target");
    let env = TypeEnvironment::new(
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
    )
    .unwrap();
    let value = env
        .union(
            key(1),
            variant(key(1), "Some"),
            vec![Value::Reference(target.clone())],
        )
        .unwrap();
    let nothing = env
        .union(key(1), variant(key(1), "Nothing"), vec![])
        .unwrap();
    let closure = ObjectClosure::new(
        &env,
        [
            (
                owner.clone(),
                vec![("holder", FieldValue::Present(value.clone()))],
            ),
            (
                target.clone(),
                vec![("holder", FieldValue::Present(nothing))],
            ),
        ],
        &[],
    )
    .unwrap();
    assert!(closure.contains(&owner));
    assert!(closure.contains(&target));
    let bad = ObjectClosure::new(
        &env,
        [(owner.clone(), vec![("holder", FieldValue::Present(value))])],
        &[],
    )
    .unwrap_err();
    assert_eq!(*bad.object, owner);
    assert_eq!(
        bad.cause,
        ObjectClosureCause::DanglingReference(Box::new(target))
    );
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn union_graph_construction_preserves_cycle_locus_and_positional_payloads() {
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let graph = ValueGraph::new([(
        GraphNodeId(1),
        GraphNode::Union {
            declaration: key(1),
            variant: variant(key(1), "Rect"),
            positions: vec![GraphSlot::Value(integer(2)), GraphSlot::Value(integer(3))],
        },
    )])
    .unwrap();
    let value = env.build(&graph, GraphNodeId(1)).unwrap();
    assert!(env.admits(&ValueType::Composite(key(1)), &value).unwrap());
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
    let refusal = env.build(&cycle, GraphNodeId(7)).unwrap_err();
    assert_eq!(refusal.node, GraphNodeId(7));
    assert_eq!(refusal.cause, GraphCause::ContainmentCycle);
}

/// Trace: FR-323-AC-1
#[trace("FR-323-AC-1")]
#[test]
fn registry_binding_drives_identifier_key_order_and_checked_equality() {
    use filament_exact::{compare_keys, Meter, Outcome, ScalarLimits};
    use filament_semantic_value::declaration::{EqualityOperand, EqualityOperator};
    use filament_semantic_value::enumeration::EnumMemberIndex;
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let rect = env
        .union(
            key(1),
            variant(key(1), "Rect"),
            vec![integer(2), integer(3)],
        )
        .unwrap();
    let same = env
        .union(
            key(1),
            variant(key(1), "Rect"),
            vec![integer(2), integer(3)],
        )
        .unwrap();
    let circle = env
        .union(key(1), variant(key(1), "Circle"), vec![integer(5)])
        .unwrap();
    let empty = env.union(key(1), variant(key(1), "Empty"), vec![]).unwrap();
    // Declaration position is Rect, Empty, Circle; structural variant key order
    // follows case text: Circle, Empty, Rect.
    assert_eq!(
        compare_keys(&circle, &empty),
        Some(std::cmp::Ordering::Less)
    );
    assert_eq!(compare_keys(&empty, &rect), Some(std::cmp::Ordering::Less));
    let equality = env
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(1))),
            &EnumMemberIndex::default(),
        )
        .unwrap();
    let mut meter = Meter::new(ScalarLimits {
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
        equality.evaluate(&env, &rect, &same, &mut meter),
        Outcome::Completed(true)
    ));
    assert!(matches!(
        equality.evaluate(&env, &rect, &circle, &mut meter),
        Outcome::Completed(false)
    ));
    let changed = env
        .union(
            key(1),
            variant(key(1), "Rect"),
            vec![integer(3), integer(2)],
        )
        .unwrap();
    assert!(matches!(
        equality.evaluate(&env, &rect, &changed, &mut meter),
        Outcome::Completed(false)
    ));
    assert_eq!(
        env.check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(key(1))),
            EqualityOperand::typed(ValueType::Composite(key(2))),
            &EnumMemberIndex::default()
        )
        .unwrap_err()
        .cause,
        IllTypedCause::TypeMismatch
    );
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1")]
#[test]
fn nested_union_admission_traverses_record_tuple_option_and_collection() {
    let env = TypeEnvironment::new(
        [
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
        ],
        [],
    )
    .unwrap();
    // Built through the checked constructors: a Record or Tuple holds only members
    // admitted at construction, and the admission walk stops at a conforming
    // composite (FR-113).
    let wrap = |shape| -> Result<Value, filament_semantic_value::declaration::ConstructionRefusal> {
        let record = env.record(key(2), vec![("shape", FieldValue::Present(shape))])?;
        let tuple = env.tuple(key(3), vec![record])?;
        let ty = ValueType::Composite(key(3));
        let collection = filament_exact::from_admitted(
            CollectionType::new(CollectionKind::Sequence, ty.clone(), None),
            vec![tuple],
        );
        Ok(OptionValue::from_admitted(
            ValueType::collection(CollectionType::new(CollectionKind::Sequence, ty, None)),
            Some(collection),
        ))
    };
    let ty = ValueType::option(ValueType::collection(CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Composite(key(3)),
        None,
    )));
    let good = wrap(env.union(key(1), variant(key(1), "Empty"), vec![]).unwrap()).unwrap();
    assert!(env.admits(&ty, &good).unwrap());
    let bad = wrap(UnionValue::from_admitted(
        env.union_member_named(key(1), "Circle")
            .unwrap()
            .1
            .member()
            .unwrap()
            .clone(),
        vec![Value::Boolean(true)],
    ))
    .unwrap_err();
    assert_eq!(bad.cause, ConstructionCause::TypeMismatch);
}

/// Trace: FR-321-AC-1
#[trace("FR-321-AC-1", "FR-113-AC-19")]
#[test]
fn registry_evaluation_orders_payloads_and_propagates_first_stop() {
    use filament_exact::accounting_v2::Cursor;
    use filament_exact::{CheckedInvariantCause, LimitKind, Outcome, Refusal, Undefined};
    use filament_semantic_value::declaration::Deferred;
    use std::cell::RefCell;
    let env = TypeEnvironment::new([shape()], []).unwrap();
    let account = || common::construction_account(u64::MAX, u64::MAX);
    let describe = |_, ordinal| common::construction_event(ordinal);
    let visits = RefCell::new(Vec::new());
    let first = |_: &mut Cursor<'_>| {
        visits.borrow_mut().push(0);
        Ok(Outcome::Completed(integer(2)))
    };
    let second = |_: &mut Cursor<'_>| {
        visits.borrow_mut().push(1);
        Ok(Outcome::Completed(integer(3)))
    };
    let payload: Vec<Deferred<'_>> = vec![Box::new(first), Box::new(second)];
    let mut complete = account();
    let result = env
        .evaluate_union(
            key(1),
            variant(key(1), "Rect"),
            payload,
            &mut complete.cursor(),
            &describe,
        )
        .unwrap();
    let Outcome::Completed(value) = result else {
        panic!("completed registry construction required");
    };
    assert_eq!(*visits.borrow(), vec![0, 1]);
    assert_eq!(value.occ(), Integer::from(3_u64));
    assert_eq!(
        complete.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(2)
    );
    assert_eq!(
        complete
            .cursor()
            .snapshot()
            .consumed(LimitKind::ResultUnits),
        Some(3)
    );
    visits.borrow_mut().clear();
    let stop = |_: &mut Cursor<'_>| {
        visits.borrow_mut().push(0);
        Ok(Outcome::Undefined(Undefined::DivisionByZero))
    };
    let second = |_: &mut Cursor<'_>| {
        visits.borrow_mut().push(1);
        Ok(Outcome::Completed(integer(3)))
    };
    let mut stopped = account();
    assert!(matches!(
        env.evaluate_union(
            key(1),
            variant(key(1), "Rect"),
            vec![Box::new(stop), Box::new(second)],
            &mut stopped.cursor(),
            &describe,
        )
        .unwrap(),
        Outcome::Undefined(Undefined::DivisionByZero)
    ));
    assert_eq!(*visits.borrow(), vec![0]);
    assert_eq!(
        stopped.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(1)
    );
    assert_eq!(
        stopped.cursor().snapshot().consumed(LimitKind::ResultUnits),
        Some(0)
    );
    let wrong = |_: &mut Cursor<'_>| Ok(Outcome::Completed(Value::Boolean(true)));
    assert!(matches!(
        env.evaluate_union(
            key(1),
            variant(key(1), "Circle"),
            vec![Box::new(wrong)],
            &mut account().cursor(),
            &describe,
        )
        .unwrap(),
        Outcome::Refused(Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::DeferredResultNotAdmitted
        })
    ));
    assert!(
        matches!(env.evaluate_union(key(1), variant(key(1), "Empty"), vec![], &mut account().cursor(), &describe ).unwrap(),
        Outcome::Completed(value) if value.occ() == Integer::one())
    );
}

#[trace("FR-113-AC-19", "FR-113-AC-20")]
#[test]
fn cursor_constructor_admits_nested_membership_at_reached_boundaries() {
    use filament_exact::accounting_v2::{AdmissionResult, EventKind, PreflightStop};
    use filament_exact::{Cancel, CancelCause, LimitKind, Outcome};
    use filament_semantic_value::accounting::GrantStop;
    use filament_semantic_value::declaration::{
        CompositeCheckpoint, CompositeEvaluationError, StructuralCheckpoint, StructuralVisit,
    };
    use std::cell::RefCell;

    let leaf_key = key(70);
    let tuple_key = key(71);
    let leaf_type = ValueType::Composite(leaf_key.clone());
    let env = TypeEnvironment::new(
        [
            CompositeDeclaration::new(leaf_key.clone(), "Leaf", CompositeShape::Record(vec![])),
            CompositeDeclaration::new(
                tuple_key.clone(),
                "Holder",
                CompositeShape::Tuple(vec![ValueType::option(leaf_type.clone())]),
            ),
        ],
        [],
    )
    .unwrap();
    let leaf = env.record(leaf_key, vec![]).unwrap();
    let value = OptionValue::from_admitted(leaf_type, Some(leaf));
    // The slot (one W) covers the outer Option's root visit. The retained
    // payload type comparison, the actual nested Composite occurrence and
    // its conformance descriptor query are the next three visits.
    let expected = [
        StructuralVisit::TypeLink,
        StructuralVisit::ValueOccurrence,
        StructuralVisit::DescriptorQuery,
    ];
    let reached = RefCell::new(Vec::new());
    let describe = |checkpoint, ordinal| {
        if let CompositeCheckpoint::Membership {
            slot: 0,
            checkpoint: StructuralCheckpoint::Visit { index, kind },
        } = checkpoint
        {
            reached.borrow_mut().push((index, kind));
        }
        common::construction_event(ordinal)
    };
    let mut exact = common::construction_account(4, 3);
    let complete = env
        .evaluate_tuple(
            tuple_key.clone(),
            vec![Box::new(|_| Ok(Outcome::Completed(value.clone())))],
            &mut exact.cursor(),
            &describe,
        )
        .unwrap();
    assert!(matches!(complete, Outcome::Completed(value) if value.occ() == Integer::from(3_u64)));
    assert_eq!(
        *reached.borrow(),
        vec![(0, expected[0]), (1, expected[1]), (2, expected[2])]
    );
    assert_eq!(
        exact.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(4)
    );
    assert_eq!(
        exact.cursor().snapshot().consumed(LimitKind::ResultUnits),
        Some(3)
    );

    reached.borrow_mut().clear();
    let mut short = common::construction_account(3, 3);
    let denied = env.evaluate_tuple(
        tuple_key.clone(),
        vec![Box::new(|_| Ok(Outcome::Completed(value.clone())))],
        &mut short.cursor(),
        &describe,
    );
    assert!(
        matches!(denied, Err(CompositeEvaluationError::Accounting(GrantStop::Commit {
        result: AdmissionResult::Denied(denial), ..
    })) if denial.event.kind == EventKind::Lookup && denial.event.stream_ordinal == 3)
    );
    assert_eq!(
        *reached.borrow(),
        vec![(0, expected[0]), (1, expected[1]), (2, expected[2])]
    );
    assert_eq!(
        short.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(3)
    );
    assert_eq!(
        short.cursor().snapshot().consumed(LimitKind::ResultUnits),
        Some(0)
    );

    // Cancel while resolving the next nested event, after the slot and
    // type-link grants. The cursor must report the previous grant's fixed
    // pending continuation and skip the descriptor query and retention.
    reached.borrow_mut().clear();
    let cancel = Cancel::new();
    let mut cancelled = common::construction_account(4, 3).with_cancel(cancel.clone());
    let describe_cancel = |checkpoint, ordinal| {
        if let CompositeCheckpoint::Membership {
            checkpoint: StructuralCheckpoint::Visit { index: 1, .. },
            ..
        } = checkpoint
        {
            cancel.cancel(CancelCause::Requested);
        }
        describe(checkpoint, ordinal)
    };
    let stop = env.evaluate_tuple(
        tuple_key,
        vec![Box::new(|_| Ok(Outcome::Completed(value.clone())))],
        &mut cancelled.cursor(),
        &describe_cancel,
    );
    assert!(
        matches!(stop, Err(CompositeEvaluationError::Accounting(GrantStop::Preflight {
        stop: PreflightStop::Cancelled(record), pending, ..
    })) if record.cause == CancelCause::Requested && pending.stream_ordinal == 2)
    );
    assert_eq!(*reached.borrow(), vec![(0, expected[0]), (1, expected[1])]);
    assert_eq!(
        cancelled.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(2)
    );
    assert_eq!(
        cancelled
            .cursor()
            .snapshot()
            .consumed(LimitKind::ResultUnits),
        Some(0)
    );
}

#[trace("FR-113-AC-19")]
#[test]
fn omitted_record_slots_spend_no_work_and_preobserved_cancel_wins_over_input_refusal() {
    use filament_exact::accounting_v2::PreflightStop;
    use filament_exact::{Cancel, CancelCause, LimitKind, Outcome};
    use filament_semantic_value::accounting::GrantStop;
    use filament_semantic_value::declaration::{CompositeEvaluationError, FieldExpression};

    let record = key(72);
    let env = TypeEnvironment::new(
        [CompositeDeclaration::new(
            record.clone(),
            "OptionalRecord",
            CompositeShape::Record(
                (0..300)
                    .map(|index| {
                        FieldDeclaration::new(
                            format!("f{index}"),
                            ValueType::Boolean,
                            Presence::Optional,
                        )
                    })
                    .collect(),
            ),
        )],
        [],
    )
    .unwrap();
    let describe = |_, ordinal| common::construction_event(ordinal);
    let mut account = common::construction_account(0, 1);
    let result = env
        .evaluate_record(record.clone(), vec![], &mut account.cursor(), &describe)
        .unwrap();
    assert!(
        matches!(result, Outcome::Completed(Value::Composite(value)) if value.slots().len() == 300 && value.slots().iter().all(|slot| matches!(slot, FieldValue::Absent)))
    );
    assert_eq!(
        account.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );
    assert_eq!(
        account.cursor().snapshot().consumed(LimitKind::ResultUnits),
        Some(1)
    );

    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut cancelled = common::construction_account(0, 1).with_cancel(cancel);
    let stopped = env.evaluate_record(
        record,
        vec![("unknown", FieldExpression::Null)],
        &mut cancelled.cursor(),
        &describe,
    );
    assert!(
        matches!(stopped, Err(CompositeEvaluationError::Accounting(GrantStop::Preflight {
        stop: PreflightStop::Cancelled(record), ..
    })) if record.cause == CancelCause::Requested)
    );
    assert_eq!(
        cancelled.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );
    assert_eq!(
        cancelled
            .cursor()
            .snapshot()
            .consumed(LimitKind::ResultUnits),
        Some(0)
    );
}
