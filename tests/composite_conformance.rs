// SPDX-License-Identifier: AGPL-3.0-or-later
//! Composite and object conformance of values inside containers, record and
//! tuple construction, equality operands and the cancellable lookups, through
//! the public entries only.
#![allow(
    clippy::err_expect,
    reason = "the admitted environments are not Debug, so expect_err does not apply"
)]

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    Cancel, CancelCause, CheckedInvariantCause, CollectionKind, CollectionType, EffectiveId,
    FieldValue, NodeKey, Outcome, Refusal, SemanticStop, Stop, Value, ValueType,
};
use filament_semantic_value::declaration::{
    operand_value, Component, CompositeDeclaration, CompositeShape, ConstructionCause,
    EqualityCheckError, EqualityOperand, EqualityOperator, FieldDeclaration, FieldExpression,
    ObjectTypeDeclaration, TypeEnvironment,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::quantity::{UnitScope, UnitTable};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn key(n: u64) -> NodeKey {
    common::node(n)
}

/// The chain `P <- M <- C` (so `C` is a grandchild of `P`), the unrelated `U`
/// (each a record with one `label` field), a record and a tuple holding `P`
/// members, and a parent/child object-type pair beside a stranger.
struct Fixture {
    types: TypeEnvironment,
    p: NodeKey,
    m: NodeKey,
    c: NodeKey,
    u: NodeKey,
    holder_record: NodeKey,
    holder_tuple: NodeKey,
    parent_object: filament_exact::EffectiveId,
    child_object: filament_exact::EffectiveId,
    stranger_object: filament_exact::EffectiveId,
}

fn fixture() -> Fixture {
    let [p, m, c, u, holder_record, holder_tuple] = [41, 42, 43, 44, 51, 52].map(key);
    let [parent_object, child_object, stranger_object] = [71, 72, 73].map(common::effective);
    let record = |key: NodeKey, name: &str, supertypes: Vec<NodeKey>| {
        CompositeDeclaration::new(
            key,
            name,
            CompositeShape::Record(vec![FieldDeclaration::new(
                "label",
                ValueType::String,
                filament_exact::Presence::Required,
            )]),
        )
        .with_supertypes(supertypes)
    };
    let object = |key, name: &str, supertypes| {
        ObjectTypeDeclaration::new(key, name, vec![]).with_supertypes(supertypes)
    };
    let types = environment::environment(
        [
            record(p.clone(), "P", vec![]),
            record(m.clone(), "M", vec![p.clone()]),
            record(c.clone(), "C", vec![m.clone()]),
            record(u.clone(), "U", vec![]),
            CompositeDeclaration::new(
                holder_record.clone(),
                "HolderRecord",
                CompositeShape::Record(vec![
                    FieldDeclaration::new("member", comp(&p), filament_exact::Presence::Required),
                    FieldDeclaration::new(
                        "maybe",
                        common::option(comp(&p)),
                        filament_exact::Presence::Optional,
                    ),
                ]),
            ),
            CompositeDeclaration::new(
                holder_tuple.clone(),
                "HolderTuple",
                CompositeShape::Tuple(vec![comp(&p)]),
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
    );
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

impl Fixture {
    /// A record of `key` whose `label` slot is `label`, built without the
    /// registry's own construction so it can sit anywhere in the chain.
    fn value(&self, key: &NodeKey, label: &str) -> Value {
        environment::trusted_slots(
            key.clone(),
            vec![FieldValue::Present(Value::String(label.into()))],
        )
    }

    fn admits(&self, expected: &ValueType, value: &Value) -> bool {
        environment::admits(&self.types, expected, value)
    }
}

fn comp(key: &NodeKey) -> ValueType {
    ValueType::Composite(key.clone())
}

fn obj(key: &filament_exact::EffectiveId) -> ValueType {
    ValueType::Reference(key.clone())
}

fn sequence_of(element: ValueType) -> ValueType {
    collection_type(CollectionKind::Sequence, element)
}

fn collection_type(kind: CollectionKind, element: ValueType) -> ValueType {
    common::collection(CollectionType::new(kind, element, None))
}

fn kinds() -> [CollectionKind; 4] {
    [
        CollectionKind::Sequence,
        CollectionKind::Set,
        CollectionKind::Bag,
        CollectionKind::OrderedSet,
    ]
}

fn declaration_of(value: &Value) -> NodeKey {
    let Value::Composite(composite) = value else {
        panic!("expected a composite value");
    };
    composite.declaration().clone()
}

fn some_option(payload_type: ValueType, payload: Value) -> Value {
    environment::trusted_option_of(payload_type, Some(payload))
}

/// A container of `P` holding a conforming descendant is admitted.
#[trace("FR-113-AC-3")]
#[test]
fn container_of_parent_admits_conforming_descendants() {
    let fx = fixture();
    let present = some_option(comp(&fx.p), fx.value(&fx.c, "child"));
    assert!(fx.admits(&common::option(comp(&fx.p)), &present));
    for kind in kinds() {
        let value = environment::collection_of(
            kind,
            comp(&fx.p),
            vec![fx.value(&fx.m, "intermediate"), fx.value(&fx.c, "child")],
        );
        assert!(
            fx.admits(&collection_type(kind, comp(&fx.p)), &value),
            "{kind:?} of P"
        );
    }
    assert!(fx.admits(&comp(&fx.p), &fx.value(&fx.c, "child")));
    assert!(fx.admits(&comp(&fx.m), &fx.value(&fx.c, "child")));
}

/// A nonconforming element or payload, a reversed slot and a retyped
/// container are all refused.
#[trace("FR-113-AC-3")]
#[test]
fn container_of_parent_refuses_nonconforming_contents_and_covariance() {
    let fx = fixture();
    let unrelated = || fx.value(&fx.u, "unrelated");
    let child = || fx.value(&fx.c, "child");
    let plain = || fx.value(&fx.p, "parent");

    let option_of_unrelated = some_option(comp(&fx.p), unrelated());
    assert!(!fx.admits(&common::option(comp(&fx.p)), &option_of_unrelated));
    for kind in kinds() {
        let value = environment::collection_of(kind, comp(&fx.p), vec![unrelated()]);
        assert!(
            !fx.admits(&collection_type(kind, comp(&fx.p)), &value),
            "{kind:?} of P holding U"
        );
    }

    for slot in [&fx.c, &fx.m] {
        let held = some_option(comp(slot), plain());
        assert!(!fx.admits(&common::option(comp(slot)), &held));
        for kind in kinds() {
            let value = environment::collection_of(kind, comp(slot), vec![plain()]);
            assert!(
                !fx.admits(&collection_type(kind, comp(slot)), &value),
                "{kind:?} of {slot:?}"
            );
        }
    }

    // No covariance: an `Option<C>` or `Sequence<C>` value at a `P` slot.
    let option_of_child = some_option(comp(&fx.c), child());
    assert!(!fx.admits(&common::option(comp(&fx.p)), &option_of_child));
    let sequence_of_child =
        environment::collection_of(CollectionKind::Sequence, comp(&fx.c), vec![child()]);
    assert!(!fx.admits(&sequence_of(comp(&fx.p)), &sequence_of_child));
    let set_of_child = environment::collection_of(CollectionKind::Set, comp(&fx.p), vec![child()]);
    assert!(!fx.admits(&sequence_of(comp(&fx.p)), &set_of_child));
}

/// Nesting goes as deep as the value does, and one `U` among conforming
/// elements refuses the whole value.
#[trace("FR-113-AC-4")]
#[test]
fn nested_option_sequence_option_admits_by_conformance() {
    let fx = fixture();
    let inner = || common::option(comp(&fx.p));
    let declared = common::option(sequence_of(inner()));
    let build = |elements: Vec<Value>| {
        let items = elements
            .into_iter()
            .map(|element| some_option(comp(&fx.p), element))
            .collect();
        some_option(
            sequence_of(inner()),
            environment::collection_of(CollectionKind::Sequence, inner(), items),
        )
    };
    let conforming = build(vec![fx.value(&fx.c, "c"), fx.value(&fx.p, "p")]);
    assert!(fx.admits(&declared, &conforming));
    let mixed = build(vec![
        fx.value(&fx.c, "c"),
        fx.value(&fx.u, "u"),
        fx.value(&fx.m, "m"),
    ]);
    assert!(!fx.admits(&declared, &mixed));
}

fn member_expression(value: Value) -> Vec<(&'static str, FieldExpression<'static>)> {
    vec![(
        "member",
        FieldExpression::Evaluate(environment::deferred(value)),
    )]
}

/// A member that completes to a conforming child is kept; one that completes
/// to an unrelated composite stops with the checked invariant.
#[trace("FR-113-AC-4")]
#[test]
fn evaluate_record_and_tuple_admit_members_by_conformance() {
    let fx = fixture();
    let (bounds, storage) = (common::bounds(), common::storage());
    let not_admitted = Stop::Semantic(SemanticStop::Refused(Refusal::CheckedInvariant {
        cause: CheckedInvariantCause::DeferredResultNotAdmitted,
    }));

    let result = fx
        .types
        .evaluate_record(
            fx.holder_record.clone(),
            member_expression(fx.value(&fx.c, "child")),
            &bounds,
            &storage,
        )
        .expect("record construction refusals are decided first");
    let Outcome::Completed(Value::Composite(evaluated)) = result else {
        panic!("a conforming child member must complete the record: {result:?}");
    };
    let [FieldValue::Present(member), ..] = evaluated.slots() else {
        panic!("the member slot is present");
    };
    assert_eq!(declaration_of(member), fx.c);

    assert_eq!(
        stopped(
            fx.types
                .evaluate_record(
                    fx.holder_record.clone(),
                    member_expression(fx.value(&fx.u, "unrelated")),
                    &bounds,
                    &storage,
                )
                .expect("record construction refusals are decided first")
        ),
        not_admitted
    );

    let result = fx
        .types
        .evaluate_tuple(
            fx.holder_tuple.clone(),
            vec![environment::deferred(fx.value(&fx.c, "child"))],
            &bounds,
            &storage,
        )
        .expect("tuple arity matches");
    let Outcome::Completed(Value::Composite(evaluated)) = result else {
        panic!("a conforming child position must complete the tuple: {result:?}");
    };
    let [FieldValue::Present(position)] = evaluated.slots() else {
        panic!("the position is present");
    };
    assert_eq!(declaration_of(position), fx.c);

    assert_eq!(
        stopped(
            fx.types
                .evaluate_tuple(
                    fx.holder_tuple.clone(),
                    vec![environment::deferred(fx.value(&fx.u, "unrelated"))],
                    &bounds,
                    &storage,
                )
                .expect("tuple arity matches")
        ),
        not_admitted
    );
}

/// Construction holding a `U` where a `P` is declared refuses with
/// `TypeMismatch` naming the field or position, at the top level and inside
/// an `Option`.
#[trace("FR-113-AC-4")]
#[test]
fn construction_refuses_nonconforming_member_naming_the_component() {
    let fx = fixture();

    let refusal = environment::refusal(environment::construct_record(
        &fx.types,
        fx.holder_record.clone(),
        vec![("member", FieldValue::Present(fx.value(&fx.u, "unrelated")))],
    ));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
    assert_eq!(refusal.component, Component::Field("member".into()));

    let nested = some_option(comp(&fx.p), fx.value(&fx.u, "unrelated"));
    let refusal = environment::refusal(environment::construct_record(
        &fx.types,
        fx.holder_record.clone(),
        vec![
            ("member", FieldValue::Present(fx.value(&fx.c, "child"))),
            ("maybe", FieldValue::Present(nested)),
        ],
    ));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
    assert_eq!(refusal.component, Component::Field("maybe".into()));

    let kept = some_option(comp(&fx.p), fx.value(&fx.c, "child"));
    environment::construct_record(
        &fx.types,
        fx.holder_record.clone(),
        vec![
            ("member", FieldValue::Present(fx.value(&fx.c, "child"))),
            ("maybe", FieldValue::Present(kept)),
        ],
    )
    .expect("conforming members construct");

    let refusal = environment::refusal(environment::construct_tuple(
        &fx.types,
        fx.holder_tuple.clone(),
        vec![fx.value(&fx.u, "unrelated")],
    ));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
    assert_eq!(refusal.component, Component::Position(0));
}

fn operand_result<T>(
    fx: &Fixture,
    source: ValueType,
    value: &Value,
    read: impl FnOnce(&Value) -> T,
) -> Result<T, Stop> {
    let units = UnitTable::default();
    operand_value(
        &fx.types,
        &EqualityOperand::typed(source),
        value,
        &UnitScope::new(&units),
        &common::bounds(),
        &common::storage(),
    )
    .map(|operand| read(operand.as_value()))
}

fn not_admitted_source() -> Stop {
    Stop::Semantic(SemanticStop::Refused(Refusal::CheckedInvariant {
        cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
    }))
}

/// A composite equality operand is checked by conformance, directly and
/// through an `Option` payload or collection element, and keeps its key.
#[trace("FR-113-AC-5")]
#[test]
fn operand_value_checks_composite_operands_by_conformance() {
    let fx = fixture();

    for key in [&fx.c, &fx.m] {
        let admitted = operand_result(&fx, comp(&fx.p), &fx.value(key, "held"), declaration_of)
            .expect("conforming operand admits");
        assert_eq!(admitted, *key);
    }

    let wrapped = some_option(comp(&fx.p), fx.value(&fx.c, "child"));
    let admitted = operand_result(&fx, common::option(comp(&fx.p)), &wrapped, |value| {
        matches!(value, Value::Option(_))
    })
    .expect("Option<P> holding C admits");
    assert!(admitted);
    let sequence = environment::collection_of(
        CollectionKind::Sequence,
        comp(&fx.p),
        vec![fx.value(&fx.c, "child")],
    );
    operand_result(&fx, sequence_of(comp(&fx.p)), &sequence, |_| ())
        .expect("Sequence<P> holding C admits");

    let cases = [
        (comp(&fx.p), fx.value(&fx.u, "u")),
        (comp(&fx.c), fx.value(&fx.p, "p")),
        (
            common::option(comp(&fx.p)),
            some_option(comp(&fx.p), fx.value(&fx.u, "u")),
        ),
        (
            sequence_of(comp(&fx.p)),
            environment::collection_of(
                CollectionKind::Sequence,
                comp(&fx.p),
                vec![fx.value(&fx.u, "u")],
            ),
        ),
    ];
    for (source, value) in cases {
        assert_eq!(
            operand_result(&fx, source, &value, |_| ()),
            Err(not_admitted_source())
        );
    }
}

fn reference(object_type: &EffectiveId) -> Value {
    Value::Reference(common::object_reference(
        common::universe(74),
        object_type.clone(),
        common::object_id("object"),
    ))
}

/// A `Reference<T>` operand is checked by kind only.
#[trace("FR-113-AC-5")]
#[test]
fn operand_value_checks_reference_operand_by_kind_only() {
    let fx = fixture();
    let declared = common::effective(61);
    let admitted = operand_result(
        &fx,
        obj(&declared),
        &reference(&common::effective(62)),
        |value| matches!(value, Value::Reference(_)),
    )
    .expect("a reference operand is admitted by kind");
    assert!(admitted);
    assert_eq!(
        operand_result(&fx, obj(&declared), &Value::Boolean(true), |_| ()),
        Err(not_admitted_source())
    );
}

/// A `Reference<T>` inside an `Option` or collection is admitted by the
/// conformance of its object type, not by the recorded type alone.
#[trace("FR-113-AC-7")]
#[test]
fn reference_inside_container_is_admitted_by_object_type_conformance() {
    let fx = fixture();
    let option_type = || common::option(obj(&fx.parent_object));
    for object_type in [&fx.child_object, &fx.parent_object] {
        let held = some_option(obj(&fx.parent_object), reference(object_type));
        assert!(fx.admits(&option_type(), &held), "{object_type:?}");
    }
    // An unrelated object type and a supertype at a child slot are refused,
    // although the recorded payload type alone would admit them.
    let stranger = some_option(obj(&fx.parent_object), reference(&fx.stranger_object));
    assert!(!fx.admits(&option_type(), &stranger));
    let reversed = some_option(obj(&fx.child_object), reference(&fx.parent_object));
    assert!(!fx.admits(&common::option(obj(&fx.child_object)), &reversed));
    let declared = sequence_of(obj(&fx.parent_object));
    let conforming = environment::collection_of(
        CollectionKind::Sequence,
        obj(&fx.parent_object),
        vec![reference(&fx.child_object)],
    );
    assert!(fx.admits(&declared, &conforming));
    let unrelated = environment::collection_of(
        CollectionKind::Sequence,
        obj(&fx.parent_object),
        vec![reference(&fx.child_object), reference(&fx.stranger_object)],
    );
    assert!(!fx.admits(&declared, &unrelated));
}

/// `Set<P>` and `Bag<P>` holding a `C` and a `P` of equal shared fields have
/// two elements and are admitted.
#[trace("FR-113-AC-6")]
#[test]
fn set_and_bag_of_parent_keep_equal_field_child_and_parent_distinct() {
    let fx = fixture();
    for kind in [CollectionKind::Set, CollectionKind::Bag] {
        let formed = environment::collection_of(
            kind,
            comp(&fx.p),
            vec![fx.value(&fx.c, "same"), fx.value(&fx.p, "same")],
        );
        let Value::Collection(held) = &formed else {
            panic!("collection value");
        };
        assert_eq!(held.elements().len(), 2, "{kind:?} keeps both");
        assert!(fx.admits(&collection_type(kind, comp(&fx.p)), &formed));
    }
}
fn cancelled(cause: CancelCause) -> filament_exact::Bounds {
    let cancel = Cancel::new();
    cancel.cancel(cause);
    common::bounds_with(&cancel)
}

/// The composite and conformance lookups stop at a cancelled handle with its
/// recorded cause before comparing any key, and answer normally otherwise.
#[trace("FR-113-AC-9", "FR-113-AC-10", "FR-113-AC-11", "FR-113-AC-12")]
#[test]
fn composite_and_conformance_lookups_stop_on_cancellation_and_keep_their_results() {
    let fx = fixture();
    let storage = common::storage();
    let bounds = common::bounds();
    assert_eq!(
        fx.types
            .composite(&fx.c, &bounds, &storage)
            .unwrap()
            .map(CompositeDeclaration::key),
        Some(fx.c.clone())
    );
    assert!(fx
        .types
        .composite(&key(999), &bounds, &storage)
        .unwrap()
        .is_none());
    assert!(fx
        .types
        .conforms(&fx.child_object, &fx.parent_object, &bounds, &storage)
        .unwrap());
    assert!(!fx
        .types
        .conforms(&fx.parent_object, &fx.child_object, &bounds, &storage)
        .unwrap());
    assert!(fx
        .types
        .conforms(&fx.parent_object, &fx.parent_object, &bounds, &storage)
        .unwrap());
    assert!(fx
        .types
        .composite_conforms(&fx.c, &fx.p, &bounds, &storage)
        .unwrap());
    assert!(!fx
        .types
        .composite_conforms(&fx.p, &fx.c, &bounds, &storage)
        .unwrap());

    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let stop = Stop::Cancelled { cause };
        let bounds = cancelled(cause);
        assert_eq!(
            fx.types.composite(&fx.c, &bounds, &storage).unwrap_err(),
            stop
        );
        assert_eq!(
            fx.types
                .conforms(&fx.parent_object, &fx.parent_object, &bounds, &storage)
                .unwrap_err(),
            stop,
            "the reflexive query polls too"
        );
        assert_eq!(
            fx.types
                .conforms(&fx.child_object, &fx.parent_object, &bounds, &storage)
                .unwrap_err(),
            stop
        );
        assert_eq!(
            fx.types
                .composite_conforms(&fx.c, &fx.p, &bounds, &storage)
                .unwrap_err(),
            stop
        );
    }
}

/// The caller borrows the original identities for the declaration lookup and
/// the conformance test, and neither is cloned by the query.
#[trace("FR-113-AC-17")]
#[test]
fn borrowed_identities_locate_the_declaration_and_test_conformance() {
    let fx = fixture();
    let (bounds, storage) = (common::bounds(), common::storage());
    let child = fx
        .types
        .object_type_ref(&fx.child_object)
        .expect("the child object type is admitted");
    let parent = fx
        .types
        .object_type_ref(&fx.parent_object)
        .expect("the parent object type is admitted");
    assert!(fx
        .types
        .conforms(child.key_ref(), parent.key_ref(), &bounds, &storage)
        .unwrap());
}

/// An equality check observes cancellation while it walks the operand types.
#[trace("FR-137-AC-5")]
#[test]
fn check_equality_stops_in_the_type_walk_on_a_cancelled_handle() {
    let fx = fixture();
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let result = fx.types.check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(comp(&fx.p)),
            EqualityOperand::typed(comp(&fx.p)),
            &EnumMemberIndex::default(),
            &cancelled(cause),
            &common::storage(),
        );
        assert!(
            matches!(result, Err(EqualityCheckError::Stopped(Stop::Cancelled { cause: seen })) if seen == cause),
            "{result:?}"
        );
    }
}

fn stopped(outcome: Outcome<Value>) -> Stop {
    match outcome {
        Outcome::Stopped(stop) => stop,
        other => panic!("the construction stops: {other:?}"),
    }
}

fn composite_with(key_n: u64, supers: &[u64]) -> CompositeDeclaration {
    CompositeDeclaration::new(
        key(key_n),
        format!("C{key_n}"),
        CompositeShape::Tuple(vec![ValueType::Boolean]),
    )
    .with_supertypes(supers.iter().map(|n| key(*n)).collect())
}

fn admit_composites(
    composites: Vec<CompositeDeclaration>,
    ancestor_steps: u64,
) -> Result<TypeEnvironment, filament_semantic_value::declaration::EnvironmentError> {
    TypeEnvironment::bounded(
        composites,
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits { ancestor_steps },
        &common::bounds(),
        &common::storage(),
    )
}

/// A missing composite supertype and a supertype cycle are refused with their
/// typed causes; a chain longer than `ancestor_steps` stops at the typed limit
/// and returns no environment.
#[trace("TC-912", "FR-113-AC-2")]
#[test]
fn composite_supertypes_refuse_missing_and_cyclic_and_stop_at_the_ancestor_limit() {
    use filament_semantic_value::declaration::{
        DeclarationCause, EnvironmentError, EnvironmentFailure, EnvironmentLimitKind,
    };
    let cause = |error: EnvironmentError| match error {
        EnvironmentError::Failure(EnvironmentFailure::Refused(invalid)) => invalid.cause,
        other => panic!("a declaration refusal: {other:?}"),
    };
    assert_eq!(
        cause(
            admit_composites(vec![composite_with(1, &[9])], 100)
                .err()
                .expect("missing")
        ),
        DeclarationCause::UnknownDeclaration(key(9))
    );
    assert!(matches!(
        cause(
            admit_composites(vec![composite_with(1, &[2]), composite_with(2, &[1])], 100)
                .err()
                .expect("a cycle")
        ),
        DeclarationCause::CompositeGeneralizationCycle { .. }
    ));

    let chain = |length: u64| -> Vec<CompositeDeclaration> {
        (1..=length)
            .map(|n| {
                let parent = [n + 1];
                composite_with(n, if n < length { &parent[..] } else { &[] })
            })
            .collect()
    };
    assert!(
        admit_composites(chain(4), 3).is_ok(),
        "three edges fit three steps"
    );
    let Err(EnvironmentError::Failure(EnvironmentFailure::Limit(limit))) =
        admit_composites(chain(5), 3)
    else {
        panic!("a four-edge chain exceeds three ancestor steps");
    };
    assert_eq!(limit.kind(), EnvironmentLimitKind::AncestorSteps);
    assert_eq!(limit.configured_bound(), 3);
}
