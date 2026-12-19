// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-133 data parts after checked-package lowering removes Clock members.
//! The caller retains clock places and maps source tuple ordinals to data indices.
//! Round trips here use value accessors and checked constructors; FSL owns wire conversion.

mod common;

/// The refusal of a construction that must not have stopped.
trait Refusal {
    fn refusal(self) -> filament_semantic_value::declaration::ConstructionRefusal;
}

impl Refusal for filament_semantic_value::declaration::ConstructionError {
    fn refusal(self) -> filament_semantic_value::declaration::ConstructionRefusal {
        match self {
            Self::Refused(refusal) => refusal,
            Self::Stopped(stop) => panic!("expected a refusal, the construction stopped: {stop:?}"),
        }
    }
}

use filament_exact::{
    FieldValue, Integer, NodeKey, Outcome, Presence, UnionMember, Value, ValueType,
};
use filament_semantic_value::declaration::{
    Component, CompositeDeclaration, CompositeShape, ConstructionCause, EqualityOperand,
    EqualityOperator, FieldDeclaration, TypeEnvironment, UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use ix_trace_rs::trace;

fn integer(n: i64) -> Value {
    Value::Integer(Integer::from(n))
}

fn environment() -> TypeEnvironment {
    let phase = common::node(4);
    let member = |name: &str| {
        UnionMemberDeclaration::from_verified(
            UnionMember::construct(
                phase.clone(),
                name.into(),
                &common::bounds(),
                &common::storage(),
            )
            .unwrap(),
            vec![],
        )
    };
    TypeEnvironment::bounded(
        [
            CompositeDeclaration::new(
                common::node(1),
                "Slot",
                CompositeShape::Tuple(vec![ValueType::Integer]),
            ),
            CompositeDeclaration::new(
                common::node(2),
                "Trio",
                CompositeShape::Tuple(vec![ValueType::Integer, ValueType::Boolean]),
            ),
            CompositeDeclaration::new(common::node(3), "Ticks", CompositeShape::Tuple(vec![])),
            CompositeDeclaration::new(
                phase.clone(),
                "Phase",
                CompositeShape::Union(vec![member("Armed"), member("Idle")]),
            ),
            CompositeDeclaration::new(
                common::node(5),
                "Timer",
                CompositeShape::Record(vec![FieldDeclaration::new(
                    "n",
                    ValueType::Integer,
                    Presence::Required,
                )]),
            ),
        ],
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap()
}

fn assert_equal(
    environment: &TypeEnvironment,
    key: NodeKey,
    left: &Value,
    right: &Value,
    expected: bool,
) {
    let operand = || EqualityOperand::typed(ValueType::Composite(key.clone()));
    let equality = environment
        .check_equality(
            EqualityOperator::Equal,
            operand(),
            operand(),
            &EnumMemberIndex::default(),
            &common::bounds(),
            &common::storage(),
        )
        .unwrap();
    assert_eq!(
        equality.evaluate(
            environment,
            left,
            right,
            &common::bounds(),
            &common::storage()
        ),
        Outcome::Completed(expected)
    );
}

/// The Clock-payload case stays a distinct, empty-payload union member.
/// Trace: FR-133-AC-1, FR-133-AC-2
#[trace("TC-930", "FR-133-AC-1", "FR-133-AC-2")]
#[test]
fn clock_union_data_shape_round_trips_without_a_payload_placeholder() {
    let environment = environment();
    let key = common::node(4);
    let mut values = Vec::new();
    for (expected_position, name) in ["Armed", "Idle"].into_iter().enumerate() {
        let (position, member) = environment
            .union_member_named(&key, name, &common::bounds(), &common::storage())
            .unwrap()
            .unwrap();
        assert_eq!(position, expected_position);
        assert!(member.positions().is_empty());
        let binding = member.member().unwrap();
        let value = environment
            .union(
                key.clone(),
                binding.variant().clone(),
                vec![],
                &common::bounds(),
                &common::storage(),
            )
            .unwrap();
        let Value::Union(carrier) = &value else {
            panic!("a Clock case retains the union carrier");
        };
        assert_eq!(carrier.declaration(), &key);
        assert_eq!(carrier.member(), binding);
        assert_eq!(carrier.member().identifier(), name);
        assert!(carrier.payload().is_empty());
        assert_eq!(
            value.occ(&common::bounds(), &common::storage()).unwrap(),
            Integer::one()
        );
        let rebuilt = environment
            .union(
                carrier.declaration().clone(),
                carrier.variant().clone(),
                Vec::new(),
                &common::bounds(),
                &common::storage(),
            )
            .unwrap();
        assert!(environment
            .admits(
                &ValueType::Composite(key.clone()),
                &rebuilt,
                &common::bounds(),
                &common::storage()
            )
            .unwrap());
        assert_equal(&environment, key.clone(), &value, &rebuilt, true);
        values.push(value);
    }
    let [armed, idle] = values.as_slice() else {
        panic!("both union cases must be constructed");
    };
    assert_equal(&environment, key.clone(), armed, idle, false);
    let (Value::Union(armed), Value::Union(idle)) = (armed, idle) else {
        panic!("both cases retain union carriers");
    };
    assert_ne!(armed.member(), idle.member());
    let refusal = environment
        .union(
            key,
            armed.variant().clone(),
            vec![Value::Boolean(false)],
            &common::bounds(),
            &common::storage(),
        )
        .unwrap_err()
        .refusal();
    assert_eq!(refusal.component, Component::Value);
    assert_eq!(
        refusal.cause,
        ConstructionCause::WrongArity {
            declared: 0,
            supplied: 1
        }
    );
}

/// Clock ordinals have no slot; data positions retain their relative order.
/// Trace: FR-133-AC-1, FR-133-AC-2
#[trace("TC-930", "FR-133-AC-1", "FR-133-AC-2")]
#[test]
fn clock_tuple_data_shape_round_trips_only_its_ordered_data_slots() {
    let environment = environment();
    // Source Slot=(Clock,Integer), Trio=(Integer,Clock,Boolean), Ticks=(Clock).
    // Lowering supplies only data positions, in source-ordinal order.
    type Case = (u64, fn() -> Vec<Value>);
    let cases: [Case; 3] = [
        (1, || vec![integer(7)]),
        (2, || vec![integer(4), Value::Boolean(true)]),
        (3, Vec::new),
    ];
    for (n, positions) in cases {
        let key = common::node(n);
        let value = environment
            .tuple(
                key.clone(),
                positions(),
                &common::bounds(),
                &common::storage(),
            )
            .unwrap();
        let Value::Composite(carrier) = &value else {
            panic!("a data tuple retains the composite carrier");
        };
        assert_eq!(carrier.declaration(), &key);
        assert_eq!(carrier.slots().len(), positions().len());
        for (slot, expected) in carrier.slots().iter().zip(&positions()) {
            match (slot, expected) {
                (FieldValue::Present(Value::Integer(actual)), Value::Integer(expected)) => {
                    assert_eq!(actual, expected)
                }
                (FieldValue::Present(Value::Boolean(actual)), Value::Boolean(expected)) => {
                    assert_eq!(actual, expected)
                }
                _ => panic!("data positions retain their kinds and supplied values"),
            }
        }
        let extracted = positions();
        let rebuilt = environment
            .tuple(
                carrier.declaration().clone(),
                extracted,
                &common::bounds(),
                &common::storage(),
            )
            .unwrap();
        assert!(environment
            .admits(
                &ValueType::Composite(key.clone()),
                &rebuilt,
                &common::bounds(),
                &common::storage()
            )
            .unwrap());
        assert_equal(&environment, key, &value, &rebuilt, true);
    }
    for (key, supplied, declared) in [
        (common::node(1), vec![Value::Boolean(false), integer(7)], 1),
        (
            common::node(2),
            vec![integer(4), Value::Boolean(false), Value::Boolean(true)],
            2,
        ),
    ] {
        let supplied_len = supplied.len();
        let refusal = environment
            .tuple(key, supplied, &common::bounds(), &common::storage())
            .unwrap_err()
            .refusal();
        assert_eq!(refusal.component, Component::Value);
        assert_eq!(
            refusal.cause,
            ConstructionCause::WrongArity {
                declared,
                supplied: supplied_len
            }
        );
    }
    let refusal = environment
        .tuple(
            common::node(2),
            vec![Value::Boolean(true), integer(4)],
            &common::bounds(),
            &common::storage(),
        )
        .unwrap_err()
        .refusal();
    assert_eq!(refusal.component, Component::Position(0));
    assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
}

/// A clock field contributes neither a value nor an absent placeholder.
/// Trace: FR-133-AC-1, FR-133-AC-2
#[trace("TC-930", "FR-133-AC-1", "FR-133-AC-2")]
#[test]
fn clock_record_data_shape_round_trips_only_its_named_data_field() {
    let environment = environment();
    let key = common::node(5);
    let fields = || vec![("n", FieldValue::Present(integer(3)))];
    let value = environment
        .record(key.clone(), fields(), &common::bounds(), &common::storage())
        .unwrap();
    let Value::Composite(carrier) = &value else {
        panic!("a data record retains the composite carrier");
    };
    assert_eq!(carrier.declaration(), &key);
    let [FieldValue::Present(Value::Integer(n))] = carrier.slots() else {
        panic!("Timer retains only its data field n");
    };
    assert_eq!(n, &Integer::from(3_i64));
    let CompositeShape::Record(declared) = environment
        .composite(&key, &common::bounds(), &common::storage())
        .unwrap()
        .unwrap()
        .shape()
    else {
        panic!("Timer remains a record");
    };
    assert_eq!(declared[0].name(), "n");
    let rebuilt = environment
        .record(
            key.clone(),
            vec![(declared[0].name(), FieldValue::Present(integer(3)))],
            &common::bounds(),
            &common::storage(),
        )
        .unwrap();
    assert!(environment
        .admits(
            &ValueType::Composite(key.clone()),
            &rebuilt,
            &common::bounds(),
            &common::storage()
        )
        .unwrap());
    assert_equal(&environment, key.clone(), &value, &rebuilt, true);
    let refusal = environment
        .record(
            key,
            vec![
                ("x", FieldValue::Present(integer(0))),
                ("n", FieldValue::Present(integer(3))),
            ],
            &common::bounds(),
            &common::storage(),
        )
        .unwrap_err()
        .refusal();
    assert_eq!(refusal.component, Component::Field("x".into()));
    assert_eq!(refusal.cause, ConstructionCause::UndeclaredField);
}
