// SPDX-License-Identifier: AGPL-3.0-or-later
//! External reader/consumer fixtures; these supply already-admitted witnesses.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    Bounds, Cancel, CancelCause, CheckedInvariantCause, EnumShape, Integer, LimitKind, Location,
    Origin, Outcome, PhysicalStop, Quantity, Rational, Refusal, Role, SemanticStop, Stop,
    StorageBudget, StorageClass, TextPayload, TextProfile, TextType, UnitId, Value, ValueType,
    VariantId,
};
use filament_semantic_value::declaration::{
    AdmittedEqualityDecision, CheckedEquality, CompositeDeclaration, CompositeShape,
    EqualityDecisionDescriptor, EqualityEnumDeclarationDescriptor, EqualityEnumMemberDescriptor,
    EqualityOperand, EqualityOperator, EqualitySchedule, EqualityUnitDescriptor,
    EqualityUnitEdgeDescriptor, EqualityUnitForm, TypeEnvironment,
};
use filament_semantic_value::enumeration::EnumMemberIndex;
use filament_semantic_value::reader_admission::{
    mint_admitted_equality_decision, EqualityMaterializationCode, EqualityMaterializationError,
    EqualityMaterializationLocus, ReaderSeal,
};
use ix_trace_rs::trace;

fn bounds() -> Bounds {
    environment::bounds()
}

fn storage() -> StorageBudget {
    environment::storage()
}

fn rational(n: i64) -> Rational {
    environment::int_rational(n)
}

fn ratio(numerator: i64, denominator: i64) -> Rational {
    Rational::from_parts(
        &Integer::from(numerator),
        &Integer::from(denominator),
        &bounds(),
        &storage(),
    )
    .expect("the fixture fits generous bounds")
}

fn declared(node: filament_exact::NodeKey) -> UnitId {
    UnitId::Declared(node)
}

fn compound(terms: Vec<(filament_exact::NodeKey, Integer)>) -> UnitId {
    UnitId::from_compound_terms(terms, &bounds(), &storage()).expect("the fixture fits its bounds")
}

fn location(node: u64, ordinal: u64) -> Location {
    let (bounds, storage) = (bounds(), storage());
    let role = Role::construct("claim".into(), &bounds, &storage).unwrap();
    let origin = Origin::construct(role, ordinal, &bounds, &storage).unwrap();
    Location::construct(common::node(node), origin, &bounds, &storage).unwrap()
}

fn mint(
    original: EqualityDecisionDescriptor,
) -> Result<AdmittedEqualityDecision, EqualityMaterializationError> {
    mint_admitted_equality_decision(ReaderSeal, original, &bounds(), &storage())
}

fn minted(original: EqualityDecisionDescriptor) -> AdmittedEqualityDecision {
    mint(original).expect("the descriptor materializes under generous bounds")
}

fn descriptor() -> EqualityDecisionDescriptor {
    EqualityDecisionDescriptor {
        location: location(99, 7),
        operator: EqualityOperator::Equal,
        left: EqualityOperand::typed(ValueType::Boolean),
        right: EqualityOperand::typed(ValueType::Boolean),
        schedule: EqualitySchedule::Plan,
        units: vec![],
        enum_declarations: vec![],
        enum_members: vec![],
    }
}

fn evaluate(
    equality: &CheckedEquality,
    types: &TypeEnvironment,
    left: &Value,
    right: &Value,
) -> Outcome<bool> {
    equality.evaluate(types, left, right, &bounds(), &storage())
}

/// A pre-cancelled handle over the generous limits.
fn cancelled(cause: CancelCause) -> Bounds {
    let cancel = Cancel::new();
    cancel.cancel(cause);
    Bounds::new(environment::limits(), cancel)
}

#[trace("IR-1223")]
#[test]
fn plan_adoption_keeps_provenance_operator_and_source_order() {
    let mut original = descriptor();
    original.operator = EqualityOperator::NotEqual;
    let decision = minted(original);
    assert_eq!(decision.application(), &common::node(99));
    assert_eq!(decision.occurrence().role().as_str(), "claim");
    assert_eq!(decision.occurrence().ordinal(), 7);
    assert_eq!(decision.location(), &location(99, 7));
    assert_eq!(decision.operator(), EqualityOperator::NotEqual);
    assert_eq!(decision.left().source(), &ValueType::Boolean);
    assert_eq!(decision.left().target(), None);
    assert_eq!(
        decision.right(),
        &EqualityOperand::typed(ValueType::Boolean)
    );
    assert_eq!(decision.schedule(), EqualitySchedule::Plan);
    assert!(decision.units().is_empty());
    let equality = CheckedEquality::from_admitted_decision(&decision);
    assert_eq!(
        evaluate(
            equality,
            &TypeEnvironment::default(),
            &Value::Boolean(false),
            &Value::Boolean(true)
        ),
        Outcome::Completed(true)
    );
    let mut other_descriptor = descriptor();
    other_descriptor.operator = EqualityOperator::NotEqual;
    other_descriptor.location = {
        let (bounds, storage) = (bounds(), storage());
        Location::construct(
            common::node(100),
            decision.occurrence().clone(),
            &bounds,
            &storage,
        )
        .unwrap()
    };
    let other = minted(other_descriptor);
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
    let environment = environment::environment(
        [CompositeDeclaration::new(
            key.clone(),
            "R",
            CompositeShape::Record(vec![]),
        )],
        [],
    );
    let operand = || EqualityOperand::typed(ValueType::Composite(key.clone()));
    let (bounds, storage) = (bounds(), storage());
    let oracle = environment
        .check_equality(
            EqualityOperator::Equal,
            operand(),
            operand(),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .unwrap();
    assert!(TypeEnvironment::default()
        .check_equality(
            EqualityOperator::Equal,
            operand(),
            operand(),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .is_err());
    let mut original = descriptor();
    original.left = operand();
    original.right = operand();
    let decision = minted(original);
    let adopted = CheckedEquality::from_admitted_decision(&decision);
    assert_eq!(
        adopted, &oracle,
        "adoption succeeds without having the checking environment"
    );
    let value = environment::construct_record(&environment, key, vec![]).unwrap();
    assert_eq!(
        evaluate(adopted, &environment, &value, &value),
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
        CollectionKind, CollectionType, FloatType, IeeeValue, IeeeWidth, Presence,
    };
    use filament_semantic_value::declaration::{EqualityCheckError, FieldDeclaration};

    let (bounds, storage) = (bounds(), storage());
    let record_key = common::node(201);
    let float = || ValueType::Float(FloatType::exact(IeeeWidth::Binary64));
    let environment = environment::environment(
        [CompositeDeclaration::new(
            record_key.clone(),
            "FloatRecord",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "value",
                float(),
                Presence::Required,
            )]),
        )],
        [],
    );
    let check = |left: ValueType, right: ValueType| {
        environment.check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(left),
            EqualityOperand::typed(right),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
    };
    let bare_float =
        check(float(), float()).expect("bare float equality uses the FR-148 numeric schedule");
    assert_eq!(bare_float.schedule(), EqualitySchedule::Float);
    assert_eq!(
        evaluate(
            &bare_float,
            &environment,
            &Value::Float(IeeeValue::binary64(0)),
            &Value::Float(IeeeValue::binary64(0x8000_0000_0000_0000)),
        ),
        Outcome::Completed(true)
    );
    let nan = Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0000));
    assert_eq!(
        evaluate(&bare_float, &environment, &nan, &nan),
        Outcome::Completed(false)
    );
    let equality = check(
        ValueType::Composite(record_key.clone()),
        ValueType::Composite(record_key),
    )
    .expect("float-bearing composite equality is admitted");
    assert_eq!(equality.schedule(), EqualitySchedule::Plan);

    for kind in [
        CollectionKind::Set,
        CollectionKind::Bag,
        CollectionKind::OrderedSet,
    ] {
        let collection = || common::collection(CollectionType::new(kind, float(), None));
        assert_eq!(
            environment.try_check_type(&collection(), &bounds, &storage),
            Ok(())
        );
        assert!(check(collection(), collection()).is_ok());
    }

    let text = ValueType::Text(TextType::new(0, 8, TextProfile::Nfc).unwrap());
    let Err(EqualityCheckError::IllTyped(mismatch)) = check(ValueType::String, text) else {
        panic!("String and Text have no common type");
    };
    assert_eq!(mismatch.cause, filament_exact::IllTypedCause::TypeMismatch);
}

/// FR-149-AC-25: runtime equality applies `numericEqual` at a nested float leaf.
#[trace("FSpec-TC-194", "FSpec-FR-149-AC-25")]
#[test]
fn nested_float_record_equality_evaluates_numeric_leaves() {
    use filament_exact::{FieldValue, FloatType, IeeeValue, IeeeWidth, Presence};
    use filament_semantic_value::declaration::FieldDeclaration;

    let record_key = common::node(202);
    let environment = environment::environment(
        [CompositeDeclaration::new(
            record_key.clone(),
            "FloatRecord",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "value",
                ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
                Presence::Required,
            )]),
        )],
        [],
    );
    let (bounds, storage) = (bounds(), storage());
    let equality = environment
        .check_equality(
            EqualityOperator::Equal,
            EqualityOperand::typed(ValueType::Composite(record_key.clone())),
            EqualityOperand::typed(ValueType::Composite(record_key.clone())),
            &EnumMemberIndex::default(),
            &bounds,
            &storage,
        )
        .expect("nested float equality is admitted");
    let record = |bits| {
        environment::construct_record(
            &environment,
            record_key.clone(),
            vec![(
                "value",
                FieldValue::Present(Value::Float(IeeeValue::binary64(bits))),
            )],
        )
        .expect("record float field is admitted")
    };

    assert_eq!(
        evaluate(
            &equality,
            &environment,
            &record(0),
            &record(0x8000_0000_0000_0000)
        ),
        Outcome::Completed(true)
    );
    let nan = 0x7ff8_0000_0000_0000;
    assert_eq!(
        evaluate(&equality, &environment, &record(nan), &record(nan)),
        Outcome::Completed(false)
    );
}

fn text(value: &str, ty: &TextType) -> Value {
    match filament_exact::admit_text(
        &TextPayload::construct(value, None, &bounds(), &storage()).unwrap(),
        ty,
        &bounds(),
        &storage(),
    ) {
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
    original.right = EqualityOperand::typed(ValueType::Text(ty));
    original.schedule = EqualitySchedule::Text;
    let decision = minted(original);
    assert_eq!(decision.left().source(), &ValueType::Text(ty));
    assert_eq!(decision.schedule(), EqualitySchedule::Text);
    assert_eq!(
        evaluate(
            CheckedEquality::from_admitted_decision(&decision),
            &TypeEnvironment::default(),
            &text("é", &ty),
            &text("e\u{301}", &ty),
        ),
        Outcome::Completed(true)
    );
}

fn enum_shape(variants: &[VariantId]) -> ValueType {
    ValueType::Enum(
        EnumShape::construct(false, variants.to_vec(), &bounds(), &storage())
            .expect("the fixture shape fits generous bounds"),
    )
}

const UTF8_CASES: [&str; 3] = ["e\u{301}", "not an identifier!", "é"];

fn utf8_enum_variants() -> Vec<VariantId> {
    UTF8_CASES
        .iter()
        .map(|case| environment::variant(common::node(300), case))
        .collect()
}

fn utf8_enum_descriptor() -> EqualityDecisionDescriptor {
    let declaration = common::node(300);
    let variants = utf8_enum_variants();
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Enum;
    original.left = EqualityOperand::typed(enum_shape(&variants));
    original.right = EqualityOperand::typed(enum_shape(&variants));
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: UTF8_CASES.iter().map(|case| (*case).to_owned()).collect(),
        });
    original.enum_members = variants
        .into_iter()
        .enumerate()
        .map(|(position, variant)| EqualityEnumMemberDescriptor {
            variant,
            declaration: declaration.clone(),
            member: common::node(310 + u64::try_from(position).unwrap()),
            ordered: false,
            position,
            case: UTF8_CASES[position].into(),
        })
        .collect();
    original
}

#[trace("IR-1223")]
#[test]
fn enum_materialization_preserves_utf8_cases_original_ids_positions_and_filter() {
    let expected = utf8_enum_descriptor().enum_members;
    let decision = minted(utf8_enum_descriptor());
    assert_eq!(decision.enum_members(), expected);
    assert_eq!(decision.enum_declarations()[0].members(), UTF8_CASES);
    for original in &expected {
        let retained = decision
            .resolved_enum_members()
            .resolve(&original.variant, &bounds(), &storage())
            .unwrap()
            .unwrap();
        assert_eq!(retained.declaration(), original.declaration);
        assert_eq!(retained.member(), original.member);
        assert_eq!(retained.position(), original.position);
        assert_eq!(retained.case(), original.case.as_ref());
        assert_eq!(retained.is_ordered(), original.ordered);
        assert_eq!(retained.declaration_members(), UTF8_CASES);
    }
    let foreign = environment::variant(common::node(999), "foreign");
    assert!(decision
        .resolved_enum_members()
        .resolve(&foreign, &bounds(), &storage())
        .unwrap()
        .is_none());
    let equality = CheckedEquality::from_admitted_decision(&decision);
    let variants = utf8_enum_variants();
    let first = environment::enum_value(variants[0].clone(), 0);
    let third = environment::enum_value(variants[2].clone(), 2);
    let types = TypeEnvironment::default();
    assert_eq!(
        evaluate(equality, &types, &first, &first),
        Outcome::Completed(true)
    );
    assert_eq!(
        evaluate(equality, &types, &first, &third),
        Outcome::Completed(false)
    );
}

#[trace("FR-131-AC-1")]
#[test]
fn enum_materialization_refuses_ambiguous_same_key_declarations() {
    let key = common::node(800);
    let variant = environment::variant(key.clone(), "A");
    let ambiguous = |second: [&str; 2]| {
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
                members: second.iter().map(|case| (*case).to_owned()).collect(),
            },
        ];
        original.enum_members.push(EqualityEnumMemberDescriptor {
            variant: variant.clone(),
            declaration: key.clone(),
            member: common::node(801),
            ordered: true,
            position: 0,
            case: "A".into(),
        });
        original
    };
    assert_eq!(
        mint(ambiguous(["A", "C"])).unwrap_err(),
        EqualityMaterializationError::IdentityForm {
            locus: EqualityMaterializationLocus::EnumMember { row: 0 }
        }
    );

    let decision = mint(ambiguous(["A", "B"])).expect("identical declarations are unambiguous");
    assert_eq!(
        decision
            .resolved_enum_members()
            .resolve(&variant, &bounds(), &storage())
            .unwrap()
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
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Quantity;
    original.left = EqualityOperand::converted(
        ValueType::Quantity(declared(source.clone())),
        ValueType::Quantity(declared(root.clone())),
    );
    original.right = EqualityOperand::typed(ValueType::Quantity(declared(root.clone())));
    original.units = vec![
        EqualityUnitDescriptor {
            id: declared(source),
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
            id: declared(root),
            form: EqualityUnitForm::Declared {
                dimension_node: dimension.clone(),
                dimension_terms: vec![(dimension, Integer::one())],
                path: vec![],
            },
        },
    ];
    original
}

fn source_id() -> UnitId {
    declared(common::node(401))
}

fn root_id() -> UnitId {
    declared(common::node(403))
}

#[trace("IR-1223")]
#[test]
fn selected_affine_path_materializes_canonical_without_reselecting_ids_or_conversion() {
    let decision = minted(affine_descriptor());
    assert_eq!(decision.units(), affine_descriptor().units);
    let native = decision.resolved_units().get(source_id()).unwrap();
    let filament_semantic_value::quantity::QuantityUnit::Declared(unit) = native else {
        panic!("declared row");
    };
    assert_eq!(unit.canonical().scale(), &rational(10));
    assert_eq!(unit.canonical().offset(), &rational(22));
    assert_eq!(unit.root(), common::node(403));
    assert_eq!(unit.key(), common::node(401));
    let filament_semantic_value::quantity::QuantityUnit::Declared(root_unit) =
        decision.resolved_units().get(root_id()).unwrap()
    else {
        panic!("root declared row");
    };
    assert_eq!(root_unit.key(), common::node(403));
    assert_eq!(root_unit.root(), root_unit.key());
    assert!(root_unit.path().is_empty());
    assert_eq!(unit.path().len(), 2);
    assert_eq!(
        decision.left().target(),
        Some(&ValueType::Quantity(root_id()))
    );
    let left = Value::Quantity(Quantity::new(rational(1), source_id()));
    let right = Value::Quantity(Quantity::new(rational(32), root_id()));
    assert_eq!(
        evaluate(
            CheckedEquality::from_admitted_decision(&decision),
            &TypeEnvironment::default(),
            &left,
            &right
        ),
        Outcome::Completed(true)
    );
}

#[trace("IR-1223")]
#[test]
fn compound_descriptor_keeps_original_identity_dimensions_and_root_powers() {
    let root = common::node(500);
    let dimension = common::node(501);
    let roots = || vec![(root.clone(), Integer::from(2_i64))];
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Quantity;
    original.left = EqualityOperand::typed(ValueType::Quantity(compound(roots())));
    original.right = EqualityOperand::typed(ValueType::Quantity(compound(roots())));
    original.units.push(EqualityUnitDescriptor {
        id: compound(roots()),
        form: EqualityUnitForm::Compound {
            dimension_terms: vec![(dimension.clone(), Integer::from(2_i64))],
        },
    });
    let decision = minted(original);
    assert_eq!(decision.units()[0].id, compound(roots()));
    let filament_semantic_value::quantity::QuantityUnit::Compound(native) =
        decision.resolved_units().get(compound(roots())).unwrap()
    else {
        panic!("compound row");
    };
    assert_eq!(
        native.terms().collect::<Vec<_>>(),
        vec![(root.clone(), &Integer::from(2_i64))]
    );
    assert_eq!(
        native.dimension().exponents().collect::<Vec<_>>(),
        vec![(dimension.clone(), &Integer::from(2_i64))]
    );
    let value = Value::Quantity(Quantity::new(rational(3), compound(roots())));
    assert_eq!(
        evaluate(
            CheckedEquality::from_admitted_decision(&decision),
            &TypeEnvironment::default(),
            &value,
            &value
        ),
        Outcome::Completed(true)
    );
}

/// A storage bound below the mint's need stops it with the workspace limit and
/// no partial value; the first bound that admits is exact, and one byte under
/// it stops again.
#[trace("IR-1223", "FR-137-AC-3")]
#[test]
fn materialization_storage_bounds_stop_without_a_partial_decision() {
    let bounds = bounds();
    let mut exact = None;
    for bytes in 0..262_144_u64 {
        let budget = StorageBudget::new(StorageClass::Workspace, bytes);
        let result =
            mint_admitted_equality_decision(ReaderSeal, affine_descriptor(), &bounds, &budget);
        assert_eq!(budget.live(), 0, "every scratch lease is released");
        match result {
            Ok(_) => {
                exact = Some(bytes);
                break;
            }
            Err(EqualityMaterializationError::Stopped {
                stop: Stop::Physical(PhysicalStop::WorkspaceLimit { bound, .. }),
                ..
            }) => assert_eq!(bound, bytes),
            Err(other) => panic!("unexpected failure at {bytes} bytes: {other:?}"),
        }
    }
    let exact = exact.expect("a finite storage bound admits the descriptor");
    assert!(exact > 0);
    let under = StorageBudget::new(StorageClass::Workspace, exact - 1);
    assert!(
        mint_admitted_equality_decision(ReaderSeal, affine_descriptor(), &bounds, &under).is_err()
    );
}

#[trace("IR-1223", "FR-137-AC-3")]
#[test]
fn a_cancelled_handle_stops_materialization_unchanged() {
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let bounds = cancelled(cause);
        let budget = storage();
        let error =
            mint_admitted_equality_decision(ReaderSeal, affine_descriptor(), &bounds, &budget)
                .unwrap_err();
        assert_eq!(error.code(), EqualityMaterializationCode::Stopped);
        let EqualityMaterializationError::Stopped { stop, .. } = error else {
            panic!("a cancelled handle is a stop");
        };
        assert_eq!(stop, Stop::Cancelled { cause });
        assert_eq!(budget.live(), 0);
    }
}

#[trace("IR-1223")]
#[test]
fn rational_growth_stops_at_a_typed_affine_locus() {
    let mut limits = environment::limits();
    limits.integer_bits = 2;
    let bounds = Bounds::new(limits, Cancel::new());
    let error =
        mint_admitted_equality_decision(ReaderSeal, affine_descriptor(), &bounds, &storage())
            .unwrap_err();
    let EqualityMaterializationError::Stopped { stop, locus } = error else {
        panic!("typed rational growth stop");
    };
    assert!(
        matches!(
            stop,
            Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 2,
                ..
            }
        ),
        "{stop:?}"
    );
    assert!(
        matches!(locus, EqualityMaterializationLocus::Edge { row: 0, .. }),
        "{locus:?}"
    );
}

#[trace("IR-1223")]
#[test]
fn a_long_retained_path_materializes_on_a_small_stack_without_a_depth_cap() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let count = 2_048_u64;
            let root = common::node(10_000 + count);
            let id = || declared(common::node(10_000));
            let path = || -> Vec<_> {
                (1..=count)
                    .map(|n| EqualityUnitEdgeDescriptor {
                        target: common::node(10_000 + n),
                        scale: rational(1),
                        offset: rational(0),
                    })
                    .collect()
            };
            let mut original = descriptor();
            original.schedule = EqualitySchedule::Quantity;
            original.left = EqualityOperand::typed(ValueType::Quantity(id()));
            original.right = EqualityOperand::typed(ValueType::Quantity(id()));
            original.units.push(EqualityUnitDescriptor {
                id: id(),
                form: EqualityUnitForm::Declared {
                    dimension_node: common::node(9_998),
                    dimension_terms: vec![(common::node(9_998), Integer::one())],
                    path: path(),
                },
            });
            let decision = minted(original);
            let EqualityUnitForm::Declared { path: retained, .. } = &decision.units()[0].form
            else {
                panic!("declared");
            };
            assert_eq!(retained, &path());
            let filament_semantic_value::quantity::QuantityUnit::Declared(native) =
                decision.resolved_units().get(id()).unwrap()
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

fn case_copy_descriptor(case: &str) -> EqualityDecisionDescriptor {
    let declaration = common::node(700);
    let variant = || environment::variant(declaration.clone(), case);
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Enum;
    original.left = EqualityOperand::typed(enum_shape(&[variant()]));
    original.right = EqualityOperand::typed(enum_shape(&[variant()]));
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: vec![case.into()],
        });
    original.enum_members.push(EqualityEnumMemberDescriptor {
        variant: variant(),
        declaration: declaration.clone(),
        member: common::node(701),
        ordered: false,
        position: 0,
        case: case.into(),
    });
    original
}

#[trace("IR-1223")]
#[test]
fn enum_case_copy_respects_the_callers_text_limit_without_normalizing() {
    let case = "e\u{301}";
    let mut limits = environment::limits();
    limits.text_input_bytes = 2;
    let tight = Bounds::new(limits, Cancel::new());
    let error =
        mint_admitted_equality_decision(ReaderSeal, case_copy_descriptor(case), &tight, &storage())
            .unwrap_err();
    let EqualityMaterializationError::Stopped { stop, .. } = error else {
        panic!("a text limit is a stop");
    };
    assert!(
        matches!(
            stop,
            Stop::ValueLimit {
                limit: LimitKind::TextInputBytes,
                ..
            }
        ),
        "{stop:?}"
    );
    let decision = minted(case_copy_descriptor(case));
    assert_eq!(decision.enum_members()[0].case.as_ref(), case);
    assert_eq!(
        decision
            .resolved_enum_members()
            .resolve(&decision.enum_members()[0].variant, &bounds(), &storage())
            .unwrap()
            .unwrap()
            .case(),
        case
    );
}

#[trace("IR-1223")]
#[test]
fn materialization_codes_have_a_closed_round_trip_catalog() {
    use filament_semantic_value::reader_admission::EqualityMaterializationCode as Code;
    assert_eq!(Code::ALL.map(Code::as_str), ["stopped", "identity_form"]);
    for code in Code::ALL {
        assert_eq!(Code::from_code(code.as_str()), Some(code));
    }
    for unknown in ["", "STOPPED", "unknown", "stopped ", "resource", "capacity"] {
        assert_eq!(Code::from_code(unknown), None);
    }
}

#[trace("IR-1223")]
#[test]
fn a_mismatched_unit_identity_arm_is_a_typed_materialization_failure() {
    for compound_id in [false, true] {
        let mut original = descriptor();
        original.units.push(EqualityUnitDescriptor {
            id: if compound_id {
                compound(vec![])
            } else {
                declared(common::node(700))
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
        let error = mint(original).unwrap_err();
        assert_eq!(error.code(), EqualityMaterializationCode::IdentityForm);
        assert_eq!(
            error,
            EqualityMaterializationError::IdentityForm {
                locus: EqualityMaterializationLocus::Unit { row: 0 },
            }
        );
    }
}

#[trace("FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_enum_comparison_keeps_independent_payloads_and_the_kernel_stop() {
    use filament_exact::{ComparisonOperator, IllTyped, IllTypedCause};
    use filament_semantic_value::enumeration::{compare_enum, EnumDeclaration};
    let cases = || vec!["e\u{301}".to_owned(), "é".to_owned()];
    let key = common::node(900);
    let left_decl = EnumDeclaration::model_owned(key.clone(), cases()).unwrap();
    let right_decl = EnumDeclaration::model_owned(key.clone(), cases()).unwrap();
    let (bounds, storage) = (bounds(), storage());
    let member = |declaration: &EnumDeclaration, case: &str, node: u64| {
        declaration
            .member(case, common::node(node), &bounds, &storage)
            .unwrap()
            .unwrap()
    };
    let left = member(&left_decl, "e\u{301}", 901);
    let right = member(&right_decl, "é", 902);
    assert_eq!(
        compare_enum(ComparisonOperator::Equal, &left, &right, &bounds, &storage),
        Ok(Outcome::Completed(false))
    );
    assert_eq!(
        compare_enum(ComparisonOperator::Equal, &left, &left, &bounds, &storage),
        Ok(Outcome::Completed(true))
    );
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let tripped = cancelled(cause);
        assert_eq!(
            compare_enum(ComparisonOperator::Equal, &left, &right, &tripped, &storage),
            Ok(Outcome::Stopped(Stop::Cancelled { cause }))
        );
    }
    let different =
        EnumDeclaration::model_owned(key, vec!["e\u{301}".to_owned(), "other".to_owned()]).unwrap();
    let different = member(&different, "e\u{301}", 901);
    assert_eq!(
        compare_enum(
            ComparisonOperator::Equal,
            &left,
            &different,
            &bounds,
            &storage
        ),
        Err(IllTyped {
            cause: IllTypedCause::DistinctEnumDeclarations
        })
    );
}

#[trace("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
#[test]
fn runtime_indexes_keep_native_rows_and_report_the_caller_stop() {
    let mut original = affine_descriptor();
    let key = common::node(880);
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: key.clone(),
            ordered: true,
            members: vec!["e\u{301}".into(), "é".into()],
        });
    let variant = environment::variant(key.clone(), "e\u{301}");
    original.enum_members.push(EqualityEnumMemberDescriptor {
        variant: variant.clone(),
        declaration: key,
        member: common::node(881),
        ordered: true,
        position: 0,
        case: "e\u{301}".into(),
    });
    let decision = minted(original);
    let index = decision.resolved_enum_members();
    let (bounds, storage) = (bounds(), storage());
    let expected = index.resolve(&variant, &bounds, &storage).unwrap().unwrap();
    let actual = index.resolve(&variant, &bounds, &storage).unwrap().unwrap();
    assert!(
        std::ptr::eq(expected, actual),
        "the lookup lends the native row"
    );
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        assert_eq!(
            index
                .resolve(&variant, &cancelled(cause), &storage)
                .unwrap_err(),
            Stop::Cancelled { cause }
        );
    }
    let empty = TypeEnvironment::default();
    assert_eq!(
        empty.admits(
            &ValueType::Boolean,
            &Value::Boolean(true),
            &bounds,
            &storage
        ),
        Ok(true)
    );
    assert_eq!(
        empty.admits(
            &ValueType::Boolean,
            &Value::Integer(Integer::one()),
            &bounds,
            &storage
        ),
        Ok(false)
    );
    assert!(empty
        .admits(
            &ValueType::Boolean,
            &Value::Boolean(true),
            &cancelled(CancelCause::Requested),
            &storage
        )
        .is_err());
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_result_units_preserve_normalization() {
    use filament_semantic_value::quantity::{result_unit, QuantityUnit, UnitOperation};
    let decision = minted(affine_descriptor());
    let root = decision.resolved_units().get(root_id()).unwrap();
    let (bounds, storage) = (bounds(), storage());
    for operation in [
        UnitOperation::Multiply,
        UnitOperation::Divide,
        UnitOperation::Add,
        UnitOperation::Subtract,
    ] {
        let actual = result_unit(operation, root, root, &bounds, &storage)
            .expect("generous bounds")
            .expect("the operation is well typed");
        match operation {
            UnitOperation::Multiply => {
                let QuantityUnit::Compound(unit) = &actual else {
                    panic!("compound product");
                };
                assert_eq!(
                    unit.terms().collect::<Vec<_>>(),
                    vec![(common::node(403), &Integer::from(2_i64))]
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
        let stopped = result_unit(
            operation,
            root,
            root,
            &cancelled(CancelCause::Requested),
            &storage,
        );
        assert_eq!(
            stopped,
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_quantity_arithmetic_keeps_original_unit_schedule_and_values() {
    use filament_semantic_value::quantity::{evaluate_quantity_unit, QuantityOperation};
    use filament_semantic_value::semantic_node::IDENTITY_LIMITS;
    let decision = minted(affine_descriptor());
    let table = decision.resolved_units();
    let left = Quantity::new(rational(3), root_id());
    let right = Quantity::new(rational(2), root_id());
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
        ratio(3, 2),
        ratio(1, 9),
    ];
    let (bounds, storage) = (bounds(), storage());
    for (operation, value) in operations.into_iter().zip(values) {
        let Ok(Outcome::Completed((quantity, _unit))) =
            evaluate_quantity_unit(operation, IDENTITY_LIMITS, &bounds, &storage)
        else {
            panic!("the independent arithmetic oracle completes");
        };
        assert_eq!(quantity.magnitude(), &value);
        let stopped = evaluate_quantity_unit(
            operation,
            IDENTITY_LIMITS,
            &cancelled(CancelCause::Deadline),
            &storage,
        );
        assert!(matches!(
            stopped,
            Ok(Outcome::Stopped(Stop::Cancelled {
                cause: CancelCause::Deadline
            }))
        ));
    }
}

#[trace("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_quantity_conversion_keeps_affine_stages_strict_refusals_and_owned_results() {
    use filament_exact::{QuantityCarrier, RoundingMode};
    use filament_semantic_value::quantity::{convert_quantity, ConvertedValue, QuantityTarget};
    let decision = minted(affine_descriptor());
    let table = decision.resolved_units();
    let value = Quantity::new(ratio(1, 3), source_id());
    let source = table.resolve(&value).unwrap();
    let unit = table.get(root_id()).unwrap();
    let decimal = |rounding| {
        environment::decimal_type(
            Integer::from(-100_000_i64),
            Integer::from(100_000_i64),
            2,
            2,
            rounding,
        )
    };
    let integer = || environment::interval(Integer::from(-100_i64), Integer::from(100_i64));
    let rational_domain = |upper| {
        environment::rational_domain(
            environment::interval(Integer::zero(), Integer::from(upper)),
            environment::interval(Integer::one(), Integer::from(12_i64)),
        )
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
            domain: environment::interval(Integer::zero(), Integer::one()),
            rounding: RoundingMode::NearestEven,
        },
        QuantityTarget::Decimal(environment::decimal_type(
            Integer::zero(),
            Integer::one(),
            2,
            2,
            RoundingMode::NearestEven,
        )),
    ];
    let (bounds, storage) = (bounds(), storage());
    for (index, target) in targets.iter().enumerate() {
        let outcome = convert_quantity(source, unit, target, &bounds, &storage).unwrap();
        match outcome {
            Outcome::Completed(conversion) => {
                assert!(index <= 6, "target {index} must refuse");
                assert_eq!(conversion.canonical(), &ratio(76, 3));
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
                    ConvertedValue::Integer { value, placed } => {
                        assert_eq!(value, &Integer::from(25_i64));
                        assert!(placed.loss().is_some());
                    }
                }
            }
            Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(refusal))) => match index {
                7 | 8 => assert!(matches!(refusal, Refusal::InexactDecimal { .. })),
                9 | 10 => assert!(matches!(refusal, Refusal::InexactConversion { .. })),
                11 => assert!(matches!(refusal, Refusal::RationalOutOfDomain { .. })),
                12 => assert!(matches!(refusal, Refusal::IntegerOutOfDomain { .. })),
                13 => assert!(matches!(refusal, Refusal::DecimalOutOfDomain { .. })),
                _ => panic!("an independently admissible target must complete: {refusal:?}"),
            },
            Outcome::Stopped(other) => panic!("target {index} stopped unexpectedly: {other:?}"),
        }
        let stopped = convert_quantity(
            source,
            unit,
            target,
            &cancelled(CancelCause::Requested),
            &storage,
        );
        assert!(
            matches!(
                stopped,
                Ok(Outcome::Stopped(Stop::Cancelled {
                    cause: CancelCause::Requested
                }))
            ),
            "target {index}: {stopped:?}"
        );
    }
}

/// Mint `original`, evaluate its checked equality over `left` and `right`, and
/// require `expected`; a tripped handle then stops the same evaluation.
fn assert_checked_case(
    original: EqualityDecisionDescriptor,
    types: &TypeEnvironment,
    left: &Value,
    right: &Value,
    expected: Outcome<bool>,
) {
    let decision = minted(original);
    let checked = CheckedEquality::from_admitted_decision(&decision);
    assert_eq!(evaluate(checked, types, left, right), expected);
    if matches!(expected, Outcome::Completed(_)) {
        let stopped = checked.evaluate(
            types,
            left,
            right,
            &cancelled(CancelCause::Requested),
            &storage(),
        );
        assert_eq!(
            stopped,
            Outcome::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }
}

#[trace("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_checked_equality_preserves_five_schedules_and_original_first_error() {
    use filament_exact::{FieldValue, FloatType, IeeeValue, IeeeWidth, Presence};
    use filament_semantic_value::declaration::FieldDeclaration;
    let types = TypeEnvironment::default();
    let base = || {
        let mut base = descriptor();
        base.operator = EqualityOperator::Equal;
        base
    };
    assert_checked_case(
        base(),
        &types,
        &Value::Integer(Integer::one()),
        &Value::Boolean(true),
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
            },
        ))),
    );
    assert_checked_case(
        base(),
        &types,
        &Value::Boolean(true),
        &Value::Boolean(false),
        Outcome::Completed(false),
    );
    let mut negated = base();
    negated.operator = EqualityOperator::NotEqual;
    assert_checked_case(
        negated,
        &types,
        &Value::Boolean(true),
        &Value::Boolean(false),
        Outcome::Completed(true),
    );
    let float = || {
        let mut float = base();
        float.schedule = EqualitySchedule::Float;
        float.left =
            EqualityOperand::typed(ValueType::Float(FloatType::exact(IeeeWidth::Binary64)));
        float.right =
            EqualityOperand::typed(ValueType::Float(FloatType::exact(IeeeWidth::Binary64)));
        float
    };
    assert_checked_case(
        float(),
        &types,
        &Value::Float(IeeeValue::binary64(0)),
        &Value::Float(IeeeValue::binary64(0x8000_0000_0000_0000)),
        Outcome::Completed(true),
    );
    let nan = || Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0000));
    assert_checked_case(float(), &types, &nan(), &nan(), Outcome::Completed(false));
    let text_type = TextType::new(0, 32, TextProfile::BinaryUtf8).unwrap();
    let mut text_case = base();
    text_case.schedule = EqualitySchedule::Text;
    text_case.left = EqualityOperand::typed(ValueType::Text(text_type));
    text_case.right = EqualityOperand::typed(ValueType::Text(text_type));
    assert_checked_case(
        text_case,
        &types,
        &text("é", &text_type),
        &text("e\u{301}", &text_type),
        Outcome::Completed(false),
    );
    let declaration = common::node(950);
    let variants: Vec<_> = ["e\u{301}", "é"]
        .iter()
        .map(|case| environment::variant(declaration.clone(), case))
        .collect();
    let mut enum_case = base();
    enum_case.schedule = EqualitySchedule::Enum;
    enum_case.left = EqualityOperand::typed(enum_shape(&variants));
    enum_case.right = EqualityOperand::typed(enum_shape(&variants));
    enum_case
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: vec!["e\u{301}".into(), "é".into()],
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
            case: ["e\u{301}", "é"][position].into(),
        })
        .collect();
    assert_checked_case(
        enum_case,
        &types,
        &environment::enum_value(variants[0].clone(), 0),
        &environment::enum_value(variants[1].clone(), 1),
        Outcome::Completed(false),
    );
    let mut quantity = affine_descriptor();
    quantity.operator = EqualityOperator::Equal;
    let left = Value::Quantity(Quantity::new(rational(1), source_id()));
    let right = Value::Quantity(Quantity::new(rational(32), root_id()));
    assert_checked_case(quantity, &types, &left, &right, Outcome::Completed(true));
    let key = common::nested_node();
    let nested_types = environment::environment(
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
    );
    let mut nested = base();
    nested.left = EqualityOperand::typed(ValueType::Composite(key.clone()));
    nested.right = EqualityOperand::typed(ValueType::Composite(key.clone()));
    let record = |bits| {
        environment::construct_record(
            &nested_types,
            key.clone(),
            vec![(
                "a variable field é",
                FieldValue::Present(Value::Float(IeeeValue::binary64(bits))),
            )],
        )
        .unwrap()
    };
    assert_checked_case(
        nested,
        &nested_types,
        &record(0),
        &record(0x8000_0000_0000_0000),
        Outcome::Completed(true),
    );
}

#[trace("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5")]
#[test]
fn native_checked_operands_keep_integer_rational_decimal_conversion_and_refusal_policy() {
    use filament_exact::RoundingMode;
    let interval = || environment::interval(Integer::from(-100_i64), Integer::from(100_i64));
    let rational_type = || {
        ValueType::Rational(environment::rational_domain(
            interval(),
            environment::interval(Integer::one(), Integer::from(100_i64)),
        ))
    };
    let integral_type = || {
        ValueType::Rational(environment::rational_domain(
            interval(),
            environment::interval(Integer::one(), Integer::one()),
        ))
    };
    let decimal_type = |scale, rounding| {
        ValueType::Decimal(environment::decimal_type(
            Integer::from(-100_000_i64),
            Integer::from(100_000_i64),
            scale,
            scale,
            rounding,
        ))
    };
    let decimal = environment::decimal_value;
    let run =
        |source: ValueType, target: ValueType, right_type: ValueType, left: Value, right: Value| {
            let mut original = descriptor();
            original.operator = EqualityOperator::Equal;
            original.left = EqualityOperand::converted(source, target);
            original.right = EqualityOperand::typed(right_type);
            assert_checked_case(
                original,
                &TypeEnvironment::default(),
                &left,
                &right,
                Outcome::Completed(true),
            );
        };
    run(
        ValueType::Int(interval()),
        rational_type(),
        rational_type(),
        Value::Integer(Integer::from(2_i64)),
        Value::Rational(rational(2)),
    );
    run(
        integral_type(),
        ValueType::Int(interval()),
        ValueType::Int(interval()),
        Value::Rational(rational(2)),
        Value::Integer(Integer::from(2_i64)),
    );
    run(
        ValueType::Int(interval()),
        decimal_type(2, RoundingMode::Exact),
        decimal_type(2, RoundingMode::Exact),
        Value::Integer(Integer::from(2_i64)),
        decimal(200, 2),
    );
    run(
        integral_type(),
        decimal_type(2, RoundingMode::Exact),
        decimal_type(2, RoundingMode::Exact),
        Value::Rational(rational(2)),
        decimal(200, 2),
    );
    run(
        decimal_type(2, RoundingMode::Exact),
        rational_type(),
        rational_type(),
        decimal(125, 2),
        Value::Rational(ratio(5, 4)),
    );
    run(
        decimal_type(2, RoundingMode::Exact),
        ValueType::Int(interval()),
        ValueType::Int(interval()),
        decimal(200, 2),
        Value::Integer(Integer::from(2_i64)),
    );
    run(
        decimal_type(2, RoundingMode::Exact),
        decimal_type(1, RoundingMode::NearestEven),
        decimal_type(1, RoundingMode::NearestEven),
        decimal(125, 2),
        decimal(12, 1),
    );
}

#[trace("FR-113-AC-18", "FR-137-AC-5")]
#[test]
fn native_runtime_type_query_preserves_union_joins_and_stops_with_the_kernel_stop() {
    use filament_exact::{CollectionKind, CollectionType, MapType};
    use filament_semantic_value::declaration::UnionMemberDeclaration;
    let record = common::nested_node();
    let handle = common::node(970);
    let final_key = common::node(971);
    let unsealed = common::node(972);
    let mut types = environment::environment(
        [
            CompositeDeclaration::new(record, "Record", CompositeShape::Record(vec![])),
            CompositeDeclaration::new(
                handle.clone(),
                "Union",
                CompositeShape::Union(vec![UnionMemberDeclaration::resolved(
                    environment::identifier("Only"),
                    vec![],
                )]),
            ),
            CompositeDeclaration::new(unsealed.clone(), "Unsealed", CompositeShape::Union(vec![])),
        ],
        [],
    );
    types
        .seal_union_verified(
            handle.clone(),
            final_key.clone(),
            vec![environment::union_member(final_key.clone(), "Only")],
            &bounds(),
            &storage(),
        )
        .unwrap();
    let nested = || {
        let mut nested = ValueType::Composite(common::nested_node());
        for _ in 0..64 {
            nested = common::option(nested);
        }
        nested
    };
    let inputs: Vec<Box<dyn Fn() -> ValueType>> = vec![
        Box::new(|| ValueType::Boolean),
        Box::new(|| ValueType::Composite(common::nested_node())),
        Box::new({
            let handle = handle.clone();
            move || ValueType::Composite(handle.clone())
        }),
        Box::new({
            let final_key = final_key.clone();
            move || ValueType::Composite(final_key.clone())
        }),
        Box::new(move || ValueType::Composite(unsealed.clone())),
        Box::new(|| ValueType::Composite(common::node(979))),
        Box::new(move || {
            common::collection(CollectionType::new(
                CollectionKind::Sequence,
                nested(),
                None,
            ))
        }),
        Box::new(|| {
            common::map(
                MapType::new(
                    ValueType::Integer,
                    ValueType::Composite(common::node(970)),
                    None,
                )
                .unwrap(),
            )
        }),
    ];
    let (bounds, storage) = (bounds(), storage());
    for input in &inputs {
        let value_type = input();
        let expected = types
            .runtime_type(&value_type, &bounds, &storage)
            .unwrap()
            .is_some();
        assert_eq!(
            types.runtime_type_is_representable(&value_type, &bounds, &storage),
            Ok(expected)
        );
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            assert_eq!(
                types.runtime_type_is_representable(&value_type, &cancelled(cause), &storage),
                Err(Stop::Cancelled { cause }),
                "a tripped handle stops the query before it answers"
            );
        }
    }
}

fn heavy_enum_descriptor(count: u64) -> EqualityDecisionDescriptor {
    let declaration = common::node(300);
    let cases: Vec<String> = (0..count)
        .map(|n| format!("{}{n:04}", "n".repeat(2000)))
        .collect();
    let variants: Vec<VariantId> = cases
        .iter()
        .map(|case| environment::variant(common::node(300), case))
        .collect();
    let mut original = descriptor();
    original.schedule = EqualitySchedule::Enum;
    original.left = EqualityOperand::typed(enum_shape(&variants));
    original.right = EqualityOperand::typed(enum_shape(&variants));
    original
        .enum_declarations
        .push(EqualityEnumDeclarationDescriptor {
            key: declaration.clone(),
            ordered: false,
            members: cases.clone(),
        });
    original.enum_members = variants
        .into_iter()
        .zip(cases)
        .enumerate()
        .map(|(position, (variant, case))| EqualityEnumMemberDescriptor {
            variant,
            declaration: declaration.clone(),
            member: common::node(1000 + u64::try_from(position).unwrap()),
            ordered: false,
            position,
            case: case.into(),
        })
        .collect();
    original
}

/// The smallest storage bound under which `run` completes; every smaller
/// bound probed on the way is a workspace-limit stop that retains nothing.
fn admitting_bound<T>(run: impl Fn(&StorageBudget) -> Result<T, Stop>) -> u64 {
    let denied = |bound: u64| {
        let storage = StorageBudget::new(StorageClass::Workspace, bound);
        let result = run(&storage);
        let denied = match result {
            Ok(_) => false,
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. })) => true,
            Err(other) => panic!("expected a workspace limit, got {other:?}"),
        };
        assert_eq!(storage.live(), 0, "bound {bound} retains no bytes");
        denied
    };
    let (mut low, mut high) = (0, 1_u64 << 26);
    assert!(!denied(high), "the operation fits 64 MiB");
    while low < high {
        let middle = low + (high - low) / 2;
        if denied(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

#[trace("FR-137-AC-4")]
#[test]
fn a_checked_equality_copy_equals_its_source() {
    let (bounds, storage) = (bounds(), storage());
    for original in [
        descriptor(),
        affine_descriptor(),
        utf8_enum_descriptor(),
        heavy_enum_descriptor(3),
    ] {
        let decision = minted(original);
        let source = CheckedEquality::from_admitted_decision(&decision);
        let copy = source.checked_copy(&bounds, &storage).unwrap();
        assert_eq!(&copy, source);
        assert_eq!(copy.schedule(), source.schedule());
    }
    assert_eq!(storage.live(), 0);
}

#[trace("FR-137-AC-4")]
#[test]
fn a_checked_equality_copy_holds_every_enum_row_at_once() {
    const COUNT: u64 = 32;
    const CASE_BYTES: u64 = 2004;
    let bounds = bounds();
    let bound_at = |count: u64| {
        let decision = minted(heavy_enum_descriptor(count));
        let source = CheckedEquality::from_admitted_decision(&decision);
        admitting_bound(|s| source.checked_copy(&bounds, s))
    };
    let (fewer, more) = (bound_at(COUNT), bound_at(COUNT + 1));
    let slot =
        std::mem::size_of::<(VariantId, filament_semantic_value::enumeration::EnumValue)>() as u64;
    assert!(
        more - fewer >= CASE_BYTES + slot,
        "one more row raised the bound by {}, less than its case name and row slot ({})",
        more - fewer,
        CASE_BYTES + slot
    );
}

#[trace("FR-137-AC-4")]
#[test]
fn a_checked_equality_copy_holds_units_and_enum_rows_at_once() {
    const COUNT: u64 = 32;
    let bounds = bounds();
    let enum_only = minted(heavy_enum_descriptor(COUNT));
    let mut original = heavy_enum_descriptor(COUNT);
    original.units = affine_descriptor().units;
    let decision = minted(original);
    let rows = admitting_bound(|s| {
        CheckedEquality::from_admitted_decision(&enum_only).checked_copy(&bounds, s)
    });
    let units = admitting_bound(|s| decision.resolved_units().checked_copy(&bounds, s));
    let all = admitting_bound(|s| {
        CheckedEquality::from_admitted_decision(&decision).checked_copy(&bounds, s)
    });
    assert!(
        all >= rows + units,
        "the bound {all} covers the rows' {rows} and the unit table's {units} together"
    );
}

#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_checked_equality_copy_is_the_observed_cause() {
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let decision = minted(affine_descriptor());
        let source = CheckedEquality::from_admitted_decision(&decision);
        let storage = storage();
        assert_eq!(
            source
                .checked_copy(&cancelled(cause), &storage)
                .unwrap_err(),
            Stop::Cancelled { cause }
        );
        assert_eq!(storage.live(), 0);
    }
}
