// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounds, storage and type-environment fixtures for the value and equality tests.
#![allow(
    dead_code,
    reason = "each test uses a subset of the shared environment fixtures"
)]

use filament_exact::{Bounds, Cancel, Integer, Rational, StorageBudget, StorageClass, ValueLimits};
use filament_semantic_value::declaration::{
    CompositeDeclaration, EnvironmentError, ObjectTypeDeclaration, TypeEnvironment,
    TypeEnvironmentLimits,
};

/// Limits generous enough that no ordinary fixture reaches one.
pub fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 1 << 16,
        decimal_digits: 1 << 16,
        scale_expansion: 1 << 16,
        text_input_bytes: 1 << 16,
        text_scalars: 1 << 16,
        normalized_scalars: 1 << 16,
        unit_edges: 1 << 20,
        value_occurrences: 1 << 20,
    }
}

pub fn bounds() -> Bounds {
    Bounds::new(limits(), Cancel::new())
}

pub fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 1 << 30)
}

/// The exact integer `value/1`.
pub fn int_rational(value: i64) -> Rational {
    Rational::from_parts(
        &Integer::from(value),
        &Integer::one(),
        &bounds(),
        &storage(),
    )
    .expect("the fixture fits generous bounds")
}

/// Admit under the default ceilings and generous bounds.
pub fn try_environment(
    composites: impl IntoIterator<Item = CompositeDeclaration>,
    object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
) -> Result<TypeEnvironment, EnvironmentError> {
    TypeEnvironment::bounded(
        composites,
        object_types,
        TypeEnvironmentLimits::default(),
        &bounds(),
        &storage(),
    )
}

pub fn environment(
    composites: impl IntoIterator<Item = CompositeDeclaration>,
    object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
) -> TypeEnvironment {
    try_environment(composites, object_types).expect("the fixture environment admits")
}

// ---------------------------------------------------------------------------
// Values: construction under the shared generous bounds.
// ---------------------------------------------------------------------------

use filament_exact::{
    CollectionKind, CollectionType, Deferred, FieldValue, NodeKey, OptionValue, Outcome,
    UnionMember, Value, ValueType, VariantId,
};
use filament_semantic_value::declaration::{ConstructionError, ConstructionRefusal};

pub fn variant(owner: NodeKey, name: &str) -> VariantId {
    VariantId::construct(owner, name.into(), &bounds(), &storage()).expect("fixture variant")
}

pub fn union_member(owner: NodeKey, name: &str) -> UnionMember {
    UnionMember::construct(owner, name.into(), &bounds(), &storage()).expect("fixture union member")
}

/// A completed construction; a stop is a test failure.
pub fn completed(outcome: Outcome<Value>) -> Value {
    match outcome {
        Outcome::Completed(value) => value,
        Outcome::Stopped(stop) => panic!("fixture construction stopped: {stop:?}"),
    }
}

/// A deferred expression that completes with `value`.
pub fn deferred(value: Value) -> Deferred<'static> {
    Box::new(move |_| Outcome::Completed(value))
}

/// A union carrier the kernel accepts for `shape`, with no registry behind it.
/// Registry admission is what the tests then ask of it.
pub fn trusted_union(
    declaration: NodeKey,
    name: &str,
    shape: &[ValueType],
    payload: Vec<Value>,
) -> Value {
    completed(filament_exact::evaluate_union(
        shape,
        union_member(declaration, name),
        payload.into_iter().map(deferred).collect(),
        &bounds(),
        &storage(),
    ))
}

pub fn option_of(payload_type: ValueType, payload: Option<Value>) -> Value {
    completed(OptionValue::construct(
        payload_type,
        payload,
        &bounds(),
        &storage(),
    ))
}

pub fn collection_of(kind: CollectionKind, element: ValueType, values: Vec<Value>) -> Value {
    completed(filament_exact::form(
        &CollectionType::new(kind, element, None),
        values,
        &bounds(),
        &storage(),
    ))
}

/// A record or tuple carrier keyed `declaration`, with no registry behind it.
pub fn trusted_slots(declaration: NodeKey, slots: Vec<FieldValue>) -> Value {
    completed(filament_exact::from_admitted_slots(
        declaration,
        slots.into_boxed_slice(),
        &bounds(),
        &storage(),
    ))
}

/// The refusal of a construction; a stop is a test failure.
pub fn refusal<T: std::fmt::Debug>(result: Result<T, ConstructionError>) -> ConstructionRefusal {
    match result {
        Err(ConstructionError::Refused(refusal)) => refusal,
        other => panic!("a refusal was expected, got {other:?}"),
    }
}

pub fn construct_union(
    types: &TypeEnvironment,
    declaration: NodeKey,
    variant: VariantId,
    payload: Vec<Value>,
) -> Result<Value, ConstructionError> {
    types.union(declaration, variant, payload, &bounds(), &storage())
}

pub fn construct_record(
    types: &TypeEnvironment,
    declaration: NodeKey,
    fields: Vec<(&str, FieldValue)>,
) -> Result<Value, ConstructionError> {
    types.record(declaration, fields, &bounds(), &storage())
}

pub fn construct_tuple(
    types: &TypeEnvironment,
    declaration: NodeKey,
    positions: Vec<Value>,
) -> Result<Value, ConstructionError> {
    types.tuple(declaration, positions, &bounds(), &storage())
}

pub fn admits(types: &TypeEnvironment, value_type: &ValueType, value: &Value) -> bool {
    types
        .admits(value_type, value, &bounds(), &storage())
        .expect("generous bounds")
}

pub fn occurrences(value: &Value) -> Integer {
    value.occ(&bounds(), &storage()).expect("generous bounds")
}

/// An enumeration value carrying `variant` and its claimed `rank`.
pub fn enum_value(variant: VariantId, rank: u32) -> Value {
    Value::Enum(
        filament_exact::EnumMember::construct(variant, rank, &bounds(), &storage())
            .expect("generous bounds"),
    )
}

pub fn identifier(name: &str) -> filament_exact::Identifier {
    filament_exact::Identifier::construct(name.into(), &bounds(), &storage())
        .expect("fixture identifier")
}

pub fn interval(lower: Integer, upper: Integer) -> filament_exact::IntegerInterval {
    filament_exact::IntegerInterval::construct(lower, upper, &bounds(), &storage())
        .expect("the fixture interval is ordered")
}

pub fn rational_domain(
    numerator: filament_exact::IntegerInterval,
    denominator: filament_exact::IntegerInterval,
) -> filament_exact::RationalDomain {
    filament_exact::RationalDomain::construct(numerator, denominator, &bounds(), &storage())
        .expect("the fixture domain fits its bounds")
}

pub fn decimal_type(
    lower: Integer,
    upper: Integer,
    min_scale: u64,
    max_scale: u64,
    rounding: filament_exact::RoundingMode,
) -> filament_exact::DecimalType {
    filament_exact::DecimalType::from_bounds(
        lower,
        upper,
        min_scale,
        max_scale,
        rounding,
        &bounds(),
        &storage(),
    )
    .expect("the fixture fits its bounds")
    .expect("the fixture declaration is well formed")
}

pub fn decimal_value(coefficient: i64, scale: u32) -> Value {
    Value::Decimal(
        filament_exact::Decimal::from_coefficient(
            Integer::from(coefficient),
            scale,
            &bounds(),
            &storage(),
        )
        .expect("the fixture fits its bounds"),
    )
}

/// An option whose payload the caller has already admitted, including a value
/// more specific than the declared payload type.
pub fn trusted_option_of(payload_type: ValueType, payload: Option<Value>) -> Value {
    completed(OptionValue::construct_admitted(
        payload_type,
        payload,
        &bounds(),
        &storage(),
    ))
}
