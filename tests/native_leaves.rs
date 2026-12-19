// SPDX-License-Identifier: AGPL-3.0-or-later
//! UUID, Timestamp and String leaves in the type environment: type checking,
//! admission by kind, equality conversion and record declaration.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    admit_text, FieldValue, Integer, Outcome, Presence, TextPayload, TextProfile, TextType,
    Timestamp, Uuid, Value, ValueType,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, EqualityOperand, EqualityOperator, FieldDeclaration,
    TypeEnvironment,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use ix_trace_rs::trace;

fn uuid() -> Value {
    Value::Uuid(
        Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff").expect("canonical UUID"),
    )
}

fn timestamp() -> Value {
    Value::Timestamp(
        Timestamp::from_canonical_text("-1", &common::bounds(), &common::storage())
            .expect("canonical timestamp"),
    )
}

fn text() -> Value {
    let ty = TextType::new(0, 8, TextProfile::Nfc).unwrap();
    match admit_text(
        &TextPayload::construct("abc", None, &common::bounds(), &common::storage()).unwrap(),
        &ty,
        &common::bounds(),
        &common::storage(),
    ) {
        Outcome::Completed(value) => Value::Text(value),
        other => panic!("fixture text must admit: {other:?}"),
    }
}

fn text_type() -> ValueType {
    ValueType::Text(TextType::new(0, 8, TextProfile::Nfc).unwrap())
}

fn empty() -> TypeEnvironment {
    environment::environment([], [])
}

/// `Uuid` and `Timestamp` admit only their own kind and are not IEEE-bearing.
#[trace("TC-910", "FR-111-AC-1")]
#[test]
fn uuid_and_timestamp_admit_only_their_own_kind() {
    let types = empty();
    let (bounds, storage) = (common::bounds(), common::storage());
    for leaf in [ValueType::Uuid, ValueType::Timestamp, ValueType::String] {
        assert_eq!(types.try_check_type(&leaf, &bounds, &storage), Ok(()));
        assert!(!types.contains_ieee(&leaf));
    }
    assert!(environment::admits(&types, &ValueType::Uuid, &uuid()));
    assert!(environment::admits(
        &types,
        &ValueType::Timestamp,
        &timestamp()
    ));
    assert!(!environment::admits(&types, &ValueType::Uuid, &timestamp()));
    assert!(!environment::admits(&types, &ValueType::Timestamp, &uuid()));
    for crossed in [Value::Integer(Integer::one()), Value::Boolean(true)] {
        assert!(!environment::admits(&types, &ValueType::Uuid, &crossed));
        assert!(!environment::admits(
            &types,
            &ValueType::Timestamp,
            &crossed
        ));
    }
}

fn convertible(source: ValueType, target: ValueType) -> bool {
    empty()
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::converted(source, target),
            EqualityOperand::typed(ValueType::Uuid),
            &EnumMemberIndex::default(),
            &common::bounds(),
            &common::storage(),
        )
        .is_ok()
}

/// A bounded integer source does not convert to either native target.
#[trace("TC-910", "FR-111-AC-1")]
#[test]
fn a_bounded_integer_does_not_convert_to_a_native_leaf() {
    let bounded = || ValueType::Int(environment::interval(Integer::zero(), Integer::from(9_i64)));
    assert!(!convertible(bounded(), ValueType::Uuid));
    assert!(!convertible(bounded(), ValueType::Timestamp));
    assert!(convertible(ValueType::Uuid, ValueType::Uuid));
}

/// `String` admits only a `String`; `Text` and the crossed pairs refuse, and a
/// record with a required `String` member declares, constructs and admits.
#[trace("FR-112-AC-1", "FR-112-AC-2")]
#[test]
fn string_admits_only_a_string_and_a_string_member_constructs() {
    let types = empty();
    assert!(environment::admits(
        &types,
        &ValueType::String,
        &Value::String("plain".into())
    ));
    assert!(!environment::admits(&types, &ValueType::String, &text()));
    assert!(!environment::admits(
        &types,
        &text_type(),
        &Value::String("plain".into())
    ));
    assert!(!environment::admits(&types, &ValueType::String, &uuid()));

    let key = common::node(7);
    let record = environment::environment(
        [CompositeDeclaration::new(
            key.clone(),
            "Named",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "name",
                ValueType::String,
                Presence::Required,
            )]),
        )],
        [],
    );
    let value = environment::construct_record(
        &record,
        key.clone(),
        vec![("name", FieldValue::Present(Value::String("ada".into())))],
    )
    .expect("a matching String member constructs");
    let Value::Composite(composite) = &value else {
        panic!("a record value");
    };
    assert!(matches!(
        composite.slots(),
        [FieldValue::Present(Value::String(name))] if &**name == "ada"
    ));
    assert!(environment::admits(
        &record,
        &ValueType::Composite(key),
        &value
    ));
}
