// SPDX-License-Identifier: AGPL-3.0-or-later
//! External reader/consumer fixtures; these supply already-admitted witnesses.

mod common;

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, GrantRequest, PreflightStop, SelectedAccount,
};
use filament_exact::{
    EnumMember, EnumShape, Integer, LimitKind, Location, Origin, Outcome, Quantity, Rational, Role,
    ScalarLimits, TextProfile, TextType, UnitId, Value, ValueType, VariantId,
};
use filament_semantic_value::declaration::{
    CheckedEquality, CompositeDeclaration, CompositeShape, EqualityDecisionDescriptor,
    EqualityEnumDeclarationDescriptor, EqualityEnumMemberDescriptor, EqualityOperand,
    EqualityOperator, EqualitySchedule, EqualityUnitDescriptor, EqualityUnitEdgeDescriptor,
    EqualityUnitForm, TypeEnvironment,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::reader_admission::{
    mint_admitted_equality_decision, AffineStep, EqualityMaterializationError,
    EqualityMaterializationLocus, ReaderSeal,
};
use ix_trace_rs::trace;

fn reader_limits(work: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: 1_000_000,
        decimal_digits: 1_000_000,
        scale_expansion: 1_000_000,
        text_input_bytes: 1_000_000,
        text_scalars: 1_000_000,
        normalized_scalars: 1_000_000,
        unit_edges: 1_000_000,
        value_occurrences: 1_000_000,
        work_units: work,
        result_units: 1_000_000,
        projection_bytes: 0,
    }
}

fn mint_fixture(
    descriptor: EqualityDecisionDescriptor,
    work: u64,
) -> Result<
    filament_semantic_value::declaration::AdmittedEqualityDecision,
    EqualityMaterializationError,
> {
    mint_admitted_equality_decision(
        ReaderSeal,
        descriptor,
        &mut common::construction_account(work, 1_000_000).cursor(),
        &common::construction_event,
    )
}

fn grant_prefix(cursor: &mut Cursor<'_>) {
    filament_semantic_value::accounting::grant(
        cursor,
        GrantRequest {
            event: common::construction_event(0),
            next_pending: common::construction_event(1),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    )
    .unwrap();
}
fn rational(n: i64) -> Rational {
    Rational::from_integer(Integer::from(n))
}
fn descriptor() -> EqualityDecisionDescriptor {
    EqualityDecisionDescriptor {
        location: Location::new(common::node(99), Origin::new(Role::new("claim"), 7)),
        operator: EqualityOperator::Equal,
        left: EqualityOperand::typed(ValueType::Boolean),
        right: EqualityOperand::typed(ValueType::Boolean),
        schedule: EqualitySchedule::Plan,
        units: vec![],
        enum_declarations: vec![],
        enum_members: vec![],
    }
}

#[trace("IR-1223")]
#[test]
fn plan_adoption_keeps_provenance_operator_and_source_order() {
    let mut original = descriptor();
    original.operator = EqualityOperator::NotEqual;
    let decision = mint_fixture(original.clone(), 10_000).unwrap();
    assert_eq!(decision.application(), original.location.node());
    assert_eq!(decision.occurrence().role().as_str(), "claim");
    assert_eq!(decision.occurrence().ordinal(), 7);
    assert_eq!(decision.location(), &original.location);
    assert_eq!(decision.operator(), EqualityOperator::NotEqual);
    assert_eq!(decision.left().source(), &ValueType::Boolean);
    assert_eq!(decision.left().target(), None);
    assert_eq!(decision.right(), &original.right);
    assert_eq!(decision.schedule(), EqualitySchedule::Plan);
    assert!(decision.units().is_empty());
    let equality = CheckedEquality::from_admitted_decision(&decision);
    assert_eq!(
        equality
            .evaluate(
                &TypeEnvironment::default(),
                &Value::Boolean(false),
                &Value::Boolean(true),
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
    original.location = Location::new(common::node(100), decision.occurrence().clone());
    let other = mint_fixture(original, 10_000).unwrap();
    assert_ne!(
        decision, other,
        "equal semantics at distinct occurrences retain distinct provenance"
    );
    assert_eq!(equality, CheckedEquality::from_admitted_decision(&other));
}

#[trace("IR-1223")]
#[test]
fn an_admitted_composite_needs_no_rechecking_environment() {
    let key = common::node(200);
    let environment = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key.clone(),
            "R",
            CompositeShape::Record(vec![]),
        )],
        [],
    )
    .unwrap();
    let operand = EqualityOperand::typed(ValueType::Composite(key.clone()));
    let oracle = environment
        .check_equality(
            EqualityOperator::Equal,
            operand.clone(),
            operand.clone(),
            &EnumMemberIndex::default(),
        )
        .unwrap();
    assert!(TypeEnvironment::default()
        .check_equality(
            EqualityOperator::Equal,
            operand.clone(),
            operand.clone(),
            &EnumMemberIndex::default()
        )
        .is_err());
    let mut original = descriptor();
    original.left = operand.clone();
    original.right = operand;
    let decision = mint_fixture(original, 10_000).unwrap();
    let adopted = CheckedEquality::from_admitted_decision(&decision);
    assert_eq!(
        adopted, oracle,
        "adoption succeeds without having the checking environment"
    );
    let value = environment.record(key, vec![]).unwrap();
    assert_eq!(
        adopted
            .evaluate(
                &environment,
                &value,
                &value,
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event
            )
            .unwrap(),
        Outcome::Completed(true)
    );
}

/// FR-149 admits float-bearing composite equality and collection element
/// types; unlike `String` and `Text` have no common type and are refused as a type mismatch.
#[trace(
    "FSpec-TC-194",
    "FSpec-FR-149-AC-22",
    "FSpec-FR-149-AC-25",
    "FSpec-FR-149-AC-26"
)]
#[test]
fn float_equality_admission_and_string_text_cause_follow_fr149() {
    use filament_exact::{
        CollectionKind, CollectionType, FloatType, IeeeValue, IeeeWidth, Presence, TextProfile,
        TextType,
    };

    let record_key = common::node(201);
    let float = ValueType::Float(FloatType::exact(IeeeWidth::Binary64));
    let environment = TypeEnvironment::new(
        [CompositeDeclaration::new(
            record_key.clone(),
            "FloatRecord",
            CompositeShape::Record(vec![
                filament_semantic_value::declaration::FieldDeclaration::new(
                    "value",
                    float.clone(),
                    Presence::Required,
                ),
            ]),
        )],
        [],
    )
    .expect("float-bearing records are admitted");
    let bare_float = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(float.clone()),
            EqualityOperand::typed(float.clone()),
            &EnumMemberIndex::default(),
        )
        .expect("bare float equality uses the FR-148 numeric schedule");
    assert_eq!(bare_float.schedule(), EqualitySchedule::Float);
    assert_eq!(
        bare_float
            .evaluate(
                &environment,
                &Value::Float(IeeeValue::binary64(0)),
                &Value::Float(IeeeValue::binary64(0x8000_0000_0000_0000)),
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
    let nan = Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0000));
    assert_eq!(
        bare_float
            .evaluate(
                &environment,
                &nan,
                &nan,
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event
            )
            .unwrap(),
        Outcome::Completed(false)
    );
    let record = ValueType::Composite(record_key);
    let equality = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(record.clone()),
            EqualityOperand::typed(record),
            &EnumMemberIndex::default(),
        )
        .expect("float-bearing composite equality is admitted");
    assert_eq!(equality.schedule(), EqualitySchedule::Plan);

    for kind in [
        CollectionKind::Set,
        CollectionKind::Bag,
        CollectionKind::OrderedSet,
    ] {
        let value_type = ValueType::collection(CollectionType::new(kind, float.clone(), None));
        assert_eq!(environment.try_check_type(&value_type), Ok(()));
        assert!(environment
            .check_equality(
                EqualityOperator::Equal,
                EqualityOperand::typed(value_type.clone()),
                EqualityOperand::typed(value_type),
                &EnumMemberIndex::default(),
            )
            .is_ok());
    }

    let text = ValueType::Text(TextType::new(0, 8, TextProfile::Nfc).unwrap());
    let mismatch = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::String),
            EqualityOperand::typed(text),
            &EnumMemberIndex::default(),
        )
        .unwrap_err();
    assert_eq!(mismatch.cause, filament_exact::IllTypedCause::TypeMismatch);
}

/// FR-149-AC-25: runtime equality applies `numericEqual` at a nested float leaf.
#[trace("FSpec-TC-194", "FSpec-FR-149-AC-25")]
#[test]
fn nested_float_record_equality_evaluates_numeric_leaves() {
    use filament_exact::{FieldValue, FloatType, IeeeValue, IeeeWidth, Presence};
    use filament_semantic_value::declaration::FieldDeclaration;

    let record_key = common::node(202);
    let float = ValueType::Float(FloatType::exact(IeeeWidth::Binary64));
    let environment = TypeEnvironment::new(
        [CompositeDeclaration::new(
            record_key.clone(),
            "FloatRecord",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "value",
                float,
                Presence::Required,
            )]),
        )],
        [],
    )
    .expect("float-bearing record is admitted");
    let record_type = ValueType::Composite(record_key.clone());
    let equality = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(record_type.clone()),
            EqualityOperand::typed(record_type),
            &EnumMemberIndex::default(),
        )
        .expect("nested float equality is admitted");
    let record = |bits| {
        environment
            .record(
                record_key.clone(),
                vec![(
                    "value",
                    FieldValue::Present(Value::Float(IeeeValue::binary64(bits))),
                )],
            )
            .expect("record float field is admitted")
    };

    assert_eq!(
        equality
            .evaluate(
                &environment,
                &record(0),
                &record(0x8000_0000_0000_0000),
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
    let nan = 0x7ff8_0000_0000_0000;
    assert_eq!(
        equality
            .evaluate(
                &environment,
                &record(nan),
                &record(nan),
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event
            )
            .unwrap(),
        Outcome::Completed(false)
    );
}

fn text(value: &str, ty: &TextType) -> Value {
    match filament_exact::text_from_str_with_funding(value, ty, &mut |_| {
        Ok::<(), core::convert::Infallible>(())
    })
    .expect("fixture text constructs under an unconditional policy")
    {
        Outcome::Completed(value) => Value::Text(value),
        other => panic!("fixture text must admit: {other:?}"),
    }
}

#[trace("IR-1223")]
#[test]
fn text_schedule_retains_the_original_exact_type_and_normalization_profile() {
    let ty = TextType::new(0, 10, TextProfile::Nfc).unwrap();
    let mut original = descriptor();
    original.left = EqualityOperand::typed(ValueType::Text(ty));
    original.right = original.left.clone();
    original.schedule = EqualitySchedule::Text;
    let decision = mint_fixture(original, 10_000).unwrap();
    assert_eq!(decision.left().source(), &ValueType::Text(ty));
    assert_eq!(decision.schedule(), EqualitySchedule::Text);
    assert_eq!(
        CheckedEquality::from_admitted_decision(&decision)
            .evaluate(
                &TypeEnvironment::default(),
                &text("é", &ty),
                &text("e\u{301}", &ty),
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
}

#[trace("IR-1223")]
#[test]
fn enum_materialization_preserves_utf8_cases_original_ids_positions_and_filter() {
    let declaration = common::node(300);
    let cases = ["e\u{301}", "not an identifier!", "é"];
    let variants: Vec<_> = cases
        .iter()
        .map(|case| VariantId::new(declaration.clone(), *case).unwrap())
        .collect();
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Enum;
    original.left =
        EqualityOperand::typed(ValueType::Enum(EnumShape::new(false, variants.clone())));
    original.right = original.left.clone();
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: cases.iter().map(|case| (*case).to_owned()).collect(),
        });
    original.enum_members = variants
        .iter()
        .enumerate()
        .map(|(position, variant)| EqualityEnumMemberDescriptor {
            variant: variant.clone(),
            declaration: declaration.clone(),
            member: common::node(310 + u64::try_from(position).unwrap()),
            ordered: false,
            position,
            case: cases[position].into(),
        })
        .collect();
    let expected = original.enum_members.clone();
    let decision = mint_fixture(original, 10_000).unwrap();
    assert_eq!(decision.enum_members(), expected);
    assert_eq!(decision.enum_declarations()[0].members(), cases);
    for original in &expected {
        let retained = decision
            .resolved_enum_members()
            .resolve(original.variant.clone())
            .unwrap();
        assert_eq!(retained.declaration(), original.declaration);
        assert_eq!(retained.member(), original.member);
        assert_eq!(retained.position(), original.position);
        assert_eq!(retained.case(), original.case.as_ref());
        assert_eq!(retained.is_ordered(), original.ordered);
        assert_eq!(retained.declaration_members(), cases);
    }
    let foreign = VariantId::new(common::node(999), "foreign").unwrap();
    assert!(decision.resolved_enum_members().resolve(foreign).is_none());
    let equality = CheckedEquality::from_admitted_decision(&decision);
    let first = Value::Enum(EnumMember::new(variants[0].clone(), 0));
    let third = Value::Enum(EnumMember::new(variants[2].clone(), 2));
    assert_eq!(
        equality
            .evaluate(
                &TypeEnvironment::default(),
                &first,
                &first,
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
    assert_eq!(
        equality
            .evaluate(
                &TypeEnvironment::default(),
                &first,
                &third,
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(false)
    );
}

#[trace("FR-131-AC-1")]
#[test]
fn enum_materialization_refuses_ambiguous_same_key_declarations() {
    let key = common::node(800);
    let variant = VariantId::new(key.clone(), "A").unwrap();
    let mut original = descriptor();
    original.enum_declarations = vec![
        EqualityEnumDeclarationDescriptor {
            key: key.clone(),
            ordered: true,
            members: vec!["A".into(), "B".into()],
        },
        EqualityEnumDeclarationDescriptor {
            key: key.clone(),
            ordered: true,
            members: vec!["A".into(), "C".into()],
        },
    ];
    original.enum_members.push(EqualityEnumMemberDescriptor {
        variant: variant.clone(),
        declaration: key,
        member: common::node(801),
        ordered: true,
        position: 0,
        case: "A".into(),
    });
    assert_eq!(
        mint_fixture(original.clone(), 10_000),
        Err(EqualityMaterializationError::IdentityForm {
            locus: EqualityMaterializationLocus::EnumMember { row: 0 }
        })
    );

    original.enum_declarations[1].members = vec!["A".into(), "B".into()];
    let decision = mint_fixture(original, 10_000).expect("identical declarations are unambiguous");
    assert_eq!(
        decision
            .resolved_enum_members()
            .resolve(variant)
            .unwrap()
            .declaration_members(),
        ["A", "B"]
    );
}

fn affine_descriptor() -> EqualityDecisionDescriptor {
    let dimension = common::node(400);
    let source = common::node(401);
    let intermediate = common::node(402);
    let root = common::node(403);
    let source_id = UnitId::declared(source.clone());
    let root_id = UnitId::declared(root.clone());
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Quantity;
    original.left = EqualityOperand::converted(
        ValueType::Quantity(source_id.clone()),
        ValueType::Quantity(root_id.clone()),
    );
    original.right = EqualityOperand::typed(ValueType::Quantity(root_id.clone()));
    original.units = vec![
        EqualityUnitDescriptor {
            id: source_id,
            form: EqualityUnitForm::Declared {
                dimension_node: dimension.clone(),
                dimension_terms: vec![(dimension.clone(), Integer::one())],
                path: vec![
                    EqualityUnitEdgeDescriptor {
                        target: intermediate,
                        scale: rational(2),
                        offset: rational(3),
                    },
                    EqualityUnitEdgeDescriptor {
                        target: root.clone(),
                        scale: rational(5),
                        offset: rational(7),
                    },
                ],
            },
        },
        EqualityUnitDescriptor {
            id: root_id,
            form: EqualityUnitForm::Declared {
                dimension_node: dimension.clone(),
                dimension_terms: vec![(dimension, Integer::one())],
                path: vec![],
            },
        },
    ];
    original
}

#[trace("IR-1223")]
#[test]
fn selected_affine_path_materializes_canonical_without_reselecting_ids_or_conversion() {
    let original = affine_descriptor();
    let rows = original.units.clone();
    let decision = mint_fixture(original, 100_000).unwrap();
    assert_eq!(decision.units(), rows);
    let native = decision.resolved_units().get(rows[0].id.clone()).unwrap();
    let filament_semantic_value::quantity::QuantityUnit::Declared(unit) = native else {
        panic!("declared row");
    };
    assert_eq!(unit.canonical().scale(), &rational(10));
    assert_eq!(unit.canonical().offset(), &rational(22));
    assert_eq!(unit.root(), common::node(403));
    assert_eq!(unit.key(), rows[0].id.declared_key().unwrap().clone());
    let filament_semantic_value::quantity::QuantityUnit::Declared(root_unit) =
        decision.resolved_units().get(rows[1].id.clone()).unwrap()
    else {
        panic!("root declared row");
    };
    assert_eq!(root_unit.key(), rows[1].id.declared_key().unwrap().clone());
    assert_eq!(root_unit.root(), root_unit.key());
    assert!(root_unit.path().is_empty());
    assert_eq!(unit.path().len(), 2);
    assert_eq!(
        decision.left().target(),
        Some(&ValueType::Quantity(rows[1].id.clone()))
    );
    let environment = TypeEnvironment::default().with_units(decision.resolved_units().clone());
    let left = Value::Quantity(Quantity::new(rational(1), rows[0].id.clone()));
    let right = Value::Quantity(Quantity::new(rational(32), rows[1].id.clone()));
    assert_eq!(
        CheckedEquality::from_admitted_decision(&decision)
            .evaluate(
                &environment,
                &left,
                &right,
                &mut common::construction_account(100_000, 100_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
}

/// The converted operand is unretained: the equality retains its Boolean once
/// and a single result unit admits it.
#[trace("FR-137-AC-7")]
#[test]
fn converted_quantity_equality_retains_once_for_its_boolean() {
    let original = affine_descriptor();
    let rows = original.units.clone();
    let decision = mint_fixture(original, 100_000).unwrap();
    let environment = TypeEnvironment::default().with_units(decision.resolved_units().clone());
    let left = Value::Quantity(Quantity::new(rational(1), rows[0].id.clone()));
    let right = Value::Quantity(Quantity::new(rational(32), rows[1].id.clone()));
    let equality = CheckedEquality::from_admitted_decision(&decision);
    let mut account = common::construction_account(100_000, 1);
    let mut cursor = account.cursor();
    assert_eq!(
        equality
            .evaluate(
                &environment,
                &left,
                &right,
                &mut cursor,
                &common::construction_event
            )
            .unwrap(),
        Outcome::Completed(true)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
}

#[trace("IR-1223")]
#[test]
fn compound_descriptor_keeps_original_identity_dimensions_and_root_powers() {
    let root = common::node(500);
    let dimension = common::node(501);
    let roots = vec![(root.clone(), Integer::from(2_i64))];
    let id = UnitId::compound(roots.clone());
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Quantity;
    original.left = EqualityOperand::typed(ValueType::Quantity(id.clone()));
    original.right = original.left.clone();
    original.units.push(EqualityUnitDescriptor {
        id: id.clone(),
        form: EqualityUnitForm::Compound {
            dimension_terms: vec![(dimension.clone(), Integer::from(2_i64))],
        },
    });
    let decision = mint_fixture(original, 10_000).unwrap();
    assert_eq!(decision.units()[0].id, id);
    let filament_semantic_value::quantity::QuantityUnit::Compound(native) =
        decision.resolved_units().get(id.clone()).unwrap()
    else {
        panic!("compound row");
    };
    assert_eq!(
        native
            .terms()
            .map(|(key, value)| (key, value.clone()))
            .collect::<Vec<_>>(),
        roots
    );
    assert_eq!(
        native
            .dimension()
            .exponents()
            .map(|(key, value)| (key, value.clone()))
            .collect::<Vec<_>>(),
        vec![(dimension, Integer::from(2_i64))]
    );
    let value = Value::Quantity(Quantity::new(rational(3), id));
    let environment = TypeEnvironment::default().with_units(decision.resolved_units().clone());
    assert_eq!(
        CheckedEquality::from_admitted_decision(&decision)
            .evaluate(
                &environment,
                &value,
                &value,
                &mut common::construction_account(10_000, 10_000).cursor(),
                &common::construction_event,
            )
            .unwrap(),
        Outcome::Completed(true)
    );
}

#[trace("IR-1223")]
#[test]
fn materialization_shares_remaining_work_and_returns_no_partial_value_at_n_minus_one() {
    use filament_semantic_value::accounting::GrantStop;
    let original = affine_descriptor();
    let mut complete = common::construction_account(100_000, 0);
    let mut cursor = complete.cursor();
    grant_prefix(&mut cursor);
    let prefix = cursor.snapshot().consumed(LimitKind::WorkUnits).unwrap();
    mint_admitted_equality_decision(
        ReaderSeal,
        original.clone(),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap();
    let total = cursor.snapshot().consumed(LimitKind::WorkUnits).unwrap();
    assert!(total > prefix);
    let mut exact = common::construction_account(total, 0);
    let mut cursor = exact.cursor();
    grant_prefix(&mut cursor);
    assert!(mint_admitted_equality_decision(
        ReaderSeal,
        original.clone(),
        &mut cursor,
        &common::construction_event
    )
    .is_ok());
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(total)
    );
    let mut short = common::construction_account(total - 1, 0);
    let mut cursor = short.cursor();
    grant_prefix(&mut cursor);
    let error = mint_admitted_equality_decision(
        ReaderSeal,
        original,
        &mut cursor,
        &common::construction_event,
    )
    .unwrap_err();
    let EqualityMaterializationError::Accounting {
        cause:
            GrantStop::Commit {
                result: AdmissionResult::Denied(denial),
                pending,
                paid,
            },
        locus,
    } = error
    else {
        panic!("typed resource failure");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(denial.denied.limit, total - 1);
    assert_eq!(denial.event.kind, filament_exact::accounting_v2::EventKind::Span);
    assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(total - 1));
    assert_eq!(paid, cursor.snapshot());
    assert_eq!(&pending, cursor.pending());
    assert_eq!(locus, EqualityMaterializationLocus::Decision);
}

#[trace("IR-1223")]
#[test]
fn rational_growth_refuses_before_the_first_unpaid_fold_operation() {
    use filament_exact::{RationalArithmeticV2Error, RationalV2Error};
    use filament_semantic_value::declaration::CheckedExactError;
    let mut limits = reader_limits(100_000);
    limits.integer_bits = 2;
    let mut bounded = SelectedAccount::new(limits, common::construction_event(0)).unwrap();
    let mut cursor = bounded.cursor();
    let error = mint_admitted_equality_decision(
        ReaderSeal,
        affine_descriptor(),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap_err();
    let EqualityMaterializationError::Exact {
        cause:
            CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Normalization(
                RationalV2Error::Preflight(PreflightStop::Denied(denial)),
            )),
        locus,
        pending,
        paid,
    } = error
    else {
        panic!("typed rational growth refusal");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(paid, cursor.snapshot());
    assert_eq!(&pending, cursor.pending());
    assert_eq!(
        locus,
        EqualityMaterializationLocus::Edge {
            row: 0,
            edge: 0,
            step: AffineStep::Scale
        }
    );
}

#[trace("IR-1223")]
#[test]
fn each_unpaid_affine_event_keeps_its_original_typed_locus() {
    use filament_exact::{RationalArithmetic, RationalArithmeticV2Error, RationalV2Error};
    use filament_semantic_value::declaration::CheckedExactError;
    // The first unit row, identity lookup and dimension term each grant one
    // work unit. Each edge adds one before its three Exact schedules.
    let mut work = 3;
    for (edge, step, left, right) in [
        (0, AffineStep::Scale, 2, 1),
        (0, AffineStep::OffsetScale, 2, 0),
        (0, AffineStep::OffsetAdd, 0, 3),
        (1, AffineStep::Scale, 5, 2),
        (1, AffineStep::OffsetScale, 5, 3),
        (1, AffineStep::OffsetAdd, 15, 7),
    ] {
        if step == AffineStep::Scale {
            work += 1;
        }
        let mut denied = common::construction_account(work, 0);
        let mut cursor = denied.cursor();
        let error = mint_admitted_equality_decision(
            ReaderSeal,
            affine_descriptor(),
            &mut cursor,
            &common::construction_event,
        )
        .unwrap_err();
        let EqualityMaterializationError::Exact {
            cause:
                CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Normalization(
                    RationalV2Error::Admission(AdmissionResult::Denied(denial)),
                )),
            locus,
            pending,
            paid,
        } = error
        else {
            panic!("typed original denial");
        };
        assert_eq!(denial.denied.counter, Counter::Work);
        assert_eq!(paid, cursor.snapshot());
        assert_eq!(paid.consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(&pending, cursor.pending());
        assert_eq!(
            locus,
            EqualityMaterializationLocus::Edge { row: 0, edge, step }
        );
        let (left, right) = (rational(left), rational(right));
        let operation = if step == AffineStep::OffsetAdd {
            RationalArithmetic::Add(&left, &right)
        } else {
            RationalArithmetic::Multiply(&left, &right)
        };
        work += filament_exact::rational_arithmetic_unretained_v2_grants(operation).unwrap();
    }
}

#[trace("IR-1223")]
#[test]
fn a_long_retained_path_materializes_on_a_small_stack_without_a_depth_cap() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let count = 2_048_u64;
            let root = common::node(10_000 + count);
            let source = common::node(10_000);
            let id = UnitId::declared(source.clone());
            let mut original = descriptor();
            original.schedule = EqualitySchedule::Quantity;
            original.left = EqualityOperand::typed(ValueType::Quantity(id.clone()));
            original.right = original.left.clone();
            let path: Vec<_> = (1..=count)
                .map(|n| EqualityUnitEdgeDescriptor {
                    target: common::node(10_000 + n),
                    scale: rational(1),
                    offset: rational(0),
                })
                .collect();
            original.units.push(EqualityUnitDescriptor {
                id: id.clone(),
                form: EqualityUnitForm::Declared {
                    dimension_node: common::node(9_998),
                    dimension_terms: vec![(common::node(9_998), Integer::one())],
                    path: path.clone(),
                },
            });
            let decision = mint_fixture(original, 1_000_000).unwrap();
            let EqualityUnitForm::Declared { path: retained, .. } = &decision.units()[0].form
            else {
                panic!("declared");
            };
            assert_eq!(retained, &path);
            let filament_semantic_value::quantity::QuantityUnit::Declared(native) =
                decision.resolved_units().get(id).unwrap()
            else {
                panic!("declared");
            };
            assert_eq!(native.root(), root);
            assert_eq!(native.canonical().scale(), &rational(1));
            assert_eq!(native.canonical().offset(), &rational(0));
            assert_eq!(native.path().len(), usize::try_from(count).unwrap());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[trace("IR-1223")]
#[test]
fn enum_case_copy_respects_the_callers_byte_provision_without_normalizing() {
    use filament_semantic_value::accounting::GrantStop;
    let mut limits = reader_limits(10_000);
    limits.text_input_bytes = 2;
    let declaration = common::node(700);
    let case = "e\u{301}";
    let variant = VariantId::new(declaration.clone(), case).unwrap();
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Enum;
    original.left =
        EqualityOperand::typed(ValueType::Enum(EnumShape::new(false, [variant.clone()])));
    original.right = original.left.clone();
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: vec![case.into()],
        });
    original.enum_members.push(EqualityEnumMemberDescriptor {
        variant,
        declaration,
        member: common::node(701),
        ordered: false,
        position: 0,
        case: case.into(),
    });
    let mut account = SelectedAccount::new(limits, common::construction_event(0)).unwrap();
    let mut cursor = account.cursor();
    let error = mint_admitted_equality_decision(
        ReaderSeal,
        original.clone(),
        &mut cursor,
        &common::construction_event,
    )
    .unwrap_err();
    let EqualityMaterializationError::Accounting {
        cause:
            GrantStop::Preflight {
                stop: PreflightStop::Denied(denial),
                pending,
                paid,
            },
        locus,
    } = error
    else {
        panic!("typed original case-copy refusal");
    };
    assert_eq!(
        denial.denied.counter,
        Counter::Size(LimitKind::TextInputBytes)
    );
    assert_eq!(denial.denied.limit, 2);
    assert_eq!(denial.denied.next, 3);
    assert_eq!(paid, cursor.snapshot());
    assert_eq!(&pending, cursor.pending());
    assert_eq!(locus, EqualityMaterializationLocus::EnumMember { row: 0 });
    limits.text_input_bytes = 3;
    let mut account = SelectedAccount::new(limits, common::construction_event(0)).unwrap();
    let decision = mint_admitted_equality_decision(
        ReaderSeal,
        original,
        &mut account.cursor(),
        &common::construction_event,
    )
    .unwrap();
    assert_eq!(decision.enum_members()[0].case.as_ref(), case);
    assert_eq!(
        decision
            .resolved_enum_members()
            .resolve(decision.enum_members()[0].variant.clone())
            .unwrap()
            .case(),
        case
    );
}

#[trace("IR-1223")]
#[test]
fn materialization_codes_have_a_closed_round_trip_catalog() {
    use filament_semantic_value::reader_admission::EqualityMaterializationCode as Code;
    assert_eq!(
        Code::ALL.map(Code::as_str),
        [
            "resource",
            "arithmetic",
            "allocation",
            "capacity",
            "identity_form"
        ]
    );
    for code in Code::ALL {
        assert_eq!(Code::from_code(code.as_str()), Some(code));
    }
    for unknown in ["", "RESOURCE", "unknown", "capacity "] {
        assert_eq!(Code::from_code(unknown), None);
    }
}

#[trace("IR-1223")]
#[test]
fn a_mismatched_unit_identity_arm_is_a_typed_materialization_failure() {
    use filament_semantic_value::reader_admission::EqualityMaterializationCode;
    for compound_id in [false, true] {
        let mut original = descriptor();
        original.units.push(EqualityUnitDescriptor {
            id: if compound_id {
                UnitId::compound(vec![])
            } else {
                UnitId::declared(common::node(700))
            },
            form: if compound_id {
                EqualityUnitForm::Declared {
                    dimension_node: common::node(701),
                    dimension_terms: vec![],
                    path: vec![],
                }
            } else {
                EqualityUnitForm::Compound {
                    dimension_terms: vec![],
                }
            },
        });
        let error = mint_fixture(original, 100).unwrap_err();
        assert_eq!(error.code(), EqualityMaterializationCode::IdentityForm);
        assert_eq!(
            error,
            EqualityMaterializationError::IdentityForm {
                locus: EqualityMaterializationLocus::Unit { row: 0 },
            }
        );
    }
}

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
#[error("original caller cancelled native event {0}")]
struct NativeCancelled(usize);

fn native_descriptor() -> EqualityDecisionDescriptor {
    let mut original = affine_descriptor();
    // A cold 129-bit term exercises the actual five-u32 copy block. It is
    // already admitted input; the mint retains its identity rather than
    // recomputing a dimension or changing its scalar policy.
    let EqualityUnitForm::Declared {
        dimension_terms, ..
    } = &mut original.units[0].form
    else {
        unreachable!("declared fixture")
    };
    dimension_terms[0].1 = Integer::one().shifted_left(128);
    let key = common::node(880);
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: key.clone(),
            ordered: true,
            members: vec!["e\u{301}".into(), "é".into()],
        });
    original.enum_members.push(EqualityEnumMemberDescriptor {
        variant: VariantId::new(key.clone(), "e\u{301}").unwrap(),
        declaration: key,
        member: common::node(881),
        ordered: true,
        position: 0,
        case: "e\u{301}".into(),
    });
    original
}

fn declaration_prefix_descriptor() -> EqualityDecisionDescriptor {
    let mut original = descriptor();
    original.enum_declarations = (0..3)
        .map(|row| EqualityEnumDeclarationDescriptor {
            key: common::node(900 + row),
            ordered: true,
            members: vec!["one".into()],
        })
        .collect();
    original
}

#[trace("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_mint_late_child_denial_initializes_only_the_written_declaration_prefix() {
    use filament_exact::ValueFundingRequest;
    use filament_semantic_value::enumeration::EnumDeclaration;
    use filament_semantic_value::reader_admission::{
        mint_admitted_equality_decision_with_funding, EqualityMaterializationFundingError,
    };
    let mut initialized = 17;
    let mut slots = Vec::with_capacity(8);
    let mut scalar = common::construction_account(100, 0);
    let mut cursor = scalar.cursor();
    let result = mint_admitted_equality_decision_with_funding(
        ReaderSeal,
        declaration_prefix_descriptor(),
        &mut cursor,
        &common::construction_event,
        &mut |locus, request| {
            if let ValueFundingRequest::InitializePayload {
                initialized_bytes, ..
            } = request
            {
                initialized += initialized_bytes;
                slots.push((locus, initialized_bytes));
            }
            if locus == (EqualityMaterializationLocus::EnumDeclaration { row: 1, case: None })
                && matches!(request, ValueFundingRequest::Reserve { .. })
            {
                fsv_failing_allocator::arm(0);
                Err(NativeCancelled(73))
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(
        fsv_failing_allocator::disarm(),
        None,
        "no allocation follows the declined child block"
    );
    assert_eq!(
        result,
        Err(EqualityMaterializationFundingError::Caller {
            locus: EqualityMaterializationLocus::EnumDeclaration { row: 1, case: None },
            cause: NativeCancelled(73),
        })
    );
    assert_eq!(
        slots,
        [(
            EqualityMaterializationLocus::EnumDeclaration { row: 0, case: None },
            core::mem::size_of::<EnumDeclaration>()
        )]
    );
    assert_eq!(
        initialized,
        17 + core::mem::size_of::<EnumDeclaration>(),
        "unused reserved declaration capacity is not initialized ownership"
    );
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(4),
        "both reached declarations and their cases are committed visits"
    );
}

#[trace("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_mint_failed_capacity_block_initializes_no_declaration_slots() {
    use filament_exact::ValueFundingRequest;
    use filament_semantic_value::enumeration::EnumDeclaration;
    use filament_semantic_value::reader_admission::{
        mint_admitted_equality_decision_with_funding, EqualityMaterializationFundingError,
    };
    let input = declaration_prefix_descriptor();
    let mut initialized = 0;
    let mut scalar = common::construction_account(100, 0);
    let mut cursor = scalar.cursor();
    fsv_failing_allocator::arm(0);
    let result = mint_admitted_equality_decision_with_funding(
        ReaderSeal,
        input,
        &mut cursor,
        &common::construction_event,
        &mut |_, request| {
            if let ValueFundingRequest::InitializePayload {
                initialized_bytes, ..
            } = request
            {
                initialized += initialized_bytes;
            }
            Ok::<_, NativeCancelled>(())
        },
    );
    let denied =
        fsv_failing_allocator::disarm().expect("the real reserved declaration block was reached");
    assert_eq!(denied, 3 * core::mem::size_of::<EnumDeclaration>());
    assert_eq!(
        initialized, 0,
        "reserving or failing capacity cannot claim any declaration writes"
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.pending(), &common::construction_event(0));
    assert_eq!(
        result,
        Err(EqualityMaterializationFundingError::Materialization(
            EqualityMaterializationError::Allocation {
                locus: EqualityMaterializationLocus::EnumDeclaration { row: 0, case: None },
                requested: denied,
            }
        ))
    );
}

#[trace("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn funded_mint_keeps_the_original_cursor_and_stops_before_every_declined_event() {
    use filament_exact::ValueFundingRequest;
    use filament_semantic_value::reader_admission::{
        mint_admitted_equality_decision_with_funding, EqualityMaterializationFundingError,
    };
    let template = native_descriptor();
    let mut ordinary = common::construction_account(1_000_000, 0);
    let mut ordinary_cursor = ordinary.cursor();
    grant_prefix(&mut ordinary_cursor);
    let expected = mint_admitted_equality_decision(
        ReaderSeal,
        template.clone(),
        &mut ordinary_cursor,
        &common::construction_event,
    )
    .unwrap();
    let mut supplied = common::construction_account(1_000_000, 0);
    let mut supplied_cursor = supplied.cursor();
    grant_prefix(&mut supplied_cursor);
    let mut trace = Vec::with_capacity(100_000);
    let actual = mint_admitted_equality_decision_with_funding(
        ReaderSeal,
        template.clone(),
        &mut supplied_cursor,
        &common::construction_event,
        &mut |locus, request| {
            trace.push((locus, request));
            Ok::<_, NativeCancelled>(())
        },
    )
    .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(supplied_cursor.snapshot(), ordinary_cursor.snapshot());
    assert_eq!(supplied_cursor.pending(), ordinary_cursor.pending());
    assert!(trace.iter().any(|(_, r)| matches!(
        r,
        ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: 5
        }
    )));
    assert!(trace
        .iter()
        .any(|(_, r)| matches!(r, ValueFundingRequest::Reserve { bytes: 20 })));
    assert!(trace
        .iter()
        .any(|(l, _)| matches!(l, EqualityMaterializationLocus::EnumMember { row: 0 })));
    assert_eq!(
        trace.last().unwrap().0,
        EqualityMaterializationLocus::EnumMember { row: 0 }
    );
    assert!(trace
        .iter()
        .all(|(locus, _)| *locus != EqualityMaterializationLocus::Decision));
    // The ledger already contains an admitted prefix. Each replay cancels at
    // a real owner's event; the callback is also an allocation sentinel.
    for denied in 0..trace.len() {
        let input = template.clone();
        let mut account = common::construction_account(1_000_000, 0);
        let mut cursor = account.cursor();
        grant_prefix(&mut cursor);
        let mut visited = 0;
        let mut consumed = 7_u64;
        let result = mint_admitted_equality_decision_with_funding(
            ReaderSeal,
            input,
            &mut cursor,
            &common::construction_event,
            &mut |locus, request| {
                assert_eq!((locus, request), trace[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    fsv_failing_allocator::arm(0);
                    return Err(NativeCancelled(index));
                }
                if let ValueFundingRequest::Work { units } = request {
                    consumed += units;
                }
                Ok(())
            },
        );
        let post_denial_allocation = fsv_failing_allocator::disarm();
        assert_eq!(
            post_denial_allocation, None,
            "native allocation after denied event {denied}"
        );
        assert_eq!(
            result,
            Err(EqualityMaterializationFundingError::Caller {
                locus: trace[denied].0,
                cause: NativeCancelled(denied),
            })
        );
        assert_eq!(visited, denied + 1, "no later visit after cancellation");
        let prefix = trace[..denied]
            .iter()
            .filter_map(|(_, r)| match r {
                ValueFundingRequest::Work { units } => Some(units),
                _ => None,
            })
            .sum::<u64>();
        assert_eq!(
            consumed,
            7 + prefix,
            "the original caller ledger keeps its admitted prefix"
        );
        let paid = cursor.snapshot();
        assert!(paid.consumed(LimitKind::WorkUnits).unwrap() >= 1);
        assert!(
            paid.consumed(LimitKind::WorkUnits)
                <= ordinary_cursor.snapshot().consumed(LimitKind::WorkUnits)
        );
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(0));
    }
}

#[trace("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn funded_mint_owns_every_actual_physical_block_and_preserves_native_allocation_cause() {
    use filament_exact::{
        IntegerReserveError, IntegerSeamV2Error, RationalArithmeticV2Error, RationalReserveError,
        RationalV2Error, ValueCopyV2Error, ValueFundingError, ValueFundingRequest,
    };
    use filament_semantic_value::declaration::CheckedExactError;
    use filament_semantic_value::reader_admission::{
        mint_admitted_equality_decision_with_funding, EqualityMaterializationFundingError,
    };
    let template = native_descriptor();
    let input = template.clone();
    let mut scalar = common::construction_account(1_000_000, 0);
    let mut blocks = 0;
    let complete = mint_admitted_equality_decision_with_funding(
        ReaderSeal,
        input,
        &mut scalar.cursor(),
        &common::construction_event,
        &mut |_, request| {
            if matches!(request, ValueFundingRequest::Reserve { .. }) {
                blocks += 1;
            }
            Ok::<_, NativeCancelled>(())
        },
    );
    assert!(complete.is_ok());
    assert!(blocks > 0);
    for successful in 0..blocks {
        let input = template.clone();
        let mut scalar = common::construction_account(1_000_000, 0);
        let mut observed = 0;
        let mut refused = None;
        let result = mint_admitted_equality_decision_with_funding(
            ReaderSeal,
            input,
            &mut scalar.cursor(),
            &common::construction_event,
            &mut |locus, request| {
                if let ValueFundingRequest::Reserve { bytes } = request {
                    if observed == successful {
                        // Fail the actual block immediately after its native
                        // grant. Cursor scheduling has its own bookkeeping.
                        refused = Some((locus, bytes));
                        fsv_failing_allocator::arm(0);
                    }
                    observed += 1;
                }
                Ok::<_, NativeCancelled>(())
            },
        );
        let failed_bytes =
            fsv_failing_allocator::disarm().expect("actual native block was reached");
        let (locus, requested) = refused.unwrap();
        assert_eq!(
            requested, failed_bytes,
            "actual block size rather than a layout estimate"
        );
        let Err(EqualityMaterializationFundingError::Materialization(error)) = result else {
            panic!("materialization allocation refusal");
        };
        assert_eq!(
            error.code(),
            filament_semantic_value::reader_admission::EqualityMaterializationCode::Allocation
        );
        let (actual_locus, actual_requested) = match error {
            EqualityMaterializationError::Allocation { locus, requested } => (locus, requested),
            EqualityMaterializationError::Exact { locus, cause, .. } => match cause {
                CheckedExactError::IntegerSeam(IntegerSeamV2Error::Kernel(
                    IntegerReserveError::Allocation { requested },
                ))
                | CheckedExactError::ValueCopy(ValueCopyV2Error::Physical(
                    ValueFundingError::Allocation { requested },
                ))
                | CheckedExactError::RationalArithmetic(RationalArithmeticV2Error::Arithmetic(
                    IntegerReserveError::Allocation { requested },
                ))
                | CheckedExactError::RationalArithmetic(
                    RationalArithmeticV2Error::Normalization(RationalV2Error::Kernel(
                        RationalReserveError::Reserve(IntegerReserveError::Allocation {
                            requested,
                        }),
                    )),
                ) => (locus, requested),
                _ => panic!("original Exact allocator refusal: {cause:?}"),
            },
            _ => panic!("original native allocator refusal: {error:?}"),
        };
        assert_eq!((actual_locus, actual_requested), (locus, requested));
        assert_eq!(observed, successful + 1);
    }
}

#[trace("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_enum_comparison_controls_independent_member_payloads_and_preserves_first_stop() {
    use filament_exact::{ComparisonOperator, ValueFundingError};
    use filament_semantic_value::declaration::CheckedValueError;
    use filament_semantic_value::enumeration::{
        compare_enum, compare_enum_with_funding, EnumDeclaration,
    };
    let key = common::node(900);
    let left_decl =
        EnumDeclaration::model_owned(key.clone(), vec!["e\u{301}".into(), "é".into()]).unwrap();
    let right_decl =
        EnumDeclaration::model_owned(key, vec!["e\u{301}".into(), "é".into()]).unwrap();
    let left = left_decl.member("e\u{301}", common::node(901)).unwrap();
    let right = right_decl.member("é", common::node(902)).unwrap();
    let mut ordinary = common::construction_account(100_000, 100_000);
    let mut ordinary_cursor = ordinary.cursor();
    let expected = compare_enum(
        ComparisonOperator::Equal,
        &left,
        &right,
        &mut ordinary_cursor,
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    assert_eq!(expected, Outcome::Completed(false));
    let mut trace = Vec::with_capacity(4096);
    let mut supplied = common::construction_account(100_000, 100_000);
    let mut supplied_cursor = supplied.cursor();
    let result = compare_enum_with_funding(
        ComparisonOperator::Equal,
        &left,
        &right,
        &mut supplied_cursor,
        &common::construction_event,
        &mut |request| {
            trace.push(request);
            Ok::<_, NativeCancelled>(())
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(result, expected);
    assert_eq!(
        ordinary_cursor
            .snapshot()
            .consumed(LimitKind::ValueOccurrences),
        Some(2)
    );
    assert_eq!(
        ordinary_cursor.snapshot().consumed(LimitKind::ResultUnits),
        Some(1)
    );
    assert_eq!(supplied_cursor.snapshot(), ordinary_cursor.snapshot());
    assert!(
        trace.len()
            > left
                .declaration_members()
                .iter()
                .map(String::len)
                .sum::<usize>()
    );
    for denied in 0..trace.len() {
        let mut visited = 0;
        let mut scalar = common::construction_account(100_000, 100_000);
        let mut cursor = scalar.cursor();
        let result = compare_enum_with_funding(
            ComparisonOperator::Equal,
            &left,
            &right,
            &mut cursor,
            &common::construction_event,
            &mut |request| {
                assert_eq!(request, trace[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    fsv_failing_allocator::arm(0);
                    Err(NativeCancelled(index))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert!(
            matches!(result, Err(CheckedValueError::Native(ValueFundingError::Policy(NativeCancelled(index)))) if index == denied)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(visited, denied + 1);
    }
    let different =
        EnumDeclaration::model_owned(common::node(900), vec!["e\u{301}".into(), "other".into()])
            .unwrap();
    let different = different.member("e\u{301}", common::node(901)).unwrap();
    let mut scalar = common::construction_account(0, 0);
    let mut cursor = scalar.cursor();
    assert_eq!(
        compare_enum_with_funding(
            ComparisonOperator::Equal,
            &left,
            &different,
            &mut cursor,
            &common::construction_event,
            &mut |_| Ok::<_, NativeCancelled>(())
        )
        .unwrap(),
        Err(filament_exact::IllTyped {
            cause: filament_exact::IllTypedCause::DistinctEnumDeclarations
        })
    );
    assert_eq!(
        cursor.pending().stream_ordinal,
        0,
        "eligibility is before original semantic charges"
    );
}

#[trace("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn borrowed_runtime_indexes_keep_native_rows_and_stop_before_the_first_comparison() {
    use filament_exact::ValueFundingError;
    use filament_semantic_value::declaration::AdmissionWorkError;
    let original = native_descriptor();
    let id = original.units[0].id.clone();
    let variant = original.enum_members[0].variant.clone();
    let decision = mint_fixture(original, 1_000_000).unwrap();
    let table = decision.resolved_units();
    let expected = table.get(id.clone()).unwrap();
    let actual = table
        .get_with_funding(&id, &mut |_| Ok::<_, NativeCancelled>(()))
        .unwrap()
        .unwrap();
    assert!(
        std::ptr::eq(expected, actual),
        "borrowed lookup lends the existing native row"
    );
    assert_eq!(
        table.get_with_funding(&id, &mut |_| Err(NativeCancelled(7))),
        Err(ValueFundingError::Policy(NativeCancelled(7)))
    );
    let index = decision.resolved_enum_members();
    let expected = index.resolve(variant.clone()).unwrap();
    let actual = index
        .resolve_with_funding(&variant, &mut |_| Ok::<_, NativeCancelled>(()))
        .unwrap()
        .unwrap();
    assert!(std::ptr::eq(expected, actual));
    assert_eq!(
        index.resolve_with_funding(&variant, &mut |_| Err(NativeCancelled(8))),
        Err(ValueFundingError::Policy(NativeCancelled(8)))
    );
    let empty = TypeEnvironment::default();
    assert_eq!(
        empty.admits_with_funding(&ValueType::Boolean, &Value::Boolean(true), &mut |_| Ok::<
            _,
            NativeCancelled,
        >(
            ()
        )),
        Ok(true)
    );
    assert_eq!(
        empty.admits_with_funding(
            &ValueType::Boolean,
            &Value::Integer(Integer::one()),
            &mut |_| Ok::<_, NativeCancelled>(())
        ),
        Ok(false)
    );
    assert!(matches!(
        empty.admits_with_funding(&ValueType::Boolean, &Value::Boolean(true), &mut |_| Err(
            NativeCancelled(9)
        )),
        Err(AdmissionWorkError::Caller(NativeCancelled(9)))
    ));
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_result_units_preserve_normalization_and_admit_each_real_event_and_block() {
    use filament_exact::{ValueFundingError, ValueFundingRequest};
    use filament_semantic_value::quantity::{
        result_unit, result_unit_with_funding, QuantityUnit, UnitOperation,
    };
    let decision = mint_fixture(affine_descriptor(), 1_000_000).unwrap();
    let root_id = decision.units()[1].id.clone();
    let root = decision.resolved_units().get(root_id.clone()).unwrap();
    for operation in [
        UnitOperation::Multiply,
        UnitOperation::Divide,
        UnitOperation::Add,
        UnitOperation::Subtract,
    ] {
        let expected = result_unit(operation, root, root).unwrap();
        let mut trace = Vec::with_capacity(20_000);
        let mut blocks = 0;
        fsv_failing_allocator::begin_counting();
        let actual = result_unit_with_funding(operation, root, root, &mut |request| {
            if matches!(request, ValueFundingRequest::Reserve { .. }) {
                blocks += 1;
            }
            trace.push(request);
            Ok::<_, NativeCancelled>(())
        });
        let physical = fsv_failing_allocator::end_counting();
        let actual = actual.unwrap().unwrap();
        assert_eq!(actual, expected);
        assert!(blocks > 0);
        assert_eq!(
            physical, blocks,
            "every actual normalization/copy block has its own permission"
        );
        match operation {
            UnitOperation::Multiply => {
                let QuantityUnit::Compound(unit) = &actual else {
                    panic!("compound product");
                };
                assert_eq!(
                    unit.terms().collect::<Vec<_>>(),
                    vec![(
                        root_id.declared_key().unwrap().clone(),
                        &Integer::from(2_i64)
                    )]
                );
                assert_eq!(
                    unit.dimension().exponents().collect::<Vec<_>>(),
                    vec![(common::node(400), &Integer::from(2_i64))]
                );
            }
            UnitOperation::Divide => {
                let QuantityUnit::Compound(unit) = &actual else {
                    panic!("compound quotient");
                };
                assert_eq!(
                    unit.terms().count(),
                    0,
                    "zero powers are removed from the sole normalized index"
                );
                assert!(unit.dimension().is_dimensionless());
            }
            UnitOperation::Add | UnitOperation::Subtract => assert_eq!(&actual, root),
        }
        for denied in 0..trace.len() {
            let mut visited = 0;
            let result = result_unit_with_funding(operation, root, root, &mut |request| {
                assert_eq!(request, trace[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    fsv_failing_allocator::arm(0);
                    Err(NativeCancelled(index))
                } else {
                    Ok(())
                }
            });
            assert_eq!(fsv_failing_allocator::disarm(), None);
            assert_eq!(
                result,
                Err(ValueFundingError::Policy(NativeCancelled(denied)))
            );
            assert_eq!(visited, denied + 1);
        }
        for successful in 0..blocks {
            let mut last_bytes = None;
            fsv_failing_allocator::arm(successful);
            let result = result_unit_with_funding(operation, root, root, &mut |request| {
                if let ValueFundingRequest::Reserve { bytes } = request {
                    last_bytes = Some(bytes);
                }
                Ok::<_, NativeCancelled>(())
            });
            let bytes = fsv_failing_allocator::disarm().expect("a real output block was reached");
            assert_eq!(last_bytes, Some(bytes));
            assert_eq!(
                result,
                Err(ValueFundingError::Allocation { requested: bytes })
            );
        }
    }
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn funded_stage_unit_publication_keeps_first_error_and_never_leaves_a_partial_entry() {
    use filament_exact::{ValueFundingError, ValueFundingRequest};
    use filament_semantic_value::quantity::{evaluate_quantity_unit, QuantityOperation, UnitScope};
    let decision = mint_fixture(affine_descriptor(), 1_000_000).unwrap();
    let table = decision.resolved_units();
    let root_id = decision.units()[1].id.clone();
    let value = Quantity::new(rational(3), root_id);
    let resolved = table.resolve(&value).unwrap();
    let (_, formed) = evaluate_quantity_unit(
        QuantityOperation::Multiply(resolved, resolved),
        &mut common::construction_account(1_000_000, 1_000_000).cursor(),
        &common::construction_event,
    )
    .unwrap()
    .unwrap();
    let id = formed.id();
    let mut scope = UnitScope::new(table);
    assert!(scope
        .get_with_funding(&id, &mut |_| Ok::<_, NativeCancelled>(()))
        .unwrap()
        .is_none());
    let input = formed.clone();
    let mut trace = Vec::with_capacity(20_000);
    let mut blocks = 0;
    fsv_failing_allocator::begin_counting();
    let result = scope.form_with_funding(input, &mut |request| {
        if matches!(request, ValueFundingRequest::Reserve { .. }) {
            blocks += 1;
        }
        trace.push(request);
        Ok::<_, NativeCancelled>(())
    });
    let physical = fsv_failing_allocator::end_counting();
    assert_eq!(result, Ok(id.clone()));
    assert_eq!(blocks, physical);
    assert!(blocks > 0);
    assert_eq!(
        scope
            .get_with_funding(&id, &mut |_| Ok::<_, NativeCancelled>(()))
            .unwrap(),
        Some(formed.unit())
    );
    for denied in 0..trace.len() {
        let mut scope = UnitScope::new(table);
        let input = formed.clone();
        let mut visited = 0;
        let result = scope.form_with_funding(input, &mut |request| {
            assert_eq!(request, trace[visited]);
            let index = visited;
            visited += 1;
            if index == denied {
                fsv_failing_allocator::arm(0);
                Err(NativeCancelled(index))
            } else {
                Ok(())
            }
        });
        assert_eq!(fsv_failing_allocator::disarm(), None);
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(NativeCancelled(denied)))
        );
        assert_eq!(visited, denied + 1);
        assert!(scope
            .get_with_funding(&id, &mut |_| Ok::<_, NativeCancelled>(()))
            .unwrap()
            .is_none());
    }
    for successful in 0..blocks {
        let mut scope = UnitScope::new(table);
        let input = formed.clone();
        let mut last = None;
        fsv_failing_allocator::arm(successful);
        let result = scope.form_with_funding(input, &mut |request| {
            if let ValueFundingRequest::Reserve { bytes } = request {
                last = Some(bytes);
            }
            Ok::<_, NativeCancelled>(())
        });
        let bytes =
            fsv_failing_allocator::disarm().expect("actual stage-owned allocation was reached");
        assert_eq!(last, Some(bytes));
        assert_eq!(
            result,
            Err(ValueFundingError::Allocation { requested: bytes })
        );
        assert!(scope
            .get_with_funding(&id, &mut |_| Ok::<_, NativeCancelled>(()))
            .unwrap()
            .is_none());
    }
}

#[trace(
    "FR-137-AC-2",
    "FR-137-AC-4",
    "FR-137-AC-5",
    "FR-137-AC-6",
    "FR-129-AC-1",
    "FR-129-AC-2",
    "FR-129-AC-3"
)]
#[test]
fn native_compound_identity_funds_nested_codec_decimal_probe_and_every_real_block() {
    use core::cell::Cell;
    use filament_canonical::Limits;
    use filament_exact::{ValueFundingError, ValueFundingRequest};
    use filament_semantic_value::unit::{compound_unit_id, compound_unit_id_with_funding};
    let root = common::nested_node();
    let exponent: Integer = "680564733841876926926749214863536422913".parse().unwrap();
    let expected = UnitId::compound(vec![(root.clone(), exponent.clone())]);
    // The owned identity is an independent oracle; the existing byte-limit
    // controls also assert the complete literal canonical node spelling.
    for limits in [Limits::new(4096), Limits::new(36)] {
        let ordinary = compound_unit_id([(&root, &exponent)], limits);
        if limits.max_bytes() == 4096 {
            assert_eq!(ordinary, Ok(expected.clone()));
        } else {
            assert!(ordinary.is_err());
        }
        let next_calls = Cell::new(0);
        let input = || {
            [(&root, &exponent)]
                .into_iter()
                .inspect(|_| next_calls.set(next_calls.get() + 1))
        };
        let mut trace = Vec::with_capacity(50_000);
        let mut blocks = 0;
        fsv_failing_allocator::begin_counting();
        let funded = compound_unit_id_with_funding(input(), limits, &mut |request| {
            if matches!(request, ValueFundingRequest::Reserve { .. }) {
                blocks += 1;
            }
            trace.push(request);
            Ok::<_, NativeCancelled>(())
        });
        let physical = fsv_failing_allocator::end_counting();
        assert_eq!(funded, Ok(ordinary));
        assert!(
            trace.iter().any(|request| matches!(
                request,
                ValueFundingRequest::InitializePayload {
                    retention: filament_exact::ValueRetention::Temporary,
                    ..
                }
            )),
            "canonical encoder workspace is temporary"
        );
        assert_eq!(
            physical, blocks,
            "every actual codec and copy allocation has one physical request"
        );
        assert_eq!(next_calls.get(), 1);
        assert!(blocks > 0);
        for denied in 0..trace.len() {
            next_calls.set(0);
            let mut visited = 0;
            let mut next_at_denial = None;
            let result = compound_unit_id_with_funding(input(), limits, &mut |request| {
                assert_eq!(request, trace[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    next_at_denial = Some(next_calls.get());
                    fsv_failing_allocator::arm(0);
                    Err(NativeCancelled(index))
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                fsv_failing_allocator::disarm(),
                None,
                "no allocation follows a declined codec event"
            );
            assert_eq!(
                result,
                Err(ValueFundingError::Policy(NativeCancelled(denied)))
            );
            assert_eq!(visited, denied + 1);
            assert_eq!(
                Some(next_calls.get()),
                next_at_denial,
                "the source iterator does not advance after denial"
            );
        }
        for successful in 0..blocks {
            let mut last = None;
            fsv_failing_allocator::arm(successful);
            let result = compound_unit_id_with_funding(input(), limits, &mut |request| {
                if let ValueFundingRequest::Reserve { bytes } = request {
                    last = Some(bytes);
                }
                Ok::<_, NativeCancelled>(())
            });
            let bytes =
                fsv_failing_allocator::disarm().expect("a real codec allocation was reached");
            assert_eq!(last, Some(bytes));
            // Decimal rendering's established allocation error names the
            // additional request, while its budget admits full capacity.
            // Keep both contracts: compare physical permission with the real
            // block above and retain the original ordinary typed cause here.
            fsv_failing_allocator::arm(successful);
            let ordinary = compound_unit_id([(&root, &exponent)], limits);
            assert_eq!(fsv_failing_allocator::disarm(), Some(bytes));
            let Err(filament_semantic_value::semantic_node::IdentityRefusal::Allocation {
                requested,
            }) = ordinary
            else {
                panic!("the same native allocation refuses ordinary identity construction");
            };
            assert_eq!(result, Err(ValueFundingError::Allocation { requested }));
        }
    }
}

#[trace(
    "FR-124-AC-1",
    "FR-137-AC-2",
    "FR-137-AC-4",
    "FR-137-AC-5",
    "FR-137-AC-6"
)]
#[test]
fn native_exact_handoff_preserves_unit_identity_and_stricter_bound_before_publication() {
    use filament_canonical::Limits;
    use filament_exact::{Outcome, ValueFundingError, ValueFundingRequest};
    use filament_semantic_value::quantity::{
        convert_quantity, evaluate_quantity_unit, HandoffRefusal, QuantityOperation,
        QuantityTarget, UnitScope,
    };
    use filament_semantic_value::semantic_node::IdentityRefusal;
    let decision = mint_fixture(affine_descriptor(), 1_000_000).unwrap();
    let table = decision.resolved_units();
    let root_id = decision.units()[1].id.clone();
    let source = Quantity::new(rational(3), root_id);
    let resolved = table.resolve(&source).unwrap();
    let (Outcome::Completed(product), formed) = evaluate_quantity_unit(
        QuantityOperation::Multiply(resolved, resolved),
        &mut common::construction_account(1_000_000, 1_000_000).cursor(),
        &common::construction_event,
    )
    .unwrap()
    .unwrap() else {
        panic!("independent compound fixture completes");
    };
    let mut scope = UnitScope::new(table);
    scope.form(formed.clone());
    let Outcome::Completed(conversion) = convert_quantity(
        scope.resolve(&product).unwrap(),
        formed.unit(),
        &QuantityTarget::Exact,
        &mut common::construction_account(1_000_000, 1_000_000).cursor(),
        &common::construction_event,
    )
    .unwrap()
    .unwrap() else {
        panic!("the exact conversion fixture completes");
    };
    let expected = conversion.identified_quantity().unwrap();
    assert_eq!(expected.0.magnitude(), &rational(9));
    assert_eq!(expected.0.unit(), &formed.id());
    for limits in [Limits::new(4096), Limits::new(36)] {
        let mut trace = Vec::with_capacity(50_000);
        let mut blocks = 0;
        fsv_failing_allocator::begin_counting();
        let result = conversion.identified_quantity_with_funding(limits, &mut |request| {
            if matches!(request, ValueFundingRequest::Reserve { .. }) {
                blocks += 1;
            }
            trace.push(request);
            Ok::<_, NativeCancelled>(())
        });
        assert_eq!(fsv_failing_allocator::end_counting(), blocks);
        if limits.max_bytes() == 4096 {
            assert_eq!(result, Ok(Ok(expected.clone())));
        } else {
            let Ok(Err(HandoffRefusal::Identity(IdentityRefusal::InputBytes { bound, required }))) =
                result
            else {
                panic!("the original stricter identity bound prevents publication");
            };
            assert_eq!(bound, 36);
            assert!(required > bound);
        }
        for denied in 0..trace.len() {
            let mut visited = 0;
            let result = conversion.identified_quantity_with_funding(limits, &mut |request| {
                assert_eq!(request, trace[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    fsv_failing_allocator::arm(0);
                    Err(NativeCancelled(index))
                } else {
                    Ok(())
                }
            });
            assert_eq!(fsv_failing_allocator::disarm(), None);
            assert_eq!(
                result,
                Err(ValueFundingError::Policy(NativeCancelled(denied)))
            );
            assert_eq!(visited, denied + 1);
        }
        for successful in 0..blocks {
            let mut last = None;
            fsv_failing_allocator::arm(successful);
            let result = conversion.identified_quantity_with_funding(limits, &mut |request| {
                if let ValueFundingRequest::Reserve { bytes } = request {
                    last = Some(bytes);
                }
                Ok::<_, NativeCancelled>(())
            });
            let bytes =
                fsv_failing_allocator::disarm().expect("an actual handoff-owned block was reached");
            assert_eq!(last, Some(bytes));
            let Err(ValueFundingError::Allocation { requested }) = result else {
                panic!("a real failed handoff allocation preserves its native allocation cause");
            };
            // The nested codec separately checks exact original decimal
            // refusal amounts against ordinary construction. Its established
            // additional-byte error can be smaller than the full block.
            assert!(requested > 0 && requested <= bytes);
        }
    }
}

fn quantity_account() -> SelectedAccount {
    let mut account = common::construction_account(1_000_000, 1_000_000);
    filament_semantic_value::accounting::grant(
        &mut account.cursor(),
        GrantRequest {
            event: common::construction_event(0),
            next_pending: common::construction_event(1),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    )
    .unwrap();
    account
}

fn assert_native_quantity_admission<T: core::fmt::Debug + PartialEq>(
    expected: T,
    completed: &filament_exact::accounting_v2::PaidSnapshot,
    mut run: impl FnMut(
        &mut Cursor<'_>,
        &mut dyn FnMut(filament_exact::ValueFundingRequest) -> Result<(), NativeCancelled>,
    ) -> Result<
        T,
        filament_semantic_value::declaration::CheckedValueError<NativeCancelled>,
    >,
) {
    use filament_exact::ValueFundingError;
    use filament_semantic_value::declaration::CheckedValueError;

    let mut account = quantity_account();
    let mut cursor = account.cursor();
    let mut trace = Vec::new();
    let result = run(&mut cursor, &mut |request| {
        trace.push(request);
        Ok(())
    });
    assert_eq!(result.unwrap(), expected);
    assert_eq!(&cursor.snapshot(), completed);
    assert!(
        !trace.is_empty(),
        "each native route exposes a before-action admission"
    );
    for denied in 0..trace.len() {
        let mut account = quantity_account();
        let mut cursor = account.cursor();
        let mut visited = 0;
        let result = run(&mut cursor, &mut |request| {
            assert_eq!(request, trace[visited]);
            let index = visited;
            visited += 1;
            if index == denied {
                Err(NativeCancelled(index))
            } else {
                Ok(())
            }
        });
        assert!(matches!(
            result,
            Err(CheckedValueError::Native(ValueFundingError::Policy(NativeCancelled(index))))
                if index == denied
        ));
        assert_eq!(visited, denied + 1);
        for kind in [LimitKind::WorkUnits, LimitKind::ResultUnits] {
            assert!(cursor.snapshot().consumed(kind) <= completed.consumed(kind));
        }
    }
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_quantity_arithmetic_keeps_values_and_each_first_stop_on_the_cursor() {
    use filament_exact::Outcome;
    use filament_semantic_value::quantity::{
        evaluate_quantity_unit, evaluate_quantity_unit_with_funding, QuantityOperation,
    };
    let decision = mint_fixture(affine_descriptor(), 1_000_000).unwrap();
    let table = decision.resolved_units();
    let root_id = decision.units()[1].id.clone();
    let left = Quantity::new(rational(3), root_id.clone());
    let right = Quantity::new(rational(2), root_id);
    let a = table.resolve(&left).unwrap();
    let b = table.resolve(&right).unwrap();
    let exponent = Integer::from(-2_i64);
    let operations = [
        QuantityOperation::Negate(a),
        QuantityOperation::Add(a, b),
        QuantityOperation::Subtract(a, b),
        QuantityOperation::Multiply(a, b),
        QuantityOperation::Divide(a, b),
        QuantityOperation::Power(a, &exponent),
    ];
    let values = [
        rational(-3),
        rational(5),
        rational(1),
        rational(6),
        Rational::new(Integer::from(3_i64), Integer::from(2_i64)).unwrap(),
        Rational::new(Integer::one(), Integer::from(9_i64)).unwrap(),
    ];
    for (operation, value) in operations.into_iter().zip(values) {
        let mut ordinary = quantity_account();
        let mut cursor = ordinary.cursor();
        let expected = evaluate_quantity_unit(operation, &mut cursor, &common::construction_event)
            .unwrap()
            .unwrap();
        let Outcome::Completed(quantity) = &expected.0 else {
            panic!("independent arithmetic oracle completes");
        };
        assert_eq!(quantity.magnitude(), &value);
        assert_eq!(quantity.unit(), &expected.1.id());
        let paid = cursor.snapshot();
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
        assert_native_quantity_admission(Ok(expected), &paid, |cursor, before| {
            evaluate_quantity_unit_with_funding(
                operation,
                cursor,
                &common::construction_event,
                &mut |request| before(request),
            )
        });
    }
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_quantity_conversion_keeps_affine_stages_strict_refusals_and_owned_results() {
    use filament_exact::{
        DecimalType, IntegerInterval, Outcome, QuantityCarrier, RationalDomain, Refusal,
        RoundingMode,
    };
    use filament_semantic_value::quantity::{
        convert_quantity, convert_quantity_with_funding, ConvertedValue, QuantityTarget,
    };
    let decision = mint_fixture(affine_descriptor(), 1_000_000).unwrap();
    let table = decision.resolved_units();
    let value = Quantity::new(
        Rational::new(Integer::one(), Integer::from(3_i64)).unwrap(),
        decision.units()[0].id.clone(),
    );
    let source = table.resolve(&value).unwrap();
    let unit = table.get(decision.units()[1].id.clone()).unwrap();
    let decimal = |rounding| {
        DecimalType::new(
            Integer::from(-100_000_i64),
            Integer::from(100_000_i64),
            2,
            2,
            rounding,
        )
        .unwrap()
    };
    let integer = || IntegerInterval::spanning(Integer::from(-100_i64), Integer::from(100_i64));
    let rational_domain = |upper| {
        RationalDomain::new(
            IntegerInterval::spanning(Integer::zero(), Integer::from(upper)),
            IntegerInterval::spanning(Integer::one(), Integer::from(12_i64)),
        )
        .unwrap()
    };
    let targets = [
        QuantityTarget::Exact,
        QuantityTarget::Decimal(decimal(RoundingMode::NearestEven)),
        QuantityTarget::Integer {
            domain: integer(),
            rounding: RoundingMode::NearestEven,
        },
        QuantityTarget::Rational(rational_domain(100_i64)),
        QuantityTarget::Carried(QuantityCarrier::Decimal(decimal(RoundingMode::NearestEven))),
        QuantityTarget::Carried(QuantityCarrier::Integer {
            domain: integer(),
            rounding: RoundingMode::NearestEven,
        }),
        QuantityTarget::Carried(QuantityCarrier::Rational(rational_domain(100_i64))),
        QuantityTarget::Decimal(decimal(RoundingMode::Exact)),
        QuantityTarget::Integer {
            domain: integer(),
            rounding: RoundingMode::Exact,
        },
        QuantityTarget::Carried(QuantityCarrier::Decimal(decimal(RoundingMode::Exact))),
        QuantityTarget::Carried(QuantityCarrier::Integer {
            domain: integer(),
            rounding: RoundingMode::Exact,
        }),
        QuantityTarget::Rational(rational_domain(10_i64)),
        QuantityTarget::Integer {
            domain: IntegerInterval::spanning(Integer::zero(), Integer::one()),
            rounding: RoundingMode::NearestEven,
        },
        QuantityTarget::Decimal(
            DecimalType::new(
                Integer::zero(),
                Integer::one(),
                2,
                2,
                RoundingMode::NearestEven,
            )
            .unwrap(),
        ),
    ];
    for (index, target) in targets.iter().enumerate() {
        let mut ordinary = quantity_account();
        let mut cursor = ordinary.cursor();
        let expected = convert_quantity(
            source,
            unit,
            target,
            &mut cursor,
            &common::construction_event,
        )
        .unwrap()
        .unwrap();
        match &expected {
            Outcome::Completed(conversion) => {
                assert!(index <= 6);
                assert_eq!(
                    conversion.canonical(),
                    &Rational::new(Integer::from(76_i64), Integer::from(3_i64)).unwrap()
                );
                match conversion.value() {
                    ConvertedValue::Exact(exact) => assert_eq!(exact, conversion.canonical()),
                    ConvertedValue::Decimal(result) => {
                        assert_eq!(
                            result.value().representation().coefficient(),
                            &Integer::from(2533_i64)
                        );
                        assert_eq!(result.value().representation().scale(), 2);
                        assert!(result.loss().is_some());
                    }
                    ConvertedValue::Integer { value, loss } => {
                        assert_eq!(value.value(), &Integer::from(25_i64));
                        assert!(loss.is_some());
                    }
                }
                assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
            }
            Outcome::Refused(refusal) => {
                match index {
                    7 | 8 => assert!(matches!(refusal, Refusal::InexactDecimal { .. })),
                    9 | 10 => assert!(matches!(refusal, Refusal::InexactConversion { .. })),
                    11 => assert!(matches!(refusal, Refusal::RationalOutOfDomain { .. })),
                    12 => assert!(matches!(refusal, Refusal::IntegerOutOfDomain { .. })),
                    13 => assert!(matches!(refusal, Refusal::DecimalOutOfDomain { .. })),
                    _ => panic!("an independently admissible target must complete"),
                }
                assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
            }
            _ => panic!("the independent target is either completed or semantically refused"),
        }
        let paid = cursor.snapshot();
        assert_native_quantity_admission(Ok(expected), &paid, |cursor, before| {
            convert_quantity_with_funding(
                source,
                unit,
                target,
                cursor,
                &common::construction_event,
                &mut |request| before(request),
            )
        });
    }
}

fn assert_native_checked_case(
    original: EqualityDecisionDescriptor,
    types: &TypeEnvironment,
    left: &Value,
    right: &Value,
    expected: Outcome<bool>,
) {
    use filament_exact::ValueFundingError;
    use filament_semantic_value::declaration::CheckedValueError;
    // Construction/adoption prepares the original runtime input here; this
    // does not claim the earlier borrowed seed-copy or opaque projection.
    let decision = mint_fixture(original, 1_000_000).unwrap();
    let checked = CheckedEquality::from_admitted_decision(&decision);
    let mut account = common::construction_account(1_000_000, 1_000_000);
    let mut cursor = account.cursor();
    let mut requests = Vec::new();
    let outcome = checked
        .evaluate_with_funding(
            types,
            left,
            right,
            &mut cursor,
            &common::construction_event,
            &mut |request| {
                requests.push(request);
                Ok::<(), NativeCancelled>(())
            },
        )
        .unwrap();
    assert_eq!(outcome, expected);
    let completed = cursor.snapshot();
    assert!(!requests.is_empty());

    for denied in 0..requests.len() {
        let mut account = common::construction_account(1_000_000, 1_000_000);
        let mut cursor = account.cursor();
        let mut visited = 0;
        let result = checked.evaluate_with_funding(
            types,
            left,
            right,
            &mut cursor,
            &common::construction_event,
            &mut |request| {
                assert_eq!(request, requests[visited]);
                let index = visited;
                visited += 1;
                if index == denied {
                    Err(NativeCancelled(index))
                } else {
                    Ok(())
                }
            },
        );
        assert!(
            matches!(result, Err(CheckedValueError::Native(ValueFundingError::Policy(NativeCancelled(index)))) if index == denied)
        );
        assert_eq!(visited, denied + 1);
        for kind in [LimitKind::WorkUnits, LimitKind::ResultUnits] {
            assert!(cursor.snapshot().consumed(kind) <= completed.consumed(kind));
        }
    }
}

#[trace("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_checked_equality_preserves_five_schedules_and_original_first_error() {
    use filament_exact::{FieldValue, FloatType, IeeeValue, IeeeWidth, Presence};
    use filament_semantic_value::declaration::FieldDeclaration;
    let mut base = descriptor();
    base.operator = EqualityOperator::Equal;
    let types = TypeEnvironment::default();
    assert_native_checked_case(
        base.clone(),
        &types,
        &Value::Integer(Integer::one()),
        &Value::Boolean(true),
        Outcome::Refused(filament_exact::Refusal::CheckedInvariant {
            cause: filament_exact::CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        }),
    );
    assert_native_checked_case(
        base.clone(),
        &types,
        &Value::Boolean(true),
        &Value::Boolean(false),
        Outcome::Completed(false),
    );
    let mut negated = base.clone();
    negated.operator = EqualityOperator::NotEqual;
    assert_native_checked_case(
        negated,
        &types,
        &Value::Boolean(true),
        &Value::Boolean(false),
        Outcome::Completed(true),
    );
    let mut float = base.clone();
    float.schedule = EqualitySchedule::Float;
    float.left = EqualityOperand::typed(ValueType::Float(FloatType::exact(IeeeWidth::Binary64)));
    float.right = float.left.clone();
    assert_native_checked_case(
        float.clone(),
        &types,
        &Value::Float(IeeeValue::binary64(0)),
        &Value::Float(IeeeValue::binary64(0x8000_0000_0000_0000)),
        Outcome::Completed(true),
    );
    let nan = Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0000));
    assert_native_checked_case(float, &types, &nan, &nan, Outcome::Completed(false));
    let text_type = TextType::new(0, 32, TextProfile::BinaryUtf8).unwrap();
    let mut text_case = base.clone();
    text_case.schedule = EqualitySchedule::Text;
    text_case.left = EqualityOperand::typed(ValueType::Text(text_type));
    text_case.right = text_case.left.clone();
    assert_native_checked_case(
        text_case,
        &types,
        &text("é", &text_type),
        &text("e\u{301}", &text_type),
        Outcome::Completed(false),
    );
    // Normalizing profiles remain accepted by the same public route. Their
    // private normalization-owner qualification remains upstream AC12; the
    // existing Nfc semantic fixture covers that original ordinary outcome.
    let declaration = common::node(950);
    let cases = ["e\u{301}", "é"];
    let variants: Vec<_> = cases
        .iter()
        .map(|case| VariantId::new(declaration.clone(), *case).unwrap())
        .collect();
    let mut enum_case = base.clone();
    enum_case.schedule = EqualitySchedule::Enum;
    enum_case.left =
        EqualityOperand::typed(ValueType::Enum(EnumShape::new(false, variants.clone())));
    enum_case.right = enum_case.left.clone();
    enum_case
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: cases.iter().map(|case| (*case).into()).collect(),
        });
    enum_case.enum_members = variants
        .iter()
        .enumerate()
        .map(|(position, variant)| EqualityEnumMemberDescriptor {
            variant: variant.clone(),
            declaration: declaration.clone(),
            member: common::node(951 + position as u64),
            ordered: false,
            position,
            case: cases[position].into(),
        })
        .collect();
    assert_native_checked_case(
        enum_case,
        &types,
        &Value::Enum(EnumMember::new(variants[0].clone(), 0)),
        &Value::Enum(EnumMember::new(variants[1].clone(), 1)),
        Outcome::Completed(false),
    );
    let mut quantity = affine_descriptor();
    quantity.operator = EqualityOperator::Equal;
    let left = Value::Quantity(Quantity::new(rational(1), quantity.units[0].id.clone()));
    let right = Value::Quantity(Quantity::new(rational(32), quantity.units[1].id.clone()));
    assert_native_checked_case(quantity, &types, &left, &right, Outcome::Completed(true));
    let key = common::nested_node();
    let nested_types = TypeEnvironment::new(
        [CompositeDeclaration::new(
            key.clone(),
            "Nested",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "a variable field é",
                ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
                Presence::Required,
            )]),
        )],
        [],
    )
    .unwrap();
    let mut nested = base;
    nested.left = EqualityOperand::typed(ValueType::Composite(key.clone()));
    nested.right = nested.left.clone();
    let record = |bits| {
        nested_types
            .record(
                key.clone(),
                vec![(
                    "a variable field é",
                    FieldValue::Present(Value::Float(IeeeValue::binary64(bits))),
                )],
            )
            .unwrap()
    };
    assert_native_checked_case(
        nested,
        &nested_types,
        &record(0),
        &record(0x8000_0000_0000_0000),
        Outcome::Completed(true),
    );
}

#[trace("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_checked_operands_keep_integer_rational_decimal_conversion_and_refusal_policy() {
    use filament_exact::{Decimal, DecimalType, IntegerInterval, RationalDomain, RoundingMode};
    let interval = || IntegerInterval::spanning(Integer::from(-100_i64), Integer::from(100_i64));
    let rational_type = || {
        ValueType::Rational(
            RationalDomain::new(
                interval(),
                IntegerInterval::spanning(Integer::one(), Integer::from(100_i64)),
            )
            .unwrap(),
        )
    };
    let integral_type = || {
        ValueType::Rational(
            RationalDomain::new(
                interval(),
                IntegerInterval::spanning(Integer::one(), Integer::one()),
            )
            .unwrap(),
        )
    };
    let decimal_type = |scale, rounding| {
        ValueType::Decimal(
            DecimalType::new(
                Integer::from(-100_000_i64),
                Integer::from(100_000_i64),
                scale,
                scale,
                rounding,
            )
            .unwrap(),
        )
    };
    let cases = [
        (
            ValueType::Int(interval()),
            rational_type(),
            Value::Integer(Integer::from(2_i64)),
            Value::Rational(rational(2)),
        ),
        (
            integral_type(),
            ValueType::Int(interval()),
            Value::Rational(rational(2)),
            Value::Integer(Integer::from(2_i64)),
        ),
        (
            ValueType::Int(interval()),
            decimal_type(2, RoundingMode::Exact),
            Value::Integer(Integer::from(2_i64)),
            Value::Decimal(Decimal::new(Integer::from(200_i64), 2)),
        ),
        (
            integral_type(),
            decimal_type(2, RoundingMode::Exact),
            Value::Rational(rational(2)),
            Value::Decimal(Decimal::new(Integer::from(200_i64), 2)),
        ),
        (
            decimal_type(2, RoundingMode::Exact),
            rational_type(),
            Value::Decimal(Decimal::new(Integer::from(125_i64), 2)),
            Value::Rational(Rational::new(Integer::from(5_i64), Integer::from(4_i64)).unwrap()),
        ),
        (
            decimal_type(2, RoundingMode::Exact),
            ValueType::Int(interval()),
            Value::Decimal(Decimal::new(Integer::from(200_i64), 2)),
            Value::Integer(Integer::from(2_i64)),
        ),
        (
            decimal_type(2, RoundingMode::Exact),
            decimal_type(1, RoundingMode::NearestEven),
            Value::Decimal(Decimal::new(Integer::from(125_i64), 2)),
            Value::Decimal(Decimal::new(Integer::from(12_i64), 1)),
        ),
    ];
    for (source, target, left, right) in cases {
        let mut original = descriptor();
        original.operator = EqualityOperator::Equal;
        original.left = EqualityOperand::converted(source, target.clone());
        original.right = EqualityOperand::typed(target);
        assert_native_checked_case(
            original,
            &TypeEnvironment::default(),
            &left,
            &right,
            Outcome::Completed(true),
        );
    }
}

/// A converted Decimal operand is unretained, whichever conversion produced
/// it (Integer to Decimal, integral Rational to Decimal, Decimal rounding to a
/// smaller scale): the equality retains its Boolean once, so one result unit
/// admits it and exactly one is consumed.
#[trace("FR-137-AC-7")]
#[test]
fn converted_decimal_operand_equality_retains_once_for_its_boolean() {
    use filament_exact::{Decimal, DecimalType, IntegerInterval, RationalDomain, RoundingMode};
    let interval = || IntegerInterval::spanning(Integer::from(-100_i64), Integer::from(100_i64));
    let integral_type = || {
        ValueType::Rational(
            RationalDomain::new(
                interval(),
                IntegerInterval::spanning(Integer::one(), Integer::one()),
            )
            .unwrap(),
        )
    };
    let decimal_type = |scale, rounding| {
        ValueType::Decimal(
            DecimalType::new(
                Integer::from(-100_000_i64),
                Integer::from(100_000_i64),
                scale,
                scale,
                rounding,
            )
            .unwrap(),
        )
    };
    let cases = [
        (
            ValueType::Int(interval()),
            decimal_type(2, RoundingMode::Exact),
            Value::Integer(Integer::from(2_i64)),
            Value::Decimal(Decimal::new(Integer::from(200_i64), 2)),
        ),
        (
            integral_type(),
            decimal_type(2, RoundingMode::Exact),
            Value::Rational(rational(2)),
            Value::Decimal(Decimal::new(Integer::from(200_i64), 2)),
        ),
        (
            decimal_type(2, RoundingMode::Exact),
            decimal_type(1, RoundingMode::NearestEven),
            Value::Decimal(Decimal::new(Integer::from(125_i64), 2)),
            Value::Decimal(Decimal::new(Integer::from(12_i64), 1)),
        ),
    ];
    for (source, target, left, right) in cases {
        let mut original = descriptor();
        original.left = EqualityOperand::converted(source, target.clone());
        original.right = EqualityOperand::typed(target);
        let decision = mint_fixture(original, 10_000).unwrap();
        let mut account = common::construction_account(100_000, 1);
        let mut cursor = account.cursor();
        assert_eq!(
            CheckedEquality::from_admitted_decision(&decision)
                .evaluate(
                    &TypeEnvironment::default(),
                    &left,
                    &right,
                    &mut cursor,
                    &common::construction_event,
                )
                .unwrap(),
            Outcome::Completed(true)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    }
}

#[trace("FR-113-AC-18", "FR-137-AC-5", "FR-137-AC-6")]
#[test]
fn native_runtime_type_query_preserves_union_joins_and_admits_each_real_comparison() {
    use filament_exact::{CollectionKind, CollectionType, Identifier, MapType, UnionMember};
    use filament_semantic_value::declaration::{AdmissionWorkError, UnionMemberDeclaration};
    let record = common::nested_node();
    let handle = common::node(970);
    let final_key = common::node(971);
    let unsealed = common::node(972);
    let mut environment = TypeEnvironment::new(
        [
            CompositeDeclaration::new(record, "Record", CompositeShape::Record(vec![])),
            CompositeDeclaration::new(
                handle.clone(),
                "Union",
                CompositeShape::Union(vec![UnionMemberDeclaration::resolved(
                    Identifier::new("Only").unwrap(),
                    vec![],
                )]),
            ),
            CompositeDeclaration::new(unsealed.clone(), "Unsealed", CompositeShape::Union(vec![])),
        ],
        [],
    )
    .unwrap();
    environment
        .seal_union_verified(
            handle.clone(),
            final_key.clone(),
            vec![UnionMember::from_admitted(final_key.clone(), "Only").unwrap()],
        )
        .unwrap();
    let mut nested = ValueType::Composite(common::nested_node());
    for _ in 0..64 {
        nested = ValueType::option(nested);
    }
    let inputs = [
        ValueType::Boolean,
        ValueType::Composite(common::nested_node()),
        ValueType::Composite(handle),
        ValueType::Composite(final_key),
        ValueType::Composite(unsealed),
        ValueType::Composite(common::node(979)),
        ValueType::collection(CollectionType::new(CollectionKind::Sequence, nested, None)),
        ValueType::map(
            MapType::new(
                ValueType::Integer,
                ValueType::Composite(common::node(970)),
                None,
            )
            .unwrap(),
        ),
    ];
    for value_type in inputs {
        let expected = environment.runtime_type(&value_type).is_some();
        let mut trace = Vec::with_capacity(10_000);
        fsv_failing_allocator::begin_counting();
        let result =
            environment.runtime_type_is_representable_with_funding(&value_type, &mut |request| {
                trace.push(request);
                Ok::<_, NativeCancelled>(())
            });
        assert_eq!(
            fsv_failing_allocator::end_counting(),
            0,
            "the actual borrowed wrapper query materializes no resolved descriptor or index"
        );
        assert_eq!(result, Ok(expected));
        assert!(!trace.is_empty());
        for denied in 0..trace.len() {
            let mut visited = 0;
            let result = environment.runtime_type_is_representable_with_funding(
                &value_type,
                &mut |request| {
                    assert_eq!(request, trace[visited]);
                    let index = visited;
                    visited += 1;
                    if index == denied {
                        fsv_failing_allocator::arm(0);
                        Err(NativeCancelled(index))
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(fsv_failing_allocator::disarm(), None);
            assert_eq!(
                result,
                Err(AdmissionWorkError::Caller(NativeCancelled(denied)))
            );
            assert_eq!(visited, denied + 1);
        }
    }
}
