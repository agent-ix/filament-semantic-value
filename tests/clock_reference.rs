// SPDX-License-Identifier: AGPL-3.0-or-later
//! `ValueType::ClockReference` in declaration admission, equality, supplied
//! membership and object closure, through the public API (TC-932). The kernel
//! owns the type; these tests show this crate adds no rule of its own.
#![cfg(feature = "json-object")]

mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    from_admitted_map, ClockPlaceReference, CollectionKind, CollectionType, FieldValue,
    IllTypedCause, Integer, MapType, ObjectReference, OptionValue, Outcome, Presence, UnionMember,
    UniverseId, Value, ValueType,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, DeclarationCause, EnvironmentError, EnvironmentFailure,
    EqualityOperand, EqualityOperator, FieldDeclaration, ObjectTypeDeclaration, TypeEnvironment,
    TypeEnvironmentLimits, UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::object_closure::ObjectClosure;
use filament_semantic_value::supplied_membership::{
    InvalidMembershipCause, MembershipLocus, MembershipPart, MembershipPathArena,
    SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

const P: &str = r#"["source","a","i","ix://i/calls"]"#;
const S: &str = r#"["source","a","i","ix://i/C"]"#;
const T: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/x",["clock"]]]"#;

fn hex(json: &str) -> String {
    json.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// A canonical `place/v2` text whose key component is the JSON string `k`.
fn place_text(k: &str) -> String {
    format!(
        "place/v2/{}/{}/{}/{}/{}",
        hex(P),
        hex(&format!("\"{k}\"")),
        hex(S),
        hex(T),
        hex("[]")
    )
}

fn clock(universe: UniverseId, k: &str) -> Value {
    Value::ClockReference(
        ClockPlaceReference::new(
            universe,
            &place_text(k),
            &support::bounds(),
            &support::storage(),
        )
        .expect("canonical place id"),
    )
}

fn clock_type() -> ValueType {
    ValueType::ClockReference
}

fn admits(ty: &ValueType, value: &Value) -> bool {
    ty.admits(value, &support::bounds(), &support::storage())
        .expect("fixture admission completes")
}

fn sequence_of_clock() -> ValueType {
    common::collection(CollectionType::new(
        CollectionKind::Sequence,
        clock_type(),
        None,
    ))
}

fn set_of_clock() -> ValueType {
    common::collection(CollectionType::new(CollectionKind::Set, clock_type(), None))
}

fn clock_keyed_map() -> ValueType {
    common::map(
        MapType::new(clock_type(), ValueType::Integer, None)
            .expect("a clock reference is a leaf key"),
    )
}

fn map_of_clock() -> ValueType {
    common::map(MapType::new(ValueType::String, clock_type(), None).expect("leaf key admits"))
}

fn object_reference(key: &str) -> ObjectReference {
    common::object_reference(
        common::universe(1),
        common::effective(1),
        common::object_id(key),
    )
}

fn new_environment(
    composites: impl IntoIterator<Item = CompositeDeclaration>,
    objects: impl IntoIterator<Item = ObjectTypeDeclaration>,
) -> Result<TypeEnvironment, EnvironmentFailure> {
    match TypeEnvironment::bounded(
        composites,
        objects,
        TypeEnvironmentLimits::default(),
        &support::bounds(),
        &support::storage(),
    ) {
        Ok(environment) => Ok(environment),
        Err(EnvironmentError::Failure(failure)) => Err(failure),
        Err(EnvironmentError::Stopped(stop)) => panic!("admission stopped: {stop:?}"),
    }
}

fn declaring_environment() -> Result<TypeEnvironment, EnvironmentFailure> {
    let union = common::node(3);
    let member = UnionMemberDeclaration::from_verified(
        UnionMember::construct(
            union.clone(),
            "Armed".into(),
            &support::bounds(),
            &support::storage(),
        )
        .expect("fixture union member admits"),
        vec![clock_type()],
    );
    new_environment(
        [
            CompositeDeclaration::new(
                common::node(1),
                "Call",
                CompositeShape::Record(vec![
                    FieldDeclaration::new("r", clock_type(), Presence::Required),
                    FieldDeclaration::new("o", common::option(clock_type()), Presence::Required),
                    FieldDeclaration::new("s", sequence_of_clock(), Presence::Required),
                    FieldDeclaration::new("m", map_of_clock(), Presence::Required),
                    FieldDeclaration::new("e", set_of_clock(), Presence::Required),
                    FieldDeclaration::new("k", clock_keyed_map(), Presence::Required),
                ]),
            ),
            CompositeDeclaration::new(
                common::node(2),
                "Pair",
                CompositeShape::Tuple(vec![clock_type()]),
            ),
            CompositeDeclaration::new(union, "Phase", CompositeShape::Union(vec![member])),
        ],
        [ObjectTypeDeclaration::new(
            common::effective(1),
            "Holder",
            vec![FieldDeclaration::new("r", clock_type(), Presence::Required)],
        )],
    )
}

/// Declaring a clock-place reference leaf in every member position admits it
/// and resolves it unchanged.
#[trace("TC-932", "FR-135-AC-1")]
#[test]
fn clock_reference_is_an_admitted_leaf_in_every_declaration_position() {
    let environment = declaring_environment().expect("clock-reference members admit");
    assert_eq!(
        environment
            .runtime_type(&clock_type(), &support::bounds(), &support::storage())
            .expect("clock-reference runtime type check completes"),
        Some(clock_type())
    );
    let optional = common::option(clock_type());
    let runtime = environment
        .runtime_type(&optional, &support::bounds(), &support::storage())
        .expect("option runtime type check completes");
    assert!(
        runtime
            .as_ref()
            .is_some_and(|resolved| resolved == &optional)
    );
    for ty in [
        clock_type(),
        optional,
        sequence_of_clock(),
        map_of_clock(),
        set_of_clock(),
        clock_keyed_map(),
    ] {
        assert!(!environment.contains_ieee(&ty));
    }
}

/// An object-typed `Reference` target that is unknown is refused; a clock
/// reference has no target, so the same position admits it.
#[trace("TC-932", "FR-135-AC-1")]
#[test]
fn clock_reference_names_no_object_type_to_resolve() {
    let refusal = new_environment(
        [],
        [ObjectTypeDeclaration::new(
            common::effective(1),
            "Holder",
            vec![FieldDeclaration::new(
                "r",
                ValueType::Reference(common::effective(2)),
                Presence::Required,
            )],
        )],
    )
    .expect_err("an unknown object type is refused");
    assert!(matches!(refusal, EnvironmentFailure::Refused(_)));
    let EnvironmentFailure::Refused(invalid) = refusal else {
        unreachable!()
    };
    assert!(matches!(invalid.cause, DeclarationCause::Type(_)));
    assert!(declaring_environment().is_ok());
}

type Admission = Result<(), SuppliedAdmissionError<InvalidMembershipCause>>;

fn admit(
    environment: &TypeEnvironment,
    expected: &ValueType,
    value: &Value,
) -> (Admission, MembershipLocus) {
    let mut arena = MembershipPathArena::new().unwrap();
    let root = arena.root(0);
    let at = MembershipLocus {
        path: root,
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(u64::MAX);
    let result = environment.admit_supplied::<InvalidMembershipCause>(
        expected,
        value,
        &mut arena,
        at,
        &mut budget,
        &support::bounds(),
        &support::storage(),
    );
    (result, at)
}

/// Kernel admission and supplied membership accept a clock-place reference
/// only at `ClockReference`, and refuse every other pairing by kind.
#[trace("TC-932", "FR-135-AC-2")]
#[test]
fn membership_admits_clock_references_only_at_the_clock_reference_type() {
    let environment = declaring_environment().unwrap();
    let reference = clock(common::universe(1), "c/d");
    let object = Value::Reference(object_reference("a"));
    let object_type = ValueType::Reference(common::effective(1));

    assert!(admits(&clock_type(), &reference));
    assert!(!admits(&clock_type(), &object));
    assert!(!admits(
        &clock_type(),
        &common::string(place_text("c/d").as_str())
    ));
    assert!(!admits(
        &clock_type(),
        &Value::Integer(Integer::from(1_i64))
    ));
    assert!(!admits(&object_type, &reference));

    assert_eq!(admit(&environment, &clock_type(), &reference).0, Ok(()));
    for refused in [
        object,
        common::string(place_text("c/d").as_str()),
        Value::Integer(Integer::from(1_i64)),
    ] {
        let (result, at) = admit(&environment, &clock_type(), &refused);
        assert_eq!(
            result,
            Err(SuppliedAdmissionError::Invalid {
                cause: InvalidMembershipCause::Kind,
                locus: at,
            })
        );
    }
    let (result, at) = admit(&environment, &object_type, &reference);
    assert_eq!(
        result,
        Err(SuppliedAdmissionError::Invalid {
            cause: InvalidMembershipCause::Kind,
            locus: at,
        })
    );

    let sequence_type = CollectionType::new(CollectionKind::Sequence, clock_type(), None);
    let sequence_values = vec![
        clock(common::universe(1), "c/d"),
        clock(common::universe(1), "c/e"),
    ];
    let (bounds, storage) = (support::bounds(), support::storage());
    let sequence = match filament_exact::construct_collection(
        &sequence_type,
        sequence_values
            .into_iter()
            .map(|value| {
                Box::new(move |_: &filament_exact::Bounds| Outcome::Completed(value))
                    as filament_exact::Deferred<'_>
            })
            .collect(),
        &bounds,
        &storage,
    ) {
        Outcome::Completed(value) => value,
        other => panic!("sequence fixture admits: {other:?}"),
    };
    assert_eq!(
        admit(&environment, &sequence_of_clock(), &sequence).0,
        Ok(())
    );
    let optional = match OptionValue::construct_admitted(
        clock_type(),
        Some(reference),
        &support::bounds(),
        &support::storage(),
    ) {
        Outcome::Completed(value) => value,
        other => panic!("option fixture admits: {other:?}"),
    };
    assert_eq!(
        admit(&environment, &common::option(clock_type()), &optional).0,
        Ok(())
    );
}

fn equality(
    environment: &TypeEnvironment,
    left: ValueType,
    right: ValueType,
) -> Result<
    filament_semantic_value::declaration::CheckedEquality,
    filament_semantic_value::declaration::EqualityCheckError,
> {
    environment.check_equality(
        EqualityOperator::Equal,
        EqualityOperand::typed(left),
        EqualityOperand::typed(right),
        &EnumMemberIndex::default(),
        &support::bounds(),
        &support::storage(),
    )
}

/// The semantic equality path leaves the decision to the kernel: unequal
/// place-id texts are `false`, equal place-id text is `true` across universes,
/// and an object reference is a different type.
#[trace("TC-932", "FR-135-AC-3")]
#[test]
fn equality_follows_the_kernel_decision_for_clock_references() {
    let environment = declaring_environment().unwrap();
    let checked = equality(&environment, clock_type(), clock_type()).expect("same type");
    let evaluate = |left: &Value, right: &Value| {
        checked.evaluate(
            &environment,
            left,
            right,
            &support::bounds(),
            &support::storage(),
        )
    };
    let one = common::universe(1);
    let two = common::universe(2);
    assert_eq!(
        evaluate(&clock(one.clone(), "c/d"), &clock(one.clone(), "c/e")),
        Outcome::Completed(false)
    );
    assert_eq!(
        evaluate(&clock(one.clone(), "c/d"), &clock(one.clone(), "c/d")),
        Outcome::Completed(true)
    );
    assert_eq!(
        evaluate(&clock(one.clone(), "c/d"), &clock(two.clone(), "c/e")),
        Outcome::Completed(false)
    );
    assert_eq!(
        evaluate(&clock(one, "c/d"), &clock(two, "c/d")),
        Outcome::Completed(true)
    );
    let mismatch = equality(
        &environment,
        clock_type(),
        ValueType::Reference(common::effective(1)),
    );
    assert!(matches!(
        mismatch,
        Err(filament_semantic_value::declaration::EqualityCheckError::IllTyped(invalid))
            if invalid.cause == IllTypedCause::TypeMismatch
    ));
}

fn holder_types(attribute: ValueType) -> TypeEnvironment {
    new_environment(
        [],
        [ObjectTypeDeclaration::new(
            common::effective(1),
            "Holder",
            vec![FieldDeclaration::new("r", attribute, Presence::Required)],
        )],
    )
    .expect("one clock-reference-bearing object type admits")
}

fn holder_closure(types: &TypeEnvironment, value: Value) -> ObjectClosure {
    ObjectClosure::new(
        types,
        [(
            object_reference("holder"),
            vec![("r", FieldValue::Present(value))],
        )],
        &[],
        &support::bounds(),
        &support::storage(),
    )
    .expect("a clock-place reference names no object, so nothing dangles")
}

/// A clock-place reference adds no closure edge: the closure of an object
/// holding one admits with no other object and holds exactly that object.
#[trace("TC-932", "FR-135-AC-4")]
#[test]
fn clock_references_add_no_object_closure_edge() {
    let one = common::universe(1);
    let bare = holder_types(clock_type());
    let admitted = holder_closure(&bare, clock(one.clone(), "c/d"));
    assert_eq!(admitted.iter().count(), 1);
    let held = admitted
        .object(&object_reference("holder"))
        .and_then(|attributes| attributes.get("r"));
    assert!(matches!(
        held,
        Some(FieldValue::Present(Value::ClockReference(actual)))
            if actual.text() == place_text("c/d").as_str() && actual.universe() == &common::universe(1)
    ));
    assert!(
        admitted
            .same(
                &holder_closure(&bare, clock(one.clone(), "c/d")),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    assert!(
        !admitted
            .same(
                &holder_closure(&bare, clock(one.clone(), "c/e")),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    // Identity uses place-id text; universe remains readable payload.
    assert!(
        admitted
            .same(
                &holder_closure(&bare, clock(common::universe(2), "c/d")),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );

    let optional = holder_types(common::option(clock_type()));
    let present = |value: Value| match OptionValue::construct_admitted(
        clock_type(),
        Some(value),
        &support::bounds(),
        &support::storage(),
    ) {
        Outcome::Completed(value) => value,
        other => panic!("option fixture admits: {other:?}"),
    };
    let admitted = holder_closure(&optional, present(clock(one.clone(), "c/d")));
    let held = admitted
        .object(&object_reference("holder"))
        .and_then(|attributes| attributes.get("r"));
    assert!(matches!(
        held,
        Some(FieldValue::Present(Value::Option(option)))
            if matches!(
                option.payload(),
                Some(Value::ClockReference(actual))
                    if actual.text() == place_text("c/d").as_str() && actual.universe() == &one
            )
    ));
    assert_eq!(admitted.iter().count(), 1);
    assert!(
        admitted
            .same(
                &holder_closure(&optional, present(clock(one.clone(), "c/d"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    assert!(
        !admitted
            .same(
                &holder_closure(&optional, present(clock(one.clone(), "c/e"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    assert!(
        admitted
            .same(
                &holder_closure(&optional, present(clock(common::universe(2), "c/d"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );

    let mapped = holder_types(map_of_clock());
    let map = |value: Value| {
        from_admitted_map(
            MapType::new(ValueType::String, clock_type(), None).expect("leaf key admits"),
            vec![(common::string("k"), value)],
            &support::bounds(),
            &support::storage(),
        )
        .expect("map entries admit")
    };
    let admitted = holder_closure(&mapped, map(clock(one.clone(), "c/d")));
    let held = admitted
        .object(&object_reference("holder"))
        .and_then(|attributes| attributes.get("r"));
    assert!(matches!(
        held,
        Some(FieldValue::Present(Value::Map(map_value)))
            if matches!(
                map_value.entries(),
                [(_, Value::ClockReference(actual))]
                    if actual.text() == place_text("c/d").as_str() && actual.universe() == &one
            )
    ));
    assert_eq!(admitted.iter().count(), 1);
    assert!(
        admitted
            .same(
                &holder_closure(&mapped, map(clock(one.clone(), "c/d"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    assert!(
        !admitted
            .same(
                &holder_closure(&mapped, map(clock(one.clone(), "c/e"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
    assert!(
        admitted
            .same(
                &holder_closure(&mapped, map(clock(common::universe(2), "c/d"))),
                &support::bounds(),
                &support::storage(),
            )
            .unwrap()
    );
}
