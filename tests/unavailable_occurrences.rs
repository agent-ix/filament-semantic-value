// SPDX-License-Identifier: AGPL-3.0-or-later
//! An unavailable sequence occurrence carries a position and no value: the
//! supplied walk admits it only as a `Sequence` element.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{CollectionKind, Value, ValueType};
use filament_semantic_value::declaration::{TypeEnvironment, TypeEnvironmentLimits};
use filament_semantic_value::supplied_membership::{
    InvalidMembershipCause, MembershipLocus, MembershipPart, MembershipPathArena, PathStep,
    SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

fn types() -> TypeEnvironment {
    TypeEnvironment::bounded(
        [],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("an empty environment admits")
}

struct Admitted {
    result: Result<(), SuppliedAdmissionError<InvalidMembershipCause>>,
    arena: MembershipPathArena,
    root: MembershipLocus,
}

fn admit_supplied(expected: &ValueType, value: &Value) -> Admitted {
    let mut arena = MembershipPathArena::new().expect("arena");
    let root = MembershipLocus {
        path: arena.root(2),
        part: MembershipPart::Value,
    };
    let mut budget = SuppliedMembershipBudget::new(10_000);
    let result = types().admit_supplied::<InvalidMembershipCause>(
        expected,
        value,
        &mut arena,
        root,
        &mut budget,
        &common::bounds(),
        &common::storage(),
    );
    Admitted {
        result,
        arena,
        root,
    }
}

fn boolean_sequence(elements: Vec<Value>) -> Value {
    environment::collection_of(CollectionKind::Sequence, ValueType::Boolean, elements)
}

fn sequence_type() -> ValueType {
    common::collection(filament_exact::CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Boolean,
        None,
    ))
}

const GAP: fn() -> Value = || Value::UnavailableSequenceOccurrence;
const YES: fn() -> Value = || Value::Boolean(true);

/// A sequence holding an unavailable occurrence at the first, a middle, the
/// last or several positions, or only that occurrence, is admitted.
#[trace("FR-109-AC-10")]
#[test]
fn a_sequence_admits_unavailable_occurrences_at_every_position() {
    let layouts: [Vec<Value>; 6] = [
        vec![GAP(), YES(), YES()],
        vec![YES(), GAP(), YES()],
        vec![YES(), YES(), GAP()],
        vec![GAP(), YES(), GAP(), GAP()],
        vec![GAP()],
        vec![],
    ];
    for layout in layouts {
        let value = boolean_sequence(layout);
        assert_eq!(admit_supplied(&sequence_type(), &value).result, Ok(()));
    }
}

/// The same occurrence as an element of a `Set`, as an `Option` payload or as
/// the root value is the wrong kind at its locus, and so is a sequence element
/// of the wrong kind.
#[trace("FR-109-AC-10")]
#[test]
fn an_unavailable_occurrence_outside_a_sequence_is_refused_as_the_wrong_kind() {
    let wrong_kind = |walk: &Admitted| match &walk.result {
        Err(SuppliedAdmissionError::Invalid {
            cause: InvalidMembershipCause::Kind,
            locus,
        }) => *locus,
        other => panic!("the wrong kind is refused: {other:?}"),
    };

    let root = admit_supplied(&ValueType::Boolean, &GAP());
    assert_eq!(wrong_kind(&root), root.root);

    let walk = admit_supplied(
        &common::collection(filament_exact::CollectionType::new(
            CollectionKind::Set,
            ValueType::Boolean,
            None,
        )),
        &trusted_collection(CollectionKind::Set, vec![GAP()]),
    );
    let locus = wrong_kind(&walk);
    let resolved = walk.arena.resolve(locus).expect("rooted locus");
    assert!(matches!(
        resolved.steps_from_leaf().next(),
        Some(PathStep::CollectionElement(0))
    ));

    let option = environment::trusted_option_of(ValueType::Boolean, Some(GAP()));
    let walk = admit_supplied(&common::option(ValueType::Boolean), &option);
    let locus = wrong_kind(&walk);
    assert!(walk.arena.resolve(locus).is_some());

    let mixed = boolean_sequence(vec![YES(), Value::Integer(filament_exact::Integer::one())]);
    let walk = admit_supplied(&sequence_type(), &mixed);
    let locus = wrong_kind(&walk);
    let resolved = walk.arena.resolve(locus).expect("rooted locus");
    assert!(matches!(
        resolved.steps_from_leaf().next(),
        Some(PathStep::CollectionElement(1))
    ));
}

fn trusted_collection(kind: CollectionKind, elements: Vec<Value>) -> Value {
    environment::collection_of(kind, ValueType::Boolean, elements)
}
