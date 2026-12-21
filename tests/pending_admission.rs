// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model-owned redefinition conformance deferred to the caller's verdict:
//! staged admission, pending reads and the direct strict entry.
#![allow(
    clippy::err_expect,
    reason = "the admitted environments are not Debug, so expect_err does not apply"
)]

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{CancelCause, EffectiveId, Integer, Presence, Stop, Value, ValueType};
use filament_semantic_value::declaration::{
    DeclarationCause, EnvironmentError, EnvironmentFailure, FieldDeclaration, FieldRef,
    InvalidDeclaration, ObjectTypeDeclaration, PendingFieldFailure, PendingTypeEnvironment,
    TypeEnvironment, TypeEnvironmentLimits,
};
use ix_trace_rs::trace;

fn id(name: &str) -> EffectiveId {
    common::effective_parts(
        "pending",
        name,
        Some(common::effective_parts("pending", "Scope", None)),
    )
}

fn int(lower: i64, upper: i64) -> ValueType {
    ValueType::Int(environment::interval(
        Integer::from(lower),
        Integer::from(upper),
    ))
}

fn object(name: &str, supers: &[&str], fields: Vec<FieldDeclaration>) -> ObjectTypeDeclaration {
    ObjectTypeDeclaration::new(id(name), name, fields)
        .with_supertypes(supers.iter().map(|s| id(s)).collect())
}

fn redefining(
    name: &str,
    owner: &str,
    value_type: ValueType,
    presence: Presence,
) -> FieldDeclaration {
    FieldDeclaration::new(name, value_type, presence).with_redefines(FieldRef::new(id(owner), name))
}

/// Parent `Base.f: Int[0,10] required`, child `Child` redefining it.
fn declarations(child_field: FieldDeclaration) -> Vec<ObjectTypeDeclaration> {
    vec![
        object(
            "Base",
            &[],
            vec![FieldDeclaration::new("f", int(0, 10), Presence::Required)],
        ),
        object("Child", &["Base"], vec![child_field]),
    ]
}

fn stage<'a>(
    declarations: Vec<ObjectTypeDeclaration>,
    bounds: &'a filament_exact::Bounds,
    storage: &'a filament_exact::StorageBudget,
) -> Result<PendingTypeEnvironment<'a>, EnvironmentError> {
    TypeEnvironment::stage_model(
        [],
        declarations,
        TypeEnvironmentLimits::default(),
        bounds,
        storage,
    )
}

fn direct(declarations: Vec<ObjectTypeDeclaration>) -> Result<TypeEnvironment, EnvironmentError> {
    TypeEnvironment::bounded(
        [],
        declarations,
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
}

fn refused(error: EnvironmentError) -> DeclarationCause {
    match error {
        EnvironmentError::Failure(EnvironmentFailure::Refused(InvalidDeclaration {
            cause,
            ..
        })) => cause,
        other => panic!("a declaration refusal: {other:?}"),
    }
}

fn widens() -> Vec<ObjectTypeDeclaration> {
    declarations(redefining(
        "f",
        "Base",
        ValueType::Integer,
        Presence::Required,
    ))
}

/// Staging admits a widening redefinition without a verdict, so the caller can
/// consult FSL; dropping the pending value abandons admission and no
/// environment exists. Completing it, FSV reports the widening itself.
#[trace("FR-110-AC-1")]
#[test]
fn a_widening_redefinition_stages_and_is_abandoned_or_refused_on_completion() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let pending = stage(widens(), &bounds, &storage).expect("structurally valid");
    drop(pending);
    assert_eq!(storage.live(), 0, "an abandoned admission holds nothing");

    let pending = stage(widens(), &bounds, &storage).expect("structurally valid");
    let Err(error) = pending.complete() else {
        panic!("completion reports the widening");
    };
    assert_eq!(
        refused(error),
        DeclarationCause::RedefinitionWidens(FieldRef::new(id("Base"), "f"))
    );
}

/// Direct admission keeps strict checking: an invalid target, a widening, a
/// duplicate effective name are refused with their causes, a valid
/// redefinition is admitted with its effective attribute.
#[trace("FR-110-AC-4")]
#[test]
fn direct_admission_refuses_invalid_redefinitions_and_admits_a_valid_one() {
    assert_eq!(
        refused(direct(widens()).err().expect("widening refuses")),
        DeclarationCause::RedefinitionWidens(FieldRef::new(id("Base"), "f"))
    );
    assert_eq!(
        refused(
            direct(declarations(redefining(
                "f",
                "Base",
                int(0, 10),
                Presence::Optional
            )))
            .err()
            .expect("an optional redefiner of a required field widens")
        ),
        DeclarationCause::RedefinitionWidens(FieldRef::new(id("Base"), "f"))
    );
    assert_eq!(
        refused(
            direct(declarations(
                FieldDeclaration::new("g", int(0, 5), Presence::Required)
                    .with_redefines(FieldRef::new(id("Base"), "missing"))
            ))
            .err()
            .expect("an unknown target refuses")
        ),
        DeclarationCause::RedefinitionTarget(FieldRef::new(id("Base"), "missing"))
    );
    assert_eq!(
        refused(
            direct(declarations(FieldDeclaration::new(
                "f",
                int(0, 5),
                Presence::Required
            )))
            .err()
            .expect("a same-named non-redefining field duplicates")
        ),
        DeclarationCause::DuplicateMember("f".into())
    );

    let admitted = direct(declarations(redefining(
        "f",
        "Base",
        int(2, 5),
        Presence::Required,
    )))
    .expect("a narrowing redefinition admits");
    let effective = admitted
        .attribute(id("Child"), "f")
        .expect("the child exposes f");
    assert_eq!(effective.identity(), FieldRef::new(id("Child"), "f"));
    assert_eq!(effective.field().value_type(), &int(2, 5));
    assert!(effective.stands_for(&FieldRef::new(id("Base"), "f")));
}

/// While pending, an immediate-parent projection returns the parent's actual
/// field, type and presence with the caller's source and observation intact,
/// never the child's narrowed declaration; unknown members refuse.
#[trace("FR-110-AC-5")]
#[test]
fn a_pending_parent_read_returns_the_parents_field_and_the_callers_identities() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let mut pending = stage(
        declarations(redefining("f", "Base", int(2, 5), Presence::Required)),
        &bounds,
        &storage,
    )
    .expect("structurally valid");
    let target = FieldRef::new(id("Base"), "f");
    let read = pending
        .parent_field(id("Child"), id("Base"), &target, "child self.f", 7_u32)
        .expect("the parent exposes the redefined field");
    assert_eq!(read.field, FieldRef::new(id("Base"), "f"));
    assert_eq!(
        read.value_type,
        &int(0, 10),
        "the parent's type, not the child's"
    );
    assert_eq!(read.presence, Presence::Required);
    assert_eq!((read.source, read.observation), ("child self.f", 7));

    let unknown = FieldRef::new(id("Base"), "missing");
    assert_eq!(
        pending
            .parent_field(id("Child"), id("Base"), &unknown, (), ())
            .err(),
        Some(PendingFieldFailure::UnknownTarget(unknown))
    );
    assert!(matches!(
        pending.parent_field(id("Base"), id("Child"), &target, (), ()),
        Err(PendingFieldFailure::NotImmediateParent { .. })
    ));
    let declared = pending
        .declared_field(id("Child"), "f")
        .expect("the child declares f");
    assert_eq!(declared.value_type, &int(2, 5));
    assert!(pending.complete().is_ok());
}

/// The pending interval keeps the caller's cancellation handle: a read after
/// the handle trips stops with its cause.
#[trace("FR-110-AC-5")]
#[test]
fn a_pending_read_observes_the_callers_cancel_handle() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let mut pending = stage(widens(), &bounds, &storage).expect("structurally valid");
    bounds.cancel().cancel(CancelCause::Deadline);
    assert_eq!(
        pending.declared_field(id("Child"), "f").err(),
        Some(PendingFieldFailure::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        }))
    );
}

fn reference_fields(child: &str) -> Vec<ObjectTypeDeclaration> {
    let reference = |name: &str| ValueType::Reference(id(name));
    vec![
        object("T", &[], vec![]),
        object("S", &["T"], vec![]),
        object("U", &[], vec![]),
        object(
            "Holder",
            &[],
            vec![FieldDeclaration::new(
                "r",
                reference("T"),
                Presence::Required,
            )],
        ),
        object(
            "Sub",
            &["Holder"],
            vec![redefining(
                "r",
                "Holder",
                reference(child),
                Presence::Required,
            )],
        ),
    ]
}

/// A `Reference<S>` field redefining `Reference<T>` for a proper subtype `S`
/// finalizes and admits an `S` reference through the `T` field; the reversed
/// and unrelated redefinitions refuse.
#[trace("FR-110-AC-7")]
#[test]
fn a_reference_redefinition_by_a_subtype_completes_and_others_refuse() {
    let (bounds, storage) = (common::bounds(), common::storage());
    let pending = stage(reference_fields("S"), &bounds, &storage).expect("staged");
    let completed = pending.complete().expect("a subtype reference narrows");
    let reference = Value::Reference(common::object_reference(
        common::universe(1),
        id("S"),
        common::object_id("s1"),
    ));
    assert!(environment::admits(
        &completed,
        &ValueType::Reference(id("T")),
        &reference
    ));
    let Value::Reference(inner) = &reference else {
        unreachable!("built as a reference");
    };
    assert_eq!(
        inner.object_type(),
        &id("S"),
        "the most specific type is kept"
    );

    {
        let pending = stage(reference_fields("U"), &bounds, &storage).expect("staged");
        assert_eq!(
            refused(pending.complete().err().expect("an unrelated type widens")),
            DeclarationCause::RedefinitionWidens(FieldRef::new(id("Holder"), "r"))
        );
    }
    // Reversed: the parent holds the subtype and the child the supertype.
    let mut reversed = reference_fields("T");
    reversed[3] = object(
        "Holder",
        &[],
        vec![FieldDeclaration::new(
            "r",
            ValueType::Reference(id("S")),
            Presence::Required,
        )],
    );
    let pending = stage(reversed, &bounds, &storage).expect("staged");
    assert_eq!(
        refused(pending.complete().err().expect("a supertype widens")),
        DeclarationCause::RedefinitionWidens(FieldRef::new(id("Holder"), "r"))
    );
}
