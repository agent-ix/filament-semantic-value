// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public ancestry results checked against an independent Boolean closure.

mod common;

use std::cell::RefCell;

use filament_exact::{Cancel, EffectiveId, Presence, ValueType};
use filament_semantic_value::declaration::{
    DeclarationCause, EnvironmentFailure, EnvironmentLimit, EnvironmentLimitKind, FieldDeclaration,
    FieldRef, InvalidDeclaration, ObjectTypeDeclaration, ReservationDecision, TypeEnvironment,
    TypeEnvironmentLimits,
};
use ix_trace_rs::trace;

const GRAPHS: &[(&str, &[&[usize]])] = &[
    ("isolated", &[&[], &[], &[]]),
    ("chain", &[&[], &[0], &[1], &[2]]),
    ("diamond", &[&[], &[0], &[0], &[1, 2]]),
    ("shared parents", &[&[], &[0], &[0], &[1, 2], &[2, 1]]),
    ("duplicate edges", &[&[], &[0], &[0], &[2, 1, 2, 0]]),
    ("disconnected", &[&[], &[0], &[], &[2]]),
    ("non-topological key order", &[&[3], &[], &[0], &[1]]),
];

fn key(position: usize) -> EffectiveId {
    common::effective_parts(
        "ancestry-oracle",
        &format!("Type{position:02}"),
        Some(common::effective_parts("ancestry-oracle", "Scope", None)),
    )
}

fn field_name(position: usize) -> String {
    format!("field{position:02}")
}

fn declarations(parents: &[&[usize]]) -> Vec<ObjectTypeDeclaration> {
    parents
        .iter()
        .enumerate()
        .rev()
        .map(|(position, direct)| {
            ObjectTypeDeclaration::new(
                key(position),
                format!("Type{position:02}"),
                vec![FieldDeclaration::new(
                    field_name(position),
                    ValueType::Integer,
                    Presence::Required,
                )],
            )
            .with_supertypes(direct.iter().map(|parent| key(*parent)).collect())
        })
        .collect()
}

fn closure(parents: &[&[usize]]) -> Vec<Vec<bool>> {
    let mut reachable = vec![vec![false; parents.len()]; parents.len()];
    for (child, direct) in parents.iter().enumerate() {
        reachable[child][child] = true;
        for parent in *direct {
            reachable[child][*parent] = true;
        }
    }
    // Matrix closure is independent of admission's post-order DFS and row merge.
    for via in 0..parents.len() {
        let through = reachable[via].clone();
        for row in &mut reachable {
            if row[via] {
                for (reached, onward) in row.iter_mut().zip(&through) {
                    *reached |= onward;
                }
            }
        }
    }
    reachable
}

fn assert_public_results(name: &str, parents: &[&[usize]], environment: &TypeEnvironment) {
    let expected = closure(parents);
    assert_eq!(environment.object_types().count(), parents.len(), "{name}");
    for (child, row) in expected.iter().enumerate() {
        assert_eq!(
            environment
                .attributes(key(child))
                .expect("admitted type")
                .len(),
            row.iter().filter(|reached| **reached).count(),
            "{name}: inherited fields of {child}"
        );
        for (parent, reachable) in row.iter().copied().enumerate() {
            // Each query rebuilds equal identities independently of registry input.
            assert_eq!(
                environment.conforms(key(child), key(parent)),
                reachable,
                "{name}: {child} conforms to {parent}"
            );
            assert_eq!(
                environment.conforms_with_work_ref(&key(child), &key(parent), &mut || {
                    Ok::<(), ()>(())
                }),
                Ok(reachable),
                "{name}: funded {child} conforms to {parent}"
            );
            match (
                reachable,
                environment.attribute(key(child), &field_name(parent)),
            ) {
                (true, Some(attribute)) => {
                    let original = FieldRef::new(key(parent), field_name(parent));
                    assert_eq!(attribute.identity(), original, "{name}: inherited identity");
                    assert!(attribute.stands_for(&original), "{name}: inherited lineage");
                }
                (false, None) => {}
                _ => panic!("{name}: {child} inherits field from {parent} iff reachable"),
            }
        }
    }
}

#[trace("FR-110-AC-3", "FR-113-AC-12", "FR-113-AC-14")]
#[test]
fn strict_and_completed_staged_ancestry_match_the_graph_oracle() {
    for (name, parents) in GRAPHS {
        let strict = TypeEnvironment::new([], declarations(parents)).expect("DAG admits");
        let cancel = Cancel::new();
        let pending = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .expect("DAG structural admission succeeds");
        let completed = pending.complete().expect("valid model verdict completes");
        assert_eq!(strict.spent(), completed.spent(), "{name}: admission work");
        assert_public_results(name, parents, &strict);
        assert_public_results(name, parents, &completed);
    }
}

#[trace("FR-108-AC-4", "FR-110-AC-2")]
#[test]
fn ancestor_step_bounds_count_edges_from_each_reached_type_once() {
    for (name, parents) in GRAPHS {
        let required = closure(parents)
            .iter()
            .map(|row| {
                row.iter()
                    .zip(*parents)
                    .filter(|(reachable, _)| **reachable)
                    .map(|(_, direct)| direct.len())
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(0);
        let required = u64::try_from(required).expect("small fixture edge count");
        let limits = TypeEnvironmentLimits {
            ancestor_steps: required,
            ..TypeEnvironmentLimits::default()
        };
        let admitted = TypeEnvironment::bounded([], declarations(parents), limits)
            .expect("exact closure edge bound admits");
        assert_public_results(name, parents, &admitted);
        let Some(bound) = required.checked_sub(1) else {
            continue;
        };
        let limits = TypeEnvironmentLimits {
            ancestor_steps: bound,
            ..TypeEnvironmentLimits::default()
        };
        let expected = EnvironmentFailure::Limit(EnvironmentLimit::new(
            EnvironmentLimitKind::AncestorSteps,
            bound,
            u128::from(bound) + 1,
        ));
        let strict = TypeEnvironment::bounded([], declarations(parents), limits)
            .expect_err("one short refuses");
        assert_eq!(strict, expected, "{name}: strict bound");
        let cancel = Cancel::new();
        let staged =
            TypeEnvironment::stage_model_with_cancel([], declarations(parents), limits, &cancel)
                .err()
                .expect("one short refuses before a model verdict");
        assert_eq!(staged, expected, "{name}: staged bound");
    }
}

#[trace("FR-110-AC-2")]
#[test]
fn missing_parent_precedes_cycles_and_cycles_follow_key_order() {
    let cases: &[(&[&[usize]], InvalidDeclaration)] = &[
        (
            &[&[1], &[0], &[10, 9], &[8]],
            InvalidDeclaration {
                declaration: "Type02".into(),
                cause: DeclarationCause::UnknownObjectType(key(10)),
            },
        ),
        (
            &[&[2], &[3], &[0], &[1]],
            InvalidDeclaration {
                declaration: "Type00".into(),
                cause: DeclarationCause::GeneralizationCycle {
                    cycle: vec!["Type00".into(), "Type02".into(), "Type00".into()],
                },
            },
        ),
    ];
    for (parents, refusal) in cases {
        let expected = EnvironmentFailure::Refused(refusal.clone());
        let strict = TypeEnvironment::new([], declarations(parents))
            .expect_err("structural graph fault refuses");
        assert_eq!(strict, expected);
        let cancel = Cancel::new();
        let staged = TypeEnvironment::stage_model_with_cancel(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &cancel,
        )
        .err()
        .expect("structural graph fault refuses before a model verdict");
        assert_eq!(staged, expected);
    }
}

#[trace("FR-108-AC-1", "FR-108-AC-3")]
#[test]
fn every_observed_ancestry_storage_denial_is_typed_and_retryable() {
    let parents: &[&[usize]] = &[&[4], &[4, 2, 4], &[], &[1, 0], &[2]];
    let requests = RefCell::new(Vec::new());
    let expected = TypeEnvironment::bounded_with_reservation(
        [],
        declarations(parents),
        TypeEnvironmentLimits::default(),
        &|request| {
            requests.borrow_mut().push(request);
            ReservationDecision::Permit
        },
    )
    .expect("branching graph admits with actual reservations permitted");
    assert_public_results("storage control", parents, &expected);
    let requests = requests.into_inner();
    assert!(!requests.is_empty(), "admission must observe real growth");
    for (deny_at, request) in requests.iter().copied().enumerate() {
        let observed = RefCell::new(Vec::new());
        let refused = TypeEnvironment::bounded_with_reservation(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &|request| {
                let at = observed.borrow().len();
                observed.borrow_mut().push(request);
                if at == deny_at {
                    ReservationDecision::AllocationDenied
                } else {
                    ReservationDecision::Permit
                }
            },
        );
        assert_eq!(refused, Err(EnvironmentFailure::Allocation(request)));
        assert_eq!(
            observed.into_inner(),
            requests[..=deny_at],
            "denial stops before any later reservation"
        );
        let retried = TypeEnvironment::new([], declarations(parents))
            .expect("removing the storage denial admits the same graph");
        assert_eq!(retried, expected, "retry retains the complete environment");
        assert_public_results("storage retry", parents, &retried);
    }
}

#[trace("FR-108-AC-4")]
#[test]
fn duplicate_parent_edges_keep_the_copy_and_sort_work_tariff() {
    let declarations = |parent_edges| {
        [
            ObjectTypeDeclaration::new(key(0), "Parent", vec![]),
            ObjectTypeDeclaration::new(key(1), "Child", vec![])
                .with_supertypes((0..parent_edges).map(|_| key(0)).collect()),
        ]
    };
    let single = TypeEnvironment::new([], declarations(1)).expect("one parent admits");
    let duplicate = TypeEnvironment::new([], declarations(2)).expect("duplicate parent admits");
    // One extra validation edge, one extra copied parent, and a two-item sort
    // charged twice per item; there are no inherited attributes to charge.
    assert_eq!(duplicate.spent(), single.spent() + 1 + 1 + 4);
    assert!(duplicate.conforms(key(1), key(0)));
    let bound = duplicate.spent() - 1;
    let refused = TypeEnvironment::bounded(
        [],
        declarations(2),
        TypeEnvironmentLimits {
            work_units: bound,
            ..TypeEnvironmentLimits::default()
        },
    )
    .expect_err("one less than the preserved work tariff refuses");
    assert_eq!(
        refused,
        EnvironmentFailure::Limit(EnvironmentLimit::new(
            EnvironmentLimitKind::WorkUnits,
            bound,
            u128::from(duplicate.spent()),
        ))
    );
}
