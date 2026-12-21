// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Map` and `BoundedQuantity` in declaration admission, equality checking,
//! type resolution and supplied membership, through the public API (TC-927).
//! Fixture keys are producer-supplied identities, not a digest-minting oracle.

use std::collections::BTreeMap;

mod common;
#[path = "common/quantity.rs"]
mod support;

use filament_exact::{
    BoundedQuantityType, Cancel, CancelCause, CardinalityBound, CarriedQuantityType,
    CollectionKind, CollectionType, FieldValue, FloatType, IeeeWidth, IllTypedCause, Integer,
    MapType, NodeKey, OptionValue, Outcome, Presence, Quantity, QuantityCarrier, Rational,
    RoundingMode, Stop, UnionMember, UnitId, Value, ValueType, VariantId,
};
use filament_semantic_value::declaration::{
    admits_equality_conversion, operand_value, CompositeDeclaration, CompositeShape,
    DeclarationCause, EnvironmentError, EnvironmentFailure, EqualityOperand, EqualityOperator,
    EqualitySchedule, FieldDeclaration, RecursionEdges, TypeEnvironment, TypeEnvironmentLimits,
    UnionMemberDeclaration,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::quantity::{UnitScope, UnitTable};
use filament_semantic_value::supplied_membership::{
    BoundedSuppliedAdmissionError, InvalidMembershipCause, MembershipLocus, MembershipPart,
    MembershipPathArena, QuantityBoundEndpoint, SuppliedAdmissionError, SuppliedMembershipBudget,
    UnsupportedHelperFamily,
};
use filament_semantic_value::unit::{DimensionNode, NominalDeclaration, UnitNode};
use ix_trace_rs::trace;

fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn variant(n: u64) -> VariantId {
    common::variant(n)
}

/// Unit `U`, and `V`, a distinct unit of the same dimension, and `W`, a unit
/// of another dimension. `X` names no unit.
fn unit_u() -> UnitId {
    UnitId::Declared(key(3))
}
fn unit_v() -> UnitId {
    UnitId::Declared(key(4))
}
fn unit_w() -> UnitId {
    UnitId::Declared(key(5))
}
fn unit_x() -> UnitId {
    UnitId::Declared(key(6))
}

fn rat(n: i64) -> Rational {
    support::rational_of(Integer::from(n), Integer::from(1_i64)).expect("fixture rational")
}

fn unit_table() -> UnitTable {
    let dimensions = BTreeMap::from([
        (
            key(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        ),
        (
            key(2),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        ),
    ]);
    let node = |dimension: u64, target: Option<u64>, scale: i64| {
        UnitNode::checked(
            key(dimension),
            target.map(key),
            rat(scale),
            rat(0),
            NominalDeclaration::default(),
        )
        .unwrap()
    };
    let units = BTreeMap::from([
        (key(3), node(1, None, 1)),
        (key(4), node(1, Some(3), 1000)),
        (key(5), node(2, None, 1)),
    ]);
    let graph = support::graph_from(&dimensions, &units).unwrap();
    support::table_of(&graph)
}

fn integer(n: i64) -> Integer {
    Integer::from(n)
}

fn quantity(n: i64, unit: UnitId) -> Quantity {
    Quantity::new(rat(n), unit)
}

/// `BoundedQuantity<unit>[min, max]`.
fn admits(environment: &TypeEnvironment, value_type: &ValueType, value: &Value) -> bool {
    environment
        .admits(value_type, value, &common::bounds(), &common::storage())
        .expect("the fixture admission stays within bounds")
}

fn rt(environment: &TypeEnvironment, value_type: &ValueType) -> Option<ValueType> {
    environment
        .runtime_type(value_type, &common::bounds(), &common::storage())
        .expect("the fixture type resolves within bounds")
}

fn member(owner: NodeKey, name: &str) -> UnionMember {
    UnionMember::construct(owner, name.into(), &common::bounds(), &common::storage())
        .expect("fixture union member")
}

fn conv(source: &ValueType, target: &ValueType, scope: &UnitScope<'_>) -> bool {
    admits_equality_conversion(source, target, scope, &common::bounds(), &common::storage())
        .unwrap()
}

fn span(lower: i64, upper: i64) -> ValueType {
    ValueType::Int(support::interval(integer(lower), integer(upper)))
}

fn dup(unit: &UnitId) -> UnitId {
    UnitId::Declared(unit.declared_key().expect("declared fixture unit").clone())
}

fn bounded(unit: UnitId, min: Option<i64>, max: Option<i64>) -> ValueType {
    common::bounded_quantity(
        BoundedQuantityType::construct(
            dup(&unit),
            min.map(|n| quantity(n, dup(&unit))),
            max.map(|n| quantity(n, dup(&unit))),
            &common::bounds(),
            &common::storage(),
        )
        .unwrap(),
    )
}

fn bound(minimum: u64, maximum: u64) -> Option<CardinalityBound> {
    Some(CardinalityBound::new(minimum, maximum).unwrap())
}

fn map_of(values: ValueType, bound: Option<CardinalityBound>) -> ValueType {
    common::map(MapType::new(ValueType::String, values, bound).unwrap())
}

fn sequence_of(element: ValueType) -> ValueType {
    common::collection(CollectionType::new(CollectionKind::Sequence, element, None))
}

fn set_of(element: ValueType) -> ValueType {
    common::collection(CollectionType::new(CollectionKind::Set, element, None))
}

fn float64() -> ValueType {
    ValueType::Float(FloatType::exact(IeeeWidth::Binary64))
}

fn float32() -> ValueType {
    ValueType::Float(FloatType::exact(IeeeWidth::Binary32))
}

fn field(name: &str, value_type: ValueType) -> FieldDeclaration {
    FieldDeclaration::new(name, value_type, Presence::Required)
}

fn record(n: u64, name: &str, fields: Vec<FieldDeclaration>) -> CompositeDeclaration {
    CompositeDeclaration::new(key(n), name, CompositeShape::Record(fields))
}

/// Key 1 is a record without a float; key 2 is a record holding one.
fn support() -> Vec<CompositeDeclaration> {
    vec![
        record(1, "Plain", vec![field("n", ValueType::Integer)]),
        record(2, "Floaty", vec![field("f", float64())]),
    ]
}

/// The environment declaring one record `Holder` with one field per type.
fn declare(types: Vec<ValueType>) -> Result<TypeEnvironment, DeclarationCause> {
    let fields = types
        .into_iter()
        .enumerate()
        .map(|(index, value_type)| field(&format!("f{index}"), value_type))
        .collect();
    let mut declarations = support();
    declarations.push(record(100, "Holder", fields));
    match TypeEnvironment::bounded(
        declarations,
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    ) {
        Ok(environment) => Ok(environment),
        Err(EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))) => Err(refusal.cause),
        Err(other) => panic!("unexpected failure {other:?}"),
    }
}

fn environment() -> TypeEnvironment {
    TypeEnvironment::bounded(
        support(),
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap()
}

fn ill_typed(cause: IllTypedCause) -> DeclarationCause {
    DeclarationCause::Type(cause)
}

// ---------------------------------------------------------------- AC-1

/// `contains_ieee` reaches a float through `Map` links, and the metered walk
/// (a `Set` element's check) agrees and charges a `Map` link as a `Collection`
/// link.
#[trace("TC-927", "FR-127-AC-1")]
#[test]
fn ieee_containment_descends_map_links_in_both_walks() {
    let environment = environment();
    let with_float: [fn() -> ValueType; 5] = [
        || map_of(float64(), None),
        || common::option(map_of(float32(), None)),
        || map_of(common::option(sequence_of(float64())), bound(0, 3)),
        || map_of(map_of(float64(), None), None),
        || map_of(ValueType::Composite(key(2)), None),
    ];
    let without_float: [fn() -> ValueType; 4] = [
        || map_of(ValueType::Integer, None),
        || map_of(bounded(unit_u(), Some(0), Some(10)), None),
        || map_of(ValueType::Composite(key(1)), None),
        || common::option(map_of(common::option(ValueType::Boolean), None)),
    ];
    for make in with_float {
        let value_type = &make();
        assert!(environment.contains_ieee(value_type), "{value_type:?}");
        // A set element is refused exactly when it contains IEEE content.
        assert_eq!(
            declare(vec![set_of(make())]).err(),
            Some(ill_typed(IllTypedCause::OperatorIneligible)),
            "{value_type:?}"
        );
    }
    for make in without_float {
        let value_type = &make();
        assert!(!environment.contains_ieee(value_type), "{value_type:?}");
        assert!(declare(vec![set_of(make())]).is_ok(), "{value_type:?}");
    }
    // A record field of such a type is reached through its declaration.
    let holder = declare(vec![map_of(float64(), None)]).unwrap();
    assert!(holder.contains_ieee(&ValueType::Composite(key(100))));
    let plain = declare(vec![map_of(ValueType::Integer, None)]).unwrap();
    assert!(!plain.contains_ieee(&ValueType::Composite(key(100))));

    // A set of maps over floats stays refused while a map link over a plain
    // element is walked like a collection link.
    let inner = || common::option(common::option(ValueType::Integer));
    for wrap in [common::option as fn(ValueType) -> ValueType, sequence_of] {
        assert!(declare(vec![wrap(map_of(inner(), None))]).is_ok());
        assert!(declare(vec![wrap(sequence_of(inner()))]).is_ok());
    }
    assert!(declare(vec![set_of(map_of(inner(), None))]).is_ok());
}

// ---------------------------------------------------------------- AC-2

/// A map over floats is a valid declared type, as under a `Sequence`; a `Set`
/// whose element is such a map stays refused.
#[trace("TC-927", "FR-127-AC-2")]
#[test]
fn map_over_floats_is_admitted_and_set_of_such_a_map_is_refused() {
    let accepted: [fn() -> ValueType; 5] = [
        || map_of(float64(), None),
        || common::option(map_of(float32(), None)),
        || sequence_of(map_of(float64(), None)),
        || map_of(float64(), bound(1, 2)),
        || map_of(map_of(float64(), None), None),
    ];
    let environment = environment();
    for make in accepted {
        assert!(declare(vec![make()]).is_ok());
        assert_eq!(
            environment.try_check_type(&make(), &common::bounds(), &common::storage()),
            Ok(())
        );
    }
    let refused = || set_of(map_of(float64(), None));
    assert_eq!(
        declare(vec![refused()]).err(),
        Some(ill_typed(IllTypedCause::OperatorIneligible))
    );
    assert_eq!(
        environment
            .try_check_type(&refused(), &common::bounds(), &common::storage())
            .unwrap_err(),
        filament_semantic_value::declaration::TypeCheckError::Refused(filament_exact::IllTyped {
            cause: IllTypedCause::OperatorIneligible
        })
    );
}

// ---------------------------------------------------------------- AC-3

/// A map's value type receives every refusal an `Option` payload or a
/// collection element does, and the plain and metered walks agree.
#[trace("TC-927", "FR-127-AC-3")]
#[test]
fn map_value_type_is_refused_as_inside_option_and_collection() {
    let cases: [(fn() -> ValueType, DeclarationCause); 5] = [
        (
            || ValueType::Population(Some(2)),
            ill_typed(IllTypedCause::OperatorIneligible),
        ),
        (
            || common::option(ValueType::Population(None)),
            ill_typed(IllTypedCause::OperatorIneligible),
        ),
        (
            || sequence_of(ValueType::Population(Some(1))),
            ill_typed(IllTypedCause::OperatorIneligible),
        ),
        (
            || ValueType::Composite(key(77)),
            DeclarationCause::UnknownDeclaration(key(77)),
        ),
        (
            || ValueType::Reference(common::effective(9)),
            ill_typed(IllTypedCause::TypeMismatch),
        ),
    ];
    let environment = environment();
    for (inner, cause) in cases {
        let wrapped = |inner: fn() -> ValueType| {
            vec![
                common::option(inner()),
                sequence_of(inner()),
                set_of(map_of(inner(), None)),
                sequence_of(map_of(inner(), None)),
                common::option(sequence_of(map_of(inner(), None))),
                map_of(inner(), None),
                map_of(map_of(inner(), None), bound(0, 2)),
                common::option(map_of(inner(), None)),
            ]
        };
        for (metered, plain_walk) in wrapped(inner).into_iter().zip(wrapped(inner)) {
            // Metered: environment admission.
            let label = format!("{plain_walk:?}");
            assert_eq!(declare(vec![metered]).err(), Some(cause.clone()), "{label}");
            // Plain: `try_check_type`, which reads an unknown declaration as a
            // type mismatch.
            let plain = match &cause {
                DeclarationCause::Type(cause) => *cause,
                _ => IllTypedCause::TypeMismatch,
            };
            assert_eq!(
                environment
                    .try_check_type(&plain_walk, &common::bounds(), &common::storage())
                    .unwrap_err(),
                filament_semantic_value::declaration::TypeCheckError::Refused(
                    filament_exact::IllTyped { cause: plain }
                ),
                "{label}"
            );
        }
    }
}

// ---------------------------------------------------------------- AC-4

fn sealed_union_with_position(position: ValueType) -> CompositeDeclaration {
    CompositeDeclaration::new(
        key(50),
        "U",
        CompositeShape::Union(vec![UnionMemberDeclaration::from_verified(
            member(key(50), "M"),
            vec![position],
        )]),
    )
}

fn union_admits(position: ValueType) -> bool {
    TypeEnvironment::bounded(
        support()
            .into_iter()
            .chain([sealed_union_with_position(position)]),
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .is_ok()
}

/// A union member position through maps is walked link by link and admitted as
/// the same shape through collections is.
#[trace("TC-927", "FR-127-AC-4")]
#[test]
fn union_member_positions_are_walked_through_map_links() {
    let positions = [
        (
            map_of(ValueType::Integer, None),
            sequence_of(ValueType::Integer),
        ),
        (
            common::option(map_of(ValueType::Composite(key(1)), None)),
            common::option(sequence_of(ValueType::Composite(key(1)))),
        ),
        (
            map_of(map_of(ValueType::Boolean, None), bound(0, 5)),
            sequence_of(sequence_of(ValueType::Boolean)),
        ),
    ];
    for (through_map, through_sequence) in positions {
        assert!(union_admits(through_map));
        assert!(union_admits(through_sequence));
        assert!(union_admits(ValueType::Boolean));
    }
}

// ---------------------------------------------------------------- AC-5

fn self_record(field_type: ValueType) -> Result<TypeEnvironment, DeclarationCause> {
    match TypeEnvironment::bounded(
        [record(1, "Rec", vec![field("m", field_type)])],
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    ) {
        Ok(environment) => Ok(environment),
        Err(EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))) => Err(refusal.cause),
        Err(other) => panic!("unexpected failure {other:?}"),
    }
}

/// A cycle through a map escapes exactly when the map can be empty.
#[trace("TC-927", "FR-127-AC-5")]
#[test]
fn recursion_through_a_map_escapes_only_when_it_can_be_empty() {
    let this = || ValueType::Composite(key(1));
    assert!(self_record(map_of(this(), None)).is_ok());
    assert!(self_record(map_of(this(), bound(0, 4))).is_ok());
    assert!(self_record(common::option(map_of(this(), bound(1, 4)))).is_ok());
    assert!(self_record(map_of(map_of(this(), bound(1, 4)), None)).is_ok());
    let non_escaping = DeclarationCause::Recursion {
        edges: RecursionEdges::NonEscaping,
        cycle: vec!["Rec".into(), "Rec".into()],
    };
    assert_eq!(
        self_record(map_of(this(), bound(1, 4))).err(),
        Some(non_escaping.clone())
    );
    assert_eq!(
        self_record(map_of(map_of(this(), None), bound(2, 4))).err(),
        None,
        "the inner unbounded map escapes"
    );
    assert_eq!(
        self_record(map_of(map_of(this(), bound(1, 4)), bound(1, 4))).err(),
        Some(non_escaping.clone())
    );
    // The same shape through a sequence behaves identically.
    assert_eq!(
        self_record(common::collection(CollectionType::new(
            CollectionKind::Sequence,
            this(),
            bound(1, 4),
        )))
        .err(),
        Some(non_escaping)
    );
    // A tuple position is an unnamed edge, whatever the map's bound.
    let tuple = |position: ValueType| {
        TypeEnvironment::bounded(
            [CompositeDeclaration::new(
                key(1),
                "Rec",
                CompositeShape::Tuple(vec![position]),
            )],
            [],
            filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
            &common::bounds(),
            &common::storage(),
        )
    };
    let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))) =
        tuple(map_of(this(), None))
    else {
        panic!("a tuple cycle through a map refuses");
    };
    assert_eq!(
        refusal.cause,
        DeclarationCause::Recursion {
            edges: RecursionEdges::Unnamed,
            cycle: vec!["Rec".into(), "Rec".into()],
        }
    );
    // A named union edge reached through a map keeps its recorded name.
    let union = |positions: Vec<ValueType>| {
        TypeEnvironment::bounded(
            [CompositeDeclaration::new(
                key(1),
                "A",
                CompositeShape::Union(vec![UnionMemberDeclaration::from_verified(
                    member(key(1), "Next"),
                    positions,
                )]),
            )],
            [],
            filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
            &common::bounds(),
            &common::storage(),
        )
    };
    assert!(union(vec![map_of(this(), None)]).is_ok());
    let Err(EnvironmentError::Failure(EnvironmentFailure::Refused(refusal))) =
        union(vec![map_of(this(), bound(1, 2))])
    else {
        panic!("a named non-escaping cycle through a map refuses");
    };
    assert_eq!(
        refusal.cause,
        DeclarationCause::Recursion {
            edges: RecursionEdges::NonEscaping,
            cycle: vec!["A".into(), "A".into()],
        }
    );
}

// ---------------------------------------------------------------- AC-6

/// A bounded quantity is a leaf in every declaration walk.
#[trace("TC-927", "FR-127-AC-6")]
#[test]
fn bounded_quantity_is_a_leaf_everywhere_in_declaration() {
    let table = unit_table();
    let scope = UnitScope::new(&table);
    let shapes: [fn() -> ValueType; 4] = [
        || bounded(unit_u(), Some(0), Some(100)),
        || bounded(unit_u(), None, None),
        || bounded(unit_u(), Some(5), Some(3)),
        || bounded(unit_x(), Some(0), None),
    ];
    for shape in shapes {
        let types = || {
            vec![
                shape(),
                common::option(shape()),
                sequence_of(shape()),
                set_of(shape()),
                map_of(shape(), None),
            ]
        };
        let environment = declare(types()).unwrap();
        for value_type in &types() {
            assert!(!environment.contains_ieee(value_type));
            assert_eq!(
                environment.try_check_type(value_type, &common::bounds(), &common::storage()),
                Ok(())
            );
        }
        assert!(!environment.contains_ieee(&ValueType::Composite(key(100))));
        assert!(conv(&shape(), &shape(), &scope));
    }
    // It adds no cycle edge: the record is its own only declaration.
    assert!(self_record(bounded(unit_u(), Some(1), Some(2))).is_ok());
    // A bounded quantity at a union member position walks as a leaf.
    assert!(TypeEnvironment::bounded(
        support()
            .into_iter()
            .chain([sealed_union_with_position(bounded(unit_u(), None, None))]),
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage()
    )
    .is_ok());
}

// ---------------------------------------------------------------- AC-7

#[trace("TC-927", "FR-127-AC-7")]
#[test]
fn integer_sources_convert_to_neither_a_map_nor_a_bounded_quantity() {
    let table = unit_table();
    let scope = UnitScope::new(&table);
    let source = span(0, 10);
    for target in [
        map_of(ValueType::Integer, None),
        map_of(span(0, 10), bound(0, 3)),
        bounded(unit_u(), Some(0), Some(10)),
        bounded(unit_u(), None, None),
    ] {
        assert!(!conv(&source, &target, &scope));
    }
    // The existing rows are unchanged.
    assert!(conv(&source, &ValueType::Integer, &scope));
    assert!(conv(&source, &span(0, 20), &scope));
    assert!(!conv(&source, &span(0, 5), &scope));
    assert!(!conv(&source, &ValueType::Quantity(unit_u()), &scope));
}

// ---------------------------------------------------------------- AC-8

fn root_loci(
    arena: &mut MembershipPathArena,
    argument: usize,
) -> (MembershipLocus, MembershipLocus) {
    let root = arena.root(argument);
    (
        MembershipLocus {
            path: root,
            part: MembershipPart::Value,
        },
        MembershipLocus {
            path: root,
            part: MembershipPart::TypeLink(0),
        },
    )
}

type Admission = Result<(), SuppliedAdmissionError<InvalidMembershipCause>>;

fn admit(
    environment: &TypeEnvironment,
    expected: &ValueType,
    value: &Value,
) -> (Admission, u64, MembershipLocus) {
    let mut arena = MembershipPathArena::new().unwrap();
    let (at, _) = root_loci(&mut arena, 0);
    let mut budget = SuppliedMembershipBudget::new(u64::MAX);
    let result = environment.admit_supplied::<InvalidMembershipCause>(
        expected,
        value,
        &mut arena,
        at,
        &mut budget,
        &common::bounds(),
        &common::storage(),
    );
    (result, budget.spent(), at)
}

fn invalid(cause: InvalidMembershipCause, locus: MembershipLocus) -> Admission {
    Err(SuppliedAdmissionError::Invalid { cause, locus })
}

fn some_values(environment: &TypeEnvironment) -> Vec<Value> {
    vec![
        completed(filament_exact::form(
            &CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None),
            vec![Value::Boolean(true)],
            &common::bounds(),
            &common::storage(),
        )),
        common::string("text"),
        present_option(ValueType::Boolean, Value::Boolean(false)),
        environment
            .record(
                key(1),
                vec![("n", FieldValue::Present(Value::Integer(integer(1))))],
                &common::bounds(),
                &common::storage(),
            )
            .unwrap(),
        Value::Quantity(quantity(5, unit_u())),
        Value::Boolean(true),
    ]
}

/// No value of any variant is a member of a map type.
#[trace("TC-927", "FR-127-AC-8")]
#[test]
fn no_value_is_a_member_of_a_map_type() {
    let environment = environment();
    for expected in [
        map_of(ValueType::Boolean, None),
        map_of(common::option(ValueType::Boolean), bound(1, 3)),
    ] {
        for value in some_values(&environment) {
            let (result, spent, at) = admit(&environment, &expected, &value);
            assert_eq!(
                result,
                invalid(InvalidMembershipCause::Kind, at),
                "{value:?}"
            );
            assert_eq!(spent, 1, "one ValueVisit event");
            // Structural membership agrees.
            assert!(!admits(&environment, &expected, &value));
        }
    }
}

// ---------------------------------------------------------------- AC-9

fn quantity_value(numerator: i64, denominator: i64, unit: UnitId) -> Value {
    Value::Quantity(Quantity::new(
        support::rational_of(integer(numerator), integer(denominator)).unwrap(),
        unit,
    ))
}

/// A bounded quantity admits exactly the in-range quantities of its unit, and
/// refuses with the cause its (type, value) pair names.
#[trace("TC-927", "FR-127-AC-9")]
#[test]
fn bounded_quantity_membership_admits_in_range_and_names_the_cause() {
    let environment = environment();
    let check = |expected: &ValueType, value: Value, cause: Option<InvalidMembershipCause>| {
        let (result, spent, at) = admit(&environment, expected, &value);
        match cause {
            None => assert_eq!(result, Ok(()), "{value:?} in {expected:?}"),
            Some(cause) => assert_eq!(result, invalid(cause, at), "{value:?} in {expected:?}"),
        }
        assert_eq!(spent, 1);
        assert_eq!(
            admits(&environment, expected, &value),
            cause.is_none(),
            "{value:?}"
        );
    };
    let closed = bounded(unit_u(), Some(0), Some(100));
    for magnitude in [0, 50, 100] {
        check(&closed, quantity_value(magnitude, 1, unit_u()), None);
    }
    for magnitude in [-1, 101] {
        check(
            &closed,
            quantity_value(magnitude, 1, unit_u()),
            Some(InvalidMembershipCause::Payload),
        );
    }
    check(
        &closed,
        quantity_value(50, 1, unit_v()),
        Some(InvalidMembershipCause::Type),
    );
    for value in [
        common::string("t"),
        Value::Boolean(true),
        empty_option(ValueType::Boolean),
    ] {
        check(&closed, value, Some(InvalidMembershipCause::Kind));
    }
    // A fraction inside and outside a control range.
    check(
        &bounded(unit_u(), Some(1), Some(100)),
        quantity_value(1, 2, unit_u()),
        Some(InvalidMembershipCause::Payload),
    );
    check(&closed, quantity_value(1, 2, unit_u()), None);
    // An open side admits any magnitude on that side.
    let no_minimum = bounded(unit_u(), None, Some(100));
    check(&no_minimum, quantity_value(-1_000_000, 1, unit_u()), None);
    check(
        &no_minimum,
        quantity_value(101, 1, unit_u()),
        Some(InvalidMembershipCause::Payload),
    );
    let no_maximum = bounded(unit_u(), Some(0), None);
    check(&no_maximum, quantity_value(1_000_000, 1, unit_u()), None);
    check(
        &no_maximum,
        quantity_value(-1, 1, unit_u()),
        Some(InvalidMembershipCause::Payload),
    );
    // An inverted type refuses every value, by the same causes.
    let inverted = bounded(unit_u(), Some(5), Some(3));
    for magnitude in [3, 4, 5, 0, 10] {
        check(
            &inverted,
            quantity_value(magnitude, 1, unit_u()),
            Some(InvalidMembershipCause::Payload),
        );
    }
    check(
        &inverted,
        quantity_value(4, 1, unit_v()),
        Some(InvalidMembershipCause::Type),
    );
    check(
        &inverted,
        Value::Boolean(false),
        Some(InvalidMembershipCause::Kind),
    );
}

// --------------------------------------------------------------- AC-10

struct Walk {
    result: Admission,
    spent: u64,
    root: MembershipLocus,
}

fn link(root: &MembershipLocus, ordinal: u64) -> MembershipLocus {
    MembershipLocus {
        path: root.path,
        part: MembershipPart::TypeLink(ordinal),
    }
}

type Make<'a> = &'a dyn Fn() -> ValueType;

fn completed(outcome: Outcome<Value>) -> Value {
    match outcome {
        Outcome::Completed(value) => value,
        Outcome::Stopped(stop) => panic!("the fixture value stopped: {stop:?}"),
    }
}

/// An `Option` value retaining `payload_type`, with no payload.
fn empty_option(payload_type: ValueType) -> Value {
    completed(OptionValue::construct(
        payload_type,
        None,
        &common::bounds(),
        &common::storage(),
    ))
}

fn present_option(payload_type: ValueType, payload: Value) -> Value {
    completed(OptionValue::construct(
        payload_type,
        Some(payload),
        &common::bounds(),
        &common::storage(),
    ))
}

/// Admit `Option` whose retained payload type is `actual` against an expected
/// `Option<expected>`, with no numeric bound.
fn option_walk(environment: &TypeEnvironment, expected: Make, actual: Make) -> Walk {
    let value = empty_option(actual());
    let (result, spent, root) = admit(environment, &common::option(expected()), &value);
    Walk {
        result,
        spent,
        root,
    }
}

type BoundedWalk = (
    Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>>,
    u64,
    MembershipLocus,
);

/// The same walk through the bounded numeric entry with a 64 bit ceiling.
fn bounded_option_walk(environment: &TypeEnvironment, expected: Make, actual: Make) -> BoundedWalk {
    let mut arena = MembershipPathArena::new().unwrap();
    let (at, _) = root_loci(&mut arena, 0);
    let mut budget = SuppliedMembershipBudget::new(u64::MAX);
    let value = empty_option(actual());
    let result = environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &common::option(expected()),
        &value,
        &mut arena,
        at,
        &mut budget,
        &common::bounds(),
        &common::storage(),
        64,
    );
    (result, budget.spent(), at)
}

/// Retained map types are compared by bound and then value type, each pair one
/// event, numeric links by the bounded operations.
#[trace("TC-927", "FR-127-AC-10")]
#[test]
fn retained_map_type_links_compare_bound_then_value_type() {
    let environment = environment();
    let boolean_map = |b: Option<CardinalityBound>| map_of(ValueType::Boolean, b);
    let equal = option_walk(&environment, &|| boolean_map(bound(0, 3)), &|| {
        boolean_map(bound(0, 3))
    });
    assert_eq!(equal.result, Ok(()));
    // ValueVisit, the map pair, the value pair.
    assert_eq!(equal.spent, 3);

    type Mismatch = (fn() -> ValueType, fn() -> ValueType, u64);
    let mismatches: [Mismatch; 8] = [
        (
            || map_of(ValueType::Boolean, bound(0, 3)),
            || map_of(ValueType::Boolean, bound(0, 4)),
            0,
        ),
        (
            || map_of(ValueType::Boolean, bound(0, 3)),
            || map_of(ValueType::Boolean, bound(1, 3)),
            0,
        ),
        (
            || map_of(ValueType::Boolean, bound(0, u64::MAX)),
            || map_of(ValueType::Boolean, None),
            0,
        ),
        (
            || map_of(ValueType::Boolean, None),
            || map_of(ValueType::Boolean, bound(0, u64::MAX)),
            0,
        ),
        (
            || map_of(ValueType::Boolean, None),
            || map_of(ValueType::Uuid, None),
            1,
        ),
        (
            || map_of(ValueType::Boolean, None),
            || sequence_of(ValueType::Boolean),
            0,
        ),
        (
            || sequence_of(ValueType::Boolean),
            || map_of(ValueType::Boolean, None),
            0,
        ),
        (
            || map_of(ValueType::Boolean, None),
            || common::option(ValueType::Boolean),
            0,
        ),
    ];
    for (expected, actual, ordinal) in mismatches {
        let walk = option_walk(&environment, &expected, &actual);
        assert_eq!(
            walk.result,
            invalid(InvalidMembershipCause::Type, link(&walk.root, ordinal)),
            "{:?} against {:?}",
            expected(),
            actual()
        );
    }

    // An `Int` inside the map is a numeric link of its own pair.
    let numeric = || map_of(span(0, 3), None);
    let unbounded = option_walk(&environment, &numeric, &numeric);
    assert_eq!(
        unbounded.result,
        Err(SuppliedAdmissionError::UnsupportedHelper {
            family: UnsupportedHelperFamily::NumericDomain,
            locus: link(&unbounded.root, 1),
        })
    );
    assert_eq!(unbounded.spent, 3);
    let (result, spent, _) = bounded_option_walk(&environment, &numeric, &numeric);
    assert_eq!(result, Ok(()));
    assert_eq!(spent, 3);
    let (result, _, at) = bounded_option_walk(&environment, &numeric, &|| map_of(span(0, 4), None));
    assert_eq!(
        result,
        Err(BoundedSuppliedAdmissionError::Admission(
            SuppliedAdmissionError::Invalid {
                cause: InvalidMembershipCause::Type,
                locus: link(&at, 1),
            }
        ))
    );
}

// --------------------------------------------------------------- AC-11

/// A retained bounded quantity matches only an equal bounded quantity.
#[trace("TC-927", "FR-127-AC-11")]
#[test]
fn retained_bounded_quantity_links_match_only_an_equal_type() {
    let environment = environment();
    let base = || bounded(unit_u(), Some(0), Some(100));
    assert_eq!(bounded_option_walk(&environment, &base, &base).0, Ok(()));
    assert_eq!(
        bounded_option_walk(&environment, &base, &|| bounded(
            unit_u(),
            Some(0),
            Some(100)
        ))
        .0,
        Ok(())
    );
    let different: [fn() -> ValueType; 7] = [
        || bounded(unit_v(), Some(0), Some(100)),
        || bounded(unit_u(), Some(1), Some(100)),
        || bounded(unit_u(), Some(0), Some(99)),
        || bounded(unit_u(), None, Some(100)),
        || bounded(unit_u(), Some(0), None),
        || bounded(unit_u(), None, None),
        || ValueType::Quantity(unit_u()),
    ];
    for other in different {
        for (expected, actual) in [(&base as Make, &other as Make), (&other, &base)] {
            let (result, _, at) = bounded_option_walk(&environment, expected, actual);
            assert_eq!(
                result,
                Err(BoundedSuppliedAdmissionError::Admission(
                    SuppliedAdmissionError::Invalid {
                        cause: InvalidMembershipCause::Type,
                        locus: link(&at, 0),
                    }
                )),
                "{:?} against {:?}",
                expected(),
                actual()
            );
        }
    }
    // Two unbounded bounded types of one unit are the same type; no bound
    // pair remains, so no magnitude ceiling is needed.
    let open = || bounded(unit_u(), None, None);
    let walk = option_walk(&environment, &open, &open);
    assert_eq!(walk.result, Ok(()));
    assert_eq!(walk.spent, 2);
    // Without a ceiling a remaining bound pair is unsupported, a differing
    // unit or presence still a plain mismatch.
    let unbounded = option_walk(&environment, &base, &base);
    assert_eq!(
        unbounded.result,
        Err(SuppliedAdmissionError::UnsupportedHelper {
            family: UnsupportedHelperFamily::NumericDomain,
            locus: link(&unbounded.root, 0),
        })
    );
    assert_eq!(unbounded.spent, 2);
    let others: [fn() -> ValueType; 2] = [
        || bounded(unit_v(), Some(0), Some(100)),
        || bounded(unit_u(), None, None),
    ];
    for other in others {
        let walk = option_walk(&environment, &base, &other);
        assert_eq!(
            walk.result,
            invalid(InvalidMembershipCause::Type, link(&walk.root, 0))
        );
    }
}

// --------------------------------------------------------------- AC-13

/// A bounded source is read as `Quantity<U>`; nothing converts into a bounded
/// type but itself.
#[trace("TC-927", "FR-127-AC-13")]
#[test]
fn bounded_quantity_conversion_follows_the_quantity_row() {
    let table = unit_table();
    let scope = UnitScope::new(&table);
    let to = |source: &ValueType, target: &ValueType| conv(source, target, &scope);
    let sources = [
        bounded(unit_u(), Some(0), Some(10)),
        bounded(unit_u(), None, None),
        bounded(unit_u(), Some(5), Some(3)),
    ];
    for source in &sources {
        assert!(to(source, &ValueType::Quantity(unit_u())));
        for target in [unit_v(), unit_w(), unit_x()] {
            let expected = to(
                &ValueType::Quantity(unit_u()),
                &ValueType::Quantity(dup(&target)),
            );
            assert_eq!(to(source, &ValueType::Quantity(dup(&target))), expected);
        }
        assert!(to(source, source));
        // No other row reaches a bounded or map type.
        assert!(!to(&ValueType::Quantity(unit_u()), source));
        assert!(!to(source, &map_of(ValueType::Integer, None)));
        assert!(!to(&map_of(ValueType::Integer, None), source));
        assert!(!to(source, &ValueType::Integer));
    }
    assert!(to(
        &ValueType::Quantity(unit_u()),
        &ValueType::Quantity(unit_v())
    ));
    assert!(!to(
        &ValueType::Quantity(unit_u()),
        &ValueType::Quantity(unit_w())
    ));
    assert!(!to(&sources[0], &ValueType::Quantity(unit_w())));
    assert!(to(&sources[0], &ValueType::Quantity(unit_v())));
    // An unresolved unit admits no conversion.
    assert!(!to(
        &bounded(unit_x(), Some(0), Some(1)),
        &ValueType::Quantity(unit_u())
    ));
    assert!(!to(&sources[0], &ValueType::Quantity(unit_x())));
    // The same unit with different bounds is not the same type.
    assert!(!to(&sources[0], &sources[1]));
    assert!(!to(&sources[1], &sources[0]));
    // The bounds are never consulted: an empty type converts as any other.
    assert!(to(&sources[2], &ValueType::Quantity(unit_v())));
    // A map converts only to itself.
    let map = map_of(ValueType::Boolean, None);
    assert!(to(&map, &map));
    assert!(!to(&map, &map_of(ValueType::Boolean, bound(0, 1))));
}

// --------------------------------------------------------------- AC-14

fn check(
    environment: &TypeEnvironment,
    table: &UnitTable,
    left: EqualityOperand,
    right: EqualityOperand,
) -> Result<filament_semantic_value::declaration::CheckedEquality, IllTypedCause> {
    environment
        .check_equality_in(
            &UnitScope::new(table),
            EqualityOperator::Equal,
            left,
            right,
            &|_, _, _| Ok(EnumMemberIndex::default()),
            &common::bounds(),
            &common::storage(),
        )
        .map_err(|error| match error {
            filament_semantic_value::declaration::EqualityCheckError::IllTyped(refusal) => {
                refusal.cause
            }
            other => panic!("the fixture check stopped: {other:?}"),
        })
}

fn typed(value_type: ValueType) -> EqualityOperand {
    EqualityOperand::typed(value_type)
}

/// Equality accepts the same map type and rejects differing keys, values or bounds.
#[trace("FR-149-AC-28")]
#[test]
fn map_equality_requires_the_same_map_type() {
    let table = unit_table();
    let holder = declare(vec![map_of(ValueType::Integer, None)]).unwrap();
    let same = || map_of(ValueType::Integer, None);
    assert_eq!(
        check(&holder, &table, typed(same()), typed(same()))
            .unwrap()
            .schedule(),
        EqualitySchedule::Plan
    );
    let differing: [fn() -> ValueType; 3] = [
        || map_of(ValueType::Boolean, None),
        || map_of(ValueType::Integer, bound(0, 2)),
        || common::map(MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap()),
    ];
    for different in differing {
        assert_eq!(
            check(&holder, &table, typed(same()), typed(different())).err(),
            Some(IllTypedCause::TypeMismatch)
        );
    }
    // A record without a map is still comparable.
    let plain = environment();
    assert_eq!(
        check(
            &plain,
            &table,
            typed(ValueType::Composite(key(1))),
            typed(ValueType::Composite(key(1)))
        )
        .unwrap()
        .schedule(),
        EqualitySchedule::Plan
    );

    let sealed = sealed_environment(vec![]);
    let union_handle = ValueType::Composite(key(1));
    let union_key = ValueType::Composite(key(40));
    let map_with_key = |key| common::map(MapType::new(key, ValueType::Integer, None).unwrap());
    assert_eq!(
        check(
            &sealed,
            &table,
            typed(map_with_key(union_handle)),
            typed(map_with_key(union_key))
        )
        .unwrap()
        .schedule(),
        EqualitySchedule::Plan
    );
}

// --------------------------------------------------------------- AC-15

/// A top-level bounded operand is read as `Quantity<U>`; a nested one keeps
/// its own identity.
#[trace("TC-927", "FR-127-AC-15")]
#[test]
fn equality_reads_a_top_level_bounded_quantity_as_a_quantity() {
    let table = unit_table();
    let environment = environment();
    let b = |min, max| bounded(unit_u(), min, max);
    let schedule = |left: ValueType, right: ValueType| {
        check(&environment, &table, typed(left), typed(right)).map(|checked| checked.schedule())
    };
    let base = || b(Some(0), Some(10));
    let others: [fn() -> ValueType; 5] = [
        || bounded(unit_u(), Some(0), Some(10)),
        || bounded(unit_u(), Some(5), Some(20)),
        || bounded(unit_u(), Some(11), Some(5)),
        || bounded(unit_u(), None, None),
        || ValueType::Quantity(unit_u()),
    ];
    for other in others {
        assert_eq!(schedule(base(), other()), Ok(EqualitySchedule::Quantity));
        assert_eq!(schedule(other(), base()), Ok(EqualitySchedule::Quantity));
    }
    assert_eq!(
        schedule(base(), ValueType::Quantity(unit_v())),
        Err(IllTypedCause::DistinctUnits)
    );
    assert_eq!(
        schedule(base(), bounded(unit_v(), Some(0), Some(10))),
        Err(IllTypedCause::DistinctUnits)
    );
    assert_eq!(
        schedule(base(), ValueType::Quantity(unit_w())),
        Err(IllTypedCause::IncompatibleDimensions)
    );
    assert_eq!(
        schedule(bounded(unit_w(), None, None), base()),
        Err(IllTypedCause::IncompatibleDimensions)
    );
    assert_eq!(
        schedule(bounded(unit_x(), None, None), bounded(unit_x(), None, None)),
        Err(IllTypedCause::TypeMismatch)
    );
    assert_eq!(
        schedule(base(), bounded(unit_x(), None, None)),
        Err(IllTypedCause::TypeMismatch)
    );
    // A conversion target reads the same way.
    assert_eq!(
        check(
            &environment,
            &table,
            EqualityOperand::converted(base(), ValueType::Quantity(unit_v())),
            typed(ValueType::Quantity(unit_v())),
        )
        .map(|checked| checked.schedule()),
        Ok(EqualitySchedule::Quantity)
    );

    // The bounds play no part in the comparison.
    let checked = check(&environment, &table, typed(base()), typed(base())).unwrap();
    let compare = |left: i64, right: i64| {
        checked.evaluate(
            &environment,
            &Value::Quantity(quantity(left, unit_u())),
            &Value::Quantity(quantity(right, unit_u())),
            &common::bounds(),
            &common::storage(),
        )
    };
    assert!(matches!(compare(50, 3), Outcome::Completed(false)));
    assert!(matches!(compare(50, 50), Outcome::Completed(true)));
    assert!(matches!(compare(-7, -7), Outcome::Completed(true)));
    assert!(matches!(compare(5, 5), Outcome::Completed(true)));

    // A nested bounded quantity keeps its own identity.
    let nests: [fn(ValueType) -> ValueType; 3] = [common::option, sequence_of, |element| {
        // A record field is reached through its declaration below.
        common::option(sequence_of(element))
    }];
    let differing: [fn() -> ValueType; 3] = [
        || ValueType::Quantity(unit_u()),
        || bounded(unit_u(), Some(0), Some(20)),
        || bounded(unit_v(), Some(0), Some(10)),
    ];
    for nest in nests {
        assert_eq!(
            schedule(nest(base()), nest(base())),
            Ok(EqualitySchedule::Plan)
        );
        for other in differing {
            assert_eq!(
                schedule(nest(base()), nest(other())),
                Err(IllTypedCause::TypeMismatch),
                "{:?}",
                other()
            );
        }
    }
    let distinct_record_types = |left: ValueType, right: ValueType| {
        let holder = TypeEnvironment::bounded(
            [
                record(1, "R", vec![field("q", common::option(left))]),
                record(2, "S", vec![field("q", common::option(right))]),
            ],
            [],
            filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
            &common::bounds(),
            &common::storage(),
        )
        .unwrap();
        check(
            &holder,
            &table,
            typed(ValueType::Composite(key(1))),
            typed(ValueType::Composite(key(2))),
        )
        .map(|checked| checked.schedule())
    };
    // Records are compared by declaration-key identity, never by field types: distinct
    // record types are refused whatever their bounded-quantity fields hold
    // (differing bounds, unit, or a plain quantity). Field bound compatibility
    // is enforced by the Option and Sequence pairs above, where `same_type`
    // descends.
    for other in differing {
        assert_eq!(
            distinct_record_types(base(), other()),
            Err(IllTypedCause::TypeMismatch),
            "{:?}",
            other()
        );
    }

    // One record type against itself selects the plan schedule, which
    // compares the field values exactly and ignores the bounds.
    let holder = TypeEnvironment::bounded(
        [record(1, "R", vec![field("q", common::option(base()))])],
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap();
    let checked = check(
        &holder,
        &table,
        typed(ValueType::Composite(key(1))),
        typed(ValueType::Composite(key(1))),
    )
    .unwrap();
    assert_eq!(checked.schedule(), EqualitySchedule::Plan);
    let holding = |n: i64| {
        holder
            .record(
                key(1),
                vec![(
                    "q",
                    FieldValue::Present(present_option(
                        base(),
                        Value::Quantity(quantity(n, unit_u())),
                    )),
                )],
                &common::bounds(),
                &common::storage(),
            )
            .unwrap()
    };
    let compare = |left: i64, right: i64| {
        checked.evaluate(
            &holder,
            &holding(left),
            &holding(right),
            &common::bounds(),
            &common::storage(),
        )
    };
    assert!(matches!(compare(9, 3), Outcome::Completed(false)));
    assert!(matches!(compare(4, 4), Outcome::Completed(true)));
}

/// Identical carried types use the exact runtime quantity equality schedule;
/// no equality conversion is introduced to ordinary or differently carried
/// quantity types.
#[trace("TC-1287", "FR-497-AC-2", "FR-497-AC-6", "FR-142-AC-30")]
#[test]
fn equality_compares_identically_carried_quantity_values_exactly() {
    let table = unit_table();
    let scope = UnitScope::new(&table);
    let environment = environment();
    let carried = || {
        common::carried_quantity(CarriedQuantityType::new(
            unit_u(),
            QuantityCarrier::Rational(
                filament_exact::RationalDomain::construct(
                    support::interval(integer(-100), integer(100)),
                    support::interval(integer(1), integer(100)),
                    &common::bounds(),
                    &common::storage(),
                )
                .unwrap(),
            ),
        ))
    };
    let carried_integer_with = |rounding: RoundingMode| {
        common::carried_quantity(CarriedQuantityType::new(
            unit_u(),
            QuantityCarrier::Integer {
                domain: support::interval(integer(-2), integer(2)),
                rounding,
            },
        ))
    };
    let carried_integer = || carried_integer_with(RoundingMode::Exact);
    let checked = check(&environment, &table, typed(carried()), typed(carried()))
        .expect("identical carried type has equality");
    assert_eq!(checked.schedule(), EqualitySchedule::Quantity);

    let rational = |numerator, denominator| {
        support::rational_of(integer(numerator), integer(denominator)).unwrap()
    };
    let left = Value::Quantity(Quantity::new(rational(1, 4), unit_u()));
    let same_value = Value::Quantity(Quantity::new(rational(25, 100), unit_u()));
    let different_value = Value::Quantity(Quantity::new(rational(1, 2), unit_u()));
    let (bounds, storage) = (common::bounds(), common::storage());
    let outcome = checked.evaluate(&environment, &left, &same_value, &bounds, &storage);
    assert!(matches!(outcome, Outcome::Completed(true)), "{outcome:?}");
    assert!(matches!(
        checked.evaluate(&environment, &left, &different_value, &bounds, &storage),
        Outcome::Completed(false)
    ));
    assert!(!conv(&carried(), &ValueType::Quantity(unit_u()), &scope));

    let operand = EqualityOperand::converted(carried_integer(), carried_integer());
    let operand_input = Value::Quantity(quantity(2, unit_u()));
    let result = operand_value(
        &environment,
        &operand,
        &operand_input,
        &scope,
        &bounds,
        &storage,
    )
    .expect("same-type carried result is admitted without conversion");
    let Value::Quantity(result) = result.as_value() else {
        panic!("carried identity returns the existing quantity representation");
    };
    assert_eq!(result.unit(), &unit_u());
    assert_eq!(result.magnitude(), quantity(2, unit_u()).magnitude());

    let record_types = TypeEnvironment::bounded(
        [record(
            77,
            "CarriedRecord",
            vec![field("amount", carried_integer())],
        )],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap();
    let record_equality = check(
        &record_types,
        &table,
        typed(ValueType::Composite(key(77))),
        typed(ValueType::Composite(key(77))),
    )
    .unwrap();
    assert_eq!(record_equality.schedule(), EqualitySchedule::Plan);
    let held_record = |amount| {
        record_types
            .record(
                key(77),
                vec![(
                    "amount",
                    FieldValue::Present(Value::Quantity(quantity(amount, unit_u()))),
                )],
                &bounds,
                &storage,
            )
            .unwrap()
    };
    assert!(matches!(
        record_equality.evaluate(
            &record_types,
            &held_record(2),
            &held_record(2),
            &bounds,
            &storage
        ),
        Outcome::Completed(true)
    ));
    assert!(matches!(
        record_equality.evaluate(
            &record_types,
            &held_record(2),
            &held_record(1),
            &bounds,
            &storage
        ),
        Outcome::Completed(false)
    ));

    let sequence_type = || {
        common::collection(CollectionType::new(
            CollectionKind::Sequence,
            carried_integer(),
            None,
        ))
    };
    let collection_equality = check(
        &environment,
        &table,
        typed(sequence_type()),
        typed(sequence_type()),
    )
    .unwrap();
    let held_sequence = |amount| {
        completed(filament_exact::form(
            &CollectionType::new(CollectionKind::Sequence, carried_integer(), None),
            vec![Value::Quantity(quantity(amount, unit_u()))],
            &bounds,
            &storage,
        ))
    };
    assert_eq!(collection_equality.schedule(), EqualitySchedule::Plan);
    assert!(matches!(
        collection_equality.evaluate(
            &environment,
            &held_sequence(2),
            &held_sequence(2),
            &bounds,
            &storage
        ),
        Outcome::Completed(true)
    ));
    assert!(matches!(
        collection_equality.evaluate(
            &environment,
            &held_sequence(2),
            &held_sequence(1),
            &bounds,
            &storage
        ),
        Outcome::Completed(false)
    ));

    let other_rounding = || carried_integer_with(RoundingMode::NearestEven);
    assert_eq!(
        check(
            &environment,
            &table,
            typed(carried_integer()),
            typed(other_rounding()),
        )
        .err(),
        Some(IllTypedCause::TypeMismatch)
    );
    assert!(!conv(&carried_integer(), &other_rounding(), &scope));
    assert!(!conv(&other_rounding(), &carried_integer(), &scope));
    assert!(!conv(
        &ValueType::Quantity(unit_u()),
        &carried_integer(),
        &scope
    ));
    assert!(!conv(
        &carried_integer(),
        &ValueType::Quantity(unit_u()),
        &scope
    ));
}

// --------------------------------------------------------------- AC-16

fn sealed_environment(positions: Vec<ValueType>) -> TypeEnvironment {
    let mut environment = TypeEnvironment::bounded(
        [CompositeDeclaration::new(
            key(1),
            "Shape",
            CompositeShape::Union(vec![UnionMemberDeclaration::resolved(
                common::identifier("Only"),
                positions,
            )]),
        )],
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap();
    environment
        .seal_union_verified(
            key(1),
            key(40),
            vec![member(key(40), "Only")],
            &common::bounds(),
            &common::storage(),
        )
        .unwrap();
    environment
}

#[trace("TC-927", "FR-127-AC-16")]
#[test]
fn runtime_type_and_same_type_descend_map_links() {
    let sealed = sealed_environment(vec![]);
    let handle = || ValueType::Composite(key(1));
    let final_key = || ValueType::Composite(key(40));
    // A sealed handle resolves to its final key under a map, keeping the bound.
    for b in [None, bound(0, 4), bound(1, 3)] {
        assert_eq!(
            rt(&sealed, &map_of(handle(), b)),
            Some(map_of(final_key(), b))
        );
    }
    assert_eq!(
        rt(&sealed, &common::option(map_of(handle(), bound(1, 3)))),
        Some(common::option(map_of(final_key(), bound(1, 3))))
    );
    assert_eq!(
        rt(
            &sealed,
            &map_of(sequence_of(map_of(handle(), bound(2, 3))), None)
        ),
        Some(map_of(sequence_of(map_of(final_key(), bound(2, 3))), None))
    );
    // An unsealed union under a map has no runtime type.
    let unsealed = TypeEnvironment::bounded(
        [CompositeDeclaration::new(
            key(1),
            "Shape",
            CompositeShape::Union(vec![UnionMemberDeclaration::resolved(
                common::identifier("Only"),
                vec![],
            )]),
        )],
        [],
        filament_semantic_value::declaration::TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .unwrap();
    assert_eq!(rt(&unsealed, &map_of(handle(), None)), None);
    assert_eq!(
        rt(&unsealed, &common::option(map_of(handle(), bound(1, 3)))),
        None
    );
    // Leaves resolve to themselves.
    assert_eq!(
        rt(&sealed, &map_of(ValueType::Boolean, bound(0, 1))),
        Some(map_of(ValueType::Boolean, bound(0, 1)))
    );
    assert_eq!(
        rt(&sealed, &bounded(unit_u(), Some(0), Some(1))),
        Some(bounded(unit_u(), Some(0), Some(1)))
    );

    fn same_type(env: &TypeEnvironment, left: &ValueType, right: &ValueType) -> bool {
        env.same_type(left, right, &common::bounds())
            .expect("generous bounds")
    }

    // `same_type` joins handles under a map and compares bound and value type.
    assert!(same_type(
        &sealed,
        &map_of(handle(), bound(0, 4)),
        &map_of(final_key(), bound(0, 4))
    ));
    assert!(same_type(
        &sealed,
        &map_of(handle(), None),
        &map_of(final_key(), None)
    ));
    assert!(!same_type(
        &sealed,
        &map_of(handle(), bound(0, 4)),
        &map_of(final_key(), bound(0, 5))
    ));
    assert!(!same_type(
        &sealed,
        &map_of(handle(), bound(0, u64::MAX)),
        &map_of(final_key(), None)
    ));
    assert!(!same_type(
        &sealed,
        &map_of(handle(), None),
        &map_of(ValueType::Boolean, None)
    ));
    let map_with_key = |key| common::map(MapType::new(key, ValueType::Integer, None).unwrap());
    assert!(same_type(
        &sealed,
        &map_with_key(handle()),
        &map_with_key(final_key())
    ));
    assert!(!same_type(
        &sealed,
        &map_of(handle(), None),
        &sequence_of(handle())
    ));
    assert!(!same_type(
        &sealed,
        &map_of(ValueType::Boolean, None),
        &common::option(ValueType::Boolean)
    ));

    // A bounded quantity is a leaf compared by unit and both bounds.
    let option_bounded = |min, max| common::option(bounded(unit_u(), min, max));
    let base = option_bounded(Some(0), Some(10));
    assert!(same_type(
        &sealed,
        &base,
        &option_bounded(Some(0), Some(10))
    ));
    assert!(!same_type(
        &sealed,
        &base,
        &common::option(ValueType::Quantity(unit_u()))
    ));
    assert!(!same_type(
        &sealed,
        &base,
        &option_bounded(Some(0), Some(20))
    ));
    assert!(!same_type(
        &sealed,
        &base,
        &option_bounded(Some(1), Some(10))
    ));
    assert!(!same_type(&sealed, &base, &option_bounded(None, Some(10))));
    assert!(!same_type(
        &sealed,
        &base,
        &common::option(bounded(unit_v(), Some(0), Some(10)))
    ));
    assert!(same_type(
        &sealed,
        &bounded(unit_u(), None, None),
        &bounded(unit_u(), None, None)
    ));
    assert!(!same_type(
        &sealed,
        &bounded(unit_u(), None, None),
        &ValueType::Quantity(unit_u())
    ));
}

// --------------------------------------------------------------- AC-17

fn quantity_type(min: Option<i64>, max: Option<i64>) -> ValueType {
    bounded(unit_u(), min, max)
}

/// `BoundedQuantity<U>[n/d, ..]`, with a rational minimum and no maximum.
fn half(n: i64, d: i64) -> ValueType {
    common::bounded_quantity(
        BoundedQuantityType::construct(
            unit_u(),
            Some(Quantity::new(
                support::rational_of(integer(n), integer(d)).unwrap(),
                unit_u(),
            )),
            None,
            &common::bounds(),
            &common::storage(),
        )
        .unwrap(),
    )
}

struct Bounded {
    result: Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>>,
    spent: u64,
    link: MembershipLocus,
    at: MembershipLocus,
}

/// Admit `Option` with retained payload `actual` against `Option<expected>`
/// under magnitude ceiling `limit`, an event ceiling of `events` and `cancel`.
fn bounded_walk(expected: Make, actual: Make, limit: u64, events: u64, cancel: &Cancel) -> Bounded {
    let environment = environment();
    let mut arena = MembershipPathArena::new().unwrap();
    let (at, link) = root_loci(&mut arena, 7);
    let mut budget = SuppliedMembershipBudget::new(events);
    let value = empty_option(actual());
    let result = environment.admit_supplied_bounded_numeric::<InvalidMembershipCause>(
        &common::option(expected()),
        &value,
        &mut arena,
        at,
        &mut budget,
        &common::bounds_with(cancel),
        &common::storage(),
        limit,
    );
    Bounded {
        result,
        spent: budget.spent(),
        link,
        at,
    }
}

fn mismatch(walk: &Bounded) -> Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>> {
    Err(BoundedSuppliedAdmissionError::Admission(
        SuppliedAdmissionError::Invalid {
            cause: InvalidMembershipCause::Type,
            locus: walk.link,
        },
    ))
}

fn oversize(
    endpoint: QuantityBoundEndpoint,
    walk: &Bounded,
) -> Result<(), BoundedSuppliedAdmissionError<InvalidMembershipCause>> {
    Err(BoundedSuppliedAdmissionError::QuantityBoundSize {
        endpoint,
        measured_bits: 9,
        limit_bits: 8,
        locus: walk.link,
    })
}

const FITS: i64 = 255;
const TOO_BIG: i64 = 256;

type Pair = (fn() -> ValueType, fn() -> ValueType);

/// Equal bounds complete; a differing minimum, maximum, presence or unit is a
/// mismatch, and presence or unit measures nothing.
#[trace("TC-927", "FR-127-AC-17")]
#[test]
fn bounded_quantity_link_equal_and_differing_bounds() {
    let cancel = Cancel::new();
    let base = || quantity_type(Some(0), Some(100));
    let equal = bounded_walk(&base, &|| quantity_type(Some(0), Some(100)), 64, 2, &cancel);
    assert_eq!(equal.result, Ok(()));
    assert_eq!(equal.spent, 2);
    let at_minimum = bounded_walk(&base, &|| quantity_type(Some(1), Some(100)), 64, 2, &cancel);
    assert_eq!(at_minimum.result, mismatch(&at_minimum));
    let at_maximum = bounded_walk(&base, &|| quantity_type(Some(0), Some(101)), 64, 2, &cancel);
    assert_eq!(at_maximum.result, mismatch(&at_maximum));
    // Fractions are compared exactly.
    let reduced = bounded_walk(&|| half(1, 2), &|| half(2, 4), 64, 2, &cancel);
    assert_eq!(reduced.result, Ok(()));
    let unequal = bounded_walk(&|| half(1, 2), &|| half(1, 3), 64, 2, &cancel);
    assert_eq!(unequal.result, mismatch(&unequal));

    // Presence and unit differ: a mismatch with no magnitude measured, even
    // when a bound is above the ceiling.
    let pairs: [Pair; 6] = [
        (
            || quantity_type(Some(0), Some(1)),
            || quantity_type(Some(0), None),
        ),
        (
            || quantity_type(Some(0), None),
            || quantity_type(None, Some(0)),
        ),
        (
            || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            || quantity_type(Some(TOO_BIG), None),
        ),
        (
            || quantity_type(None, Some(TOO_BIG)),
            || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
        ),
        (
            || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            || bounded(unit_v(), Some(TOO_BIG), Some(TOO_BIG)),
        ),
        (
            || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            || ValueType::Quantity(unit_u()),
        ),
    ];
    for (expected, actual) in pairs {
        let walk = bounded_walk(&expected, &actual, 8, 2, &cancel);
        assert_eq!(
            walk.result,
            mismatch(&walk),
            "{:?} / {:?}",
            expected(),
            actual()
        );
        assert_eq!(walk.spent, 2);
    }
}

#[trace("TC-927", "FR-127-AC-17")]
#[test]
fn bounded_quantity_link_ceiling_is_exact_and_ordered() {
    let cancel = Cancel::new();
    // A bound of exactly the ceiling completes.
    let fits = || quantity_type(Some(FITS), Some(FITS));
    let walk = bounded_walk(&fits, &fits, 8, 2, &cancel);
    assert_eq!(walk.result, Ok(()));
    let negative = || quantity_type(Some(-FITS), Some(FITS));
    assert_eq!(
        bounded_walk(&negative, &negative, 8, 2, &cancel).result,
        Ok(())
    );
    // One bit over, on each endpoint alone.
    let cases: [(Pair, QuantityBoundEndpoint); 8] = [
        (
            (
                || quantity_type(Some(TOO_BIG), Some(1)),
                || quantity_type(Some(1), Some(1)),
            ),
            QuantityBoundEndpoint::ExpectedMinimum,
        ),
        (
            (
                || quantity_type(Some(1), Some(TOO_BIG)),
                || quantity_type(Some(1), Some(1)),
            ),
            QuantityBoundEndpoint::ExpectedMaximum,
        ),
        (
            (
                || quantity_type(Some(1), Some(1)),
                || quantity_type(Some(TOO_BIG), Some(1)),
            ),
            QuantityBoundEndpoint::ActualMinimum,
        ),
        (
            (
                || quantity_type(Some(1), Some(1)),
                || quantity_type(Some(1), Some(TOO_BIG)),
            ),
            QuantityBoundEndpoint::ActualMaximum,
        ),
        // Several over: the stable order names the first.
        (
            (
                || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
                || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            ),
            QuantityBoundEndpoint::ExpectedMinimum,
        ),
        (
            (
                || quantity_type(Some(1), Some(TOO_BIG)),
                || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            ),
            QuantityBoundEndpoint::ExpectedMaximum,
        ),
        (
            (
                || quantity_type(Some(1), Some(1)),
                || quantity_type(Some(TOO_BIG), Some(TOO_BIG)),
            ),
            QuantityBoundEndpoint::ActualMinimum,
        ),
        (
            (
                || quantity_type(Some(-TOO_BIG), None),
                || quantity_type(Some(1), None),
            ),
            QuantityBoundEndpoint::ExpectedMinimum,
        ),
    ];
    for ((expected, actual), endpoint) in cases {
        let walk = bounded_walk(&expected, &actual, 8, 2, &cancel);
        assert_eq!(
            walk.result,
            oversize(endpoint, &walk),
            "{:?} / {:?}",
            expected(),
            actual()
        );
        assert_eq!(walk.spent, 2, "the event is charged once");
    }
    // The denominator counts: a part above the ceiling is oversized.
    let fraction = |denominator: i64| {
        common::bounded_quantity(
            BoundedQuantityType::construct(
                unit_u(),
                Some(Quantity::new(
                    support::rational_of(integer(1), integer(denominator)).unwrap(),
                    unit_u(),
                )),
                None,
                &common::bounds(),
                &common::storage(),
            )
            .unwrap(),
        )
    };
    let walk = bounded_walk(&|| fraction(TOO_BIG + 1), &|| fraction(3), 8, 2, &cancel);
    assert_eq!(
        walk.result,
        oversize(QuantityBoundEndpoint::ExpectedMinimum, &walk)
    );
    assert_eq!(
        bounded_walk(&|| fraction(FITS), &|| fraction(FITS), 8, 2, &cancel).result,
        Ok(())
    );
}

#[trace("TC-927", "FR-127-AC-17")]
#[test]
fn bounded_quantity_link_without_a_ceiling_needs_one_only_for_a_bound_pair() {
    let environment = environment();
    let walk = |expected: Make, actual: Make| option_walk(&environment, expected, actual);
    let present = || quantity_type(Some(0), Some(100));
    let unsupported = walk(&present, &present);
    assert_eq!(
        unsupported.result,
        Err(SuppliedAdmissionError::UnsupportedHelper {
            family: UnsupportedHelperFamily::NumericDomain,
            locus: link(&unsupported.root, 0),
        })
    );
    // After the one TypeLinkComparison event, before any measurement.
    assert_eq!(unsupported.spent, 2);
    let one_side = || quantity_type(Some(0), None);
    let unsupported = walk(&one_side, &one_side);
    assert!(matches!(
        unsupported.result,
        Err(SuppliedAdmissionError::UnsupportedHelper { .. })
    ));
    // A mismatch of presence or unit is decided without a ceiling.
    let differing = walk(&present, &one_side);
    assert_eq!(
        differing.result,
        invalid(InvalidMembershipCause::Type, link(&differing.root, 0))
    );
    // No bounds at all: equal units are the same type.
    let open = || quantity_type(None, None);
    let same = walk(&open, &open);
    assert_eq!(same.result, Ok(()));
    assert_eq!(same.spent, 2);
}

#[trace("TC-927", "FR-127-AC-17")]
#[test]
fn bounded_quantity_link_event_denial_and_cancellation_keep_their_causes() {
    let huge = || quantity_type(Some(TOO_BIG), Some(TOO_BIG));
    // A denied event at N - 1 measures nothing and the spend stays N - 1.
    let denied = bounded_walk(&huge, &huge, 8, 1, &Cancel::new());
    assert!(matches!(
        denied.result,
        Err(BoundedSuppliedAdmissionError::Admission(
            SuppliedAdmissionError::Limit {
                ceiling: 1,
                spent: 1,
                requested: 1,
                ..
            }
        ))
    ));
    assert_eq!(denied.spent, 1);
    let denied = bounded_walk(&huge, &huge, 8, 0, &Cancel::new());
    assert!(matches!(
        denied.result,
        Err(BoundedSuppliedAdmissionError::Admission(
            SuppliedAdmissionError::Limit { spent: 0, .. }
        ))
    ));
    // N events complete.
    let fits = || quantity_type(Some(1), Some(2));
    let walk = bounded_walk(&fits, &fits, 8, 2, &Cancel::new());
    assert_eq!(walk.result, Ok(()));
    assert_eq!(walk.spent, 2);

    // Pre-cancellation beats an oversized bound and keeps the original cause.
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let walk = bounded_walk(&huge, &huge, 8, 2, &cancel);
    assert_eq!(
        walk.result,
        Err(BoundedSuppliedAdmissionError::Admission(
            SuppliedAdmissionError::Stopped {
                stop: Stop::Cancelled {
                    cause: CancelCause::Deadline
                },
                locus: walk.at,
            }
        ))
    );
    assert_eq!(walk.spent, 0);
}

/// An oversized quantity bound names its side and bound on the wire.
#[trace("TC-927", "FR-127-AC-17")]
#[test]
fn quantity_bound_endpoints_have_distinct_wire_spellings() {
    use filament_semantic_value::supplied_stop::SuppliedNumericOperand;
    let spellings = [
        (
            QuantityBoundEndpoint::ExpectedMinimum,
            "type-link-expected-minimum",
        ),
        (
            QuantityBoundEndpoint::ExpectedMaximum,
            "type-link-expected-maximum",
        ),
        (
            QuantityBoundEndpoint::ActualMinimum,
            "type-link-actual-minimum",
        ),
        (
            QuantityBoundEndpoint::ActualMaximum,
            "type-link-actual-maximum",
        ),
    ];
    for (endpoint, spelling) in spellings {
        assert_eq!(
            SuppliedNumericOperand::QuantityBound(endpoint).as_str(),
            spelling
        );
    }
}

// ------------------------------------------------------- support checks

/// The fixture's expectations about the kernel the tests lean on.
#[test]
fn fixture_variants_are_distinct() {
    assert_ne!(variant(1), variant(2));
    assert_ne!(unit_u(), unit_v());
    assert_ne!(bounded(unit_u(), None, None), ValueType::Quantity(unit_u()));
    assert_eq!(
        map_of(ValueType::Boolean, None),
        map_of(ValueType::Boolean, None)
    );
}
