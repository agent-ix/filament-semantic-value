// SPDX-License-Identifier: AGPL-3.0-or-later
//! The distinct checked-invariant causes of an equality operand, a scheduled
//! comparison and a deferred composite result, through the public entries.

mod common;
#[path = "common/environment.rs"]
mod environment;
#[path = "common/quantity.rs"]
mod support;

use std::collections::BTreeMap;

use filament_exact::{
    CheckedInvariantCause, EnumShape, FieldValue, IllTypedCause, Integer, NodeKey, Outcome,
    Presence, Quantity, Refusal, SemanticStop, Stop, Undefined, UnitId, Value, ValueType,
};
use filament_semantic_value::declaration::{
    operand_value, CompositeDeclaration, CompositeShape, EqualityCheckError, EqualityOperand,
    EqualityOperator, FieldDeclaration, FieldExpression, TypeEnvironment,
};
use filament_semantic_value::enumeration::{EnumDeclaration, EnumMemberIndex};
use filament_semantic_value::quantity::{UnitScope, UnitTable};
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitNode};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "fixture supplies producer identities; production mints none"
)]
fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn invariant(cause: CheckedInvariantCause) -> Stop {
    Stop::Semantic(SemanticStop::Refused(Refusal::CheckedInvariant { cause }))
}

fn operand(
    types: &TypeEnvironment,
    operand: EqualityOperand,
    value: &Value,
    units: &UnitTable,
) -> Result<(), Stop> {
    operand_value(
        types,
        &operand,
        value,
        &UnitScope::new(units),
        &common::bounds(),
        &common::storage(),
    )
    .map(|_| ())
}

/// Each way an operand can fail has its own row, and none is reported as
/// another.
#[trace("FR-122-AC-1")]
#[test]
fn equality_operand_failures_name_their_distinct_conditions() {
    let types = TypeEnvironment::default();
    let none = UnitTable::default();

    assert_eq!(
        operand(
            &types,
            EqualityOperand::typed(ValueType::Boolean),
            &Value::Integer(Integer::one()),
            &none
        ),
        Err(invariant(
            CheckedInvariantCause::EqualityOperandSourceNotAdmitted
        ))
    );
    assert_eq!(
        operand(
            &types,
            EqualityOperand::converted(ValueType::Boolean, ValueType::Integer),
            &Value::Boolean(true),
            &none
        ),
        Err(invariant(
            CheckedInvariantCause::EqualityConversionShapeMismatch
        ))
    );
    assert_eq!(
        operand(
            &types,
            EqualityOperand::converted(
                ValueType::Integer,
                ValueType::Int(support::interval(Integer::zero(), Integer::zero())),
            ),
            &Value::Integer(Integer::one()),
            &none
        ),
        Err(invariant(
            CheckedInvariantCause::EqualityOperandTargetNotAdmitted
        ))
    );
    let tenths = ValueType::Decimal(support::decimal(
        Integer::zero(),
        Integer::from(10_i64),
        1,
        1,
        filament_exact::RoundingMode::Exact,
    ));
    assert_eq!(
        operand(
            &types,
            EqualityOperand::converted(tenths, ValueType::Integer),
            &environment::decimal_value(5, 1),
            &none
        ),
        Err(invariant(
            CheckedInvariantCause::EqualityOperandNonIntegralDecimal
        ))
    );
    let (source, target) = (UnitId::Declared(key(9)), UnitId::Declared(key(10)));
    assert_eq!(
        operand(
            &types,
            EqualityOperand::converted(
                ValueType::Quantity(source.clone()),
                ValueType::Quantity(target)
            ),
            &Value::Quantity(Quantity::new(
                support::rational_of(Integer::one(), Integer::one()).unwrap(),
                source
            )),
            &none
        ),
        Err(invariant(CheckedInvariantCause::EqualityUnitUnresolved))
    );
}

/// A quantity conversion that the unit table refuses keeps its own ill-typed
/// cause.
#[trace("FR-122-AC-1")]
#[test]
fn equality_quantity_conversion_preserves_its_ill_typed_cause() {
    let flat = || DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap();
    let unit = |dimension: u64| {
        UnitNode::checked(
            key(dimension),
            None,
            support::rational_of(Integer::one(), Integer::one()).unwrap(),
            support::rational_of(Integer::zero(), Integer::one()).unwrap(),
            NominalDeclaration::default(),
        )
        .unwrap()
    };
    let graph = support::graph_from(
        &BTreeMap::from([(key(1), flat()), (key(2), flat())]),
        &BTreeMap::from([(key(3), unit(1)), (key(4), unit(2))]),
    )
    .unwrap();
    let table = support::table_of(&graph);
    let (source, target) = (UnitId::Declared(key(3)), UnitId::Declared(key(4)));
    assert_eq!(
        operand(
            &TypeEnvironment::default(),
            EqualityOperand::converted(
                ValueType::Quantity(source.clone()),
                ValueType::Quantity(target)
            ),
            &Value::Quantity(Quantity::new(
                support::rational_of(Integer::one(), Integer::one()).unwrap(),
                source
            )),
            &table
        ),
        Err(invariant(
            CheckedInvariantCause::EqualityQuantityConversionRejected {
                cause: IllTypedCause::IncompatibleDimensions,
            }
        ))
    );
}

fn enum_member(
    declaration: u64,
    case: &str,
    member: u64,
) -> filament_semantic_value::enumeration::EnumValue {
    EnumDeclaration::new(
        key(declaration),
        true,
        vec![case.into()],
        &common::bounds(),
        &common::storage(),
    )
    .expect("generous bounds")
    .unwrap()
    .member(case, key(member), &common::bounds(), &common::storage())
    .expect("generous bounds")
    .unwrap()
}

fn enum_shape(variants: Vec<filament_exact::VariantId>) -> ValueType {
    ValueType::Enum(
        EnumShape::construct(true, variants, &common::bounds(), &common::storage())
            .expect("the shape fits"),
    )
}

fn shape(left: &filament_exact::VariantId, right: &filament_exact::VariantId) -> ValueType {
    enum_shape(vec![left.clone(), right.clone()])
}

fn evaluate_enums(
    index: &EnumMemberIndex,
    left: &filament_semantic_value::enumeration::EnumValue,
    right: &filament_semantic_value::enumeration::EnumValue,
) -> Outcome<bool> {
    let (lv, rv) = (left.variant(), right.variant());
    let types = TypeEnvironment::default();
    let checked = types
        .check_equality_in(
            &UnitScope::new(&UnitTable::default()),
            EqualityOperator::Equal,
            EqualityOperand::typed(shape(&lv, &rv)),
            EqualityOperand::typed(shape(&lv, &rv)),
            &|_, _, _| Ok(index.clone()),
            &common::bounds(),
            &common::storage(),
        )
        .unwrap_or_else(|error: EqualityCheckError| panic!("the check admits: {error:?}"));
    checked.evaluate(
        &types,
        &environment::enum_value(lv.clone(), rank_of(&lv, &rv, &lv)),
        &environment::enum_value(rv.clone(), rank_of(&lv, &rv, &rv)),
        &common::bounds(),
        &common::storage(),
    )
}

fn stopped<T: std::fmt::Debug>(outcome: Outcome<T>) -> Stop {
    match outcome {
        Outcome::Stopped(stop) => stop,
        other => panic!("the evaluation stops: {other:?}"),
    }
}

/// A variant the checked index never recorded is its own row, and a comparator
/// refusal keeps the comparator's ill-typed cause.
#[trace("FR-122-AC-1")]
#[test]
fn enum_schedule_distinguishes_a_missing_variant_from_a_comparator_refusal() {
    let left = enum_member(1, "A", 3);
    let right = enum_member(2, "B", 4);

    let empty = EnumMemberIndex::default();
    assert_eq!(
        stopped(evaluate_enums(&empty, &left, &right)),
        invariant(CheckedInvariantCause::EqualityEnumVariantUnresolved)
    );

    let mut index = EnumMemberIndex::default();
    for member in [&left, &right] {
        index
            .record(member.clone(), &common::bounds(), &common::storage())
            .expect("generous bounds");
    }
    assert_eq!(
        stopped(evaluate_enums(&index, &left, &right)),
        invariant(CheckedInvariantCause::ScheduledComparisonRefused {
            cause: IllTypedCause::DistinctEnumDeclarations
        })
    );
    assert_eq!(
        evaluate_enums(&index, &left, &left).completed(),
        Some(true),
        "the same declaration compares"
    );
}

fn flag_environment() -> (TypeEnvironment, NodeKey, NodeKey) {
    let (record, tuple) = (key(21), key(22));
    let types = environment::environment(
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
    );
    (types, record, tuple)
}

/// A deferred field or tuple result that fails admission is its own row; a
/// stop the deferred expression already carries is returned unchanged.
#[trace("FR-122-AC-1")]
#[test]
fn deferred_results_name_failed_admission_and_preserve_a_prior_stop() {
    let (types, record, tuple) = flag_environment();
    let (bounds, storage) = (common::bounds(), common::storage());
    let flag = |value: Value| {
        vec![(
            "flag",
            FieldExpression::Evaluate(environment::deferred(value)),
        )]
    };

    let completed = types
        .evaluate_record(
            record.clone(),
            flag(Value::Boolean(true)),
            &bounds,
            &storage,
        )
        .expect("refusals are decided first");
    let Outcome::Completed(Value::Composite(composite)) = completed else {
        panic!("a conforming member completes the record");
    };
    assert!(matches!(
        composite.slots(),
        [FieldValue::Present(Value::Boolean(true))]
    ));
    let not_admitted = invariant(CheckedInvariantCause::DeferredResultNotAdmitted);
    assert_eq!(
        stopped(
            types
                .evaluate_record(
                    record.clone(),
                    flag(Value::Integer(Integer::one())),
                    &bounds,
                    &storage
                )
                .expect("refusals are decided first")
        ),
        not_admitted
    );
    assert_eq!(
        stopped(
            types
                .evaluate_tuple(
                    tuple.clone(),
                    vec![environment::deferred(Value::Integer(Integer::one()))],
                    &bounds,
                    &storage
                )
                .expect("arity matches")
        ),
        not_admitted
    );

    let prior = Stop::Semantic(SemanticStop::Undefined(Undefined::DivisionByZero));
    let carried = prior.clone();
    assert_eq!(
        stopped(
            types
                .evaluate_tuple(
                    tuple,
                    vec![Box::new(move |_| Outcome::Stopped(carried))],
                    &bounds,
                    &storage
                )
                .expect("arity matches")
        ),
        prior
    );
}

/// The rank of `variant` in the shape of `a` and `b`.
fn rank_of(
    a: &filament_exact::VariantId,
    b: &filament_exact::VariantId,
    variant: &filament_exact::VariantId,
) -> u32 {
    let shape = EnumShape::construct(
        true,
        vec![a.clone(), b.clone()],
        &common::bounds(),
        &common::storage(),
    )
    .expect("the shape fits");
    let position = shape
        .variants()
        .position(|member| member == variant)
        .expect("the variant is in its shape");
    u32::try_from(position).expect("small shape")
}
