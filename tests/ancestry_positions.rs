// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public ancestry results checked against an independent Boolean closure.

mod common;

use filament_exact::{EffectiveId, Needed, PhysicalStop, Presence, Stop, ValueType};
use filament_semantic_value::declaration::{
    DeclarationCause, EnvironmentError, EnvironmentFailure, EnvironmentLimit, EnvironmentLimitKind,
    FieldDeclaration, FieldRef, InvalidDeclaration, ObjectTypeDeclaration, TypeEnvironment,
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
                environment
                    .conforms(
                        &key(child),
                        &key(parent),
                        &common::bounds(),
                        &common::storage()
                    )
                    .unwrap(),
                reachable,
                "{name}: {child} conforms to {parent}"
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

#[trace("FR-113-AC-10", "FR-113-AC-11")]
#[test]
fn bounded_conformance_reuses_admitted_ancestry_without_storage() {
    let parents: &[&[usize]] = &[&[], &[0], &[0]];
    let storage = common::storage();
    let environment = TypeEnvironment::bounded(
        [],
        declarations(parents),
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &storage,
    )
    .expect("ancestry fixture admits");
    let bounds = common::bounds();

    assert!(environment
        .conforms_bounded(&key(2), &key(0), &bounds)
        .expect("ancestor query"));
    assert!(environment
        .conforms_bounded(&key(1), &key(1), &bounds)
        .expect("reflexive query"));
    assert!(!environment
        .conforms_bounded(&key(1), &key(2), &bounds)
        .expect("unrelated query"));
    assert!(!environment
        .conforms_bounded(&key(99), &key(0), &bounds)
        .expect("unknown key query"));
    assert!(!environment
        .conforms_bounded(&key(99), &key(99), &bounds)
        .expect("equal unknown keys are not admitted"));
    let cancel = filament_exact::Cancel::new();
    cancel.cancel(filament_exact::CancelCause::Requested);
    assert_eq!(
        environment.conforms_bounded(&key(1), &key(1), &common::bounds_with(&cancel)),
        Err(Stop::Cancelled {
            cause: filament_exact::CancelCause::Requested
        })
    );
}

#[trace("FR-110-AC-3", "FR-113-AC-12", "FR-113-AC-14")]
#[test]
fn strict_and_completed_staged_ancestry_match_the_graph_oracle() {
    let bounds = common::bounds();
    let storage = common::storage();
    for (name, parents) in GRAPHS {
        let strict = TypeEnvironment::bounded(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .expect("DAG admits");
        let pending = TypeEnvironment::stage_model(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .expect("DAG structural admission succeeds");
        let completed = pending.complete().expect("valid model verdict completes");
        assert_public_results(name, parents, &strict);
        assert_public_results(name, parents, &completed);
    }
}

#[trace("FR-108-AC-4", "FR-110-AC-2")]
#[test]
fn ancestor_step_bounds_count_edges_from_each_reached_type_once() {
    let bounds = common::bounds();
    let storage = common::storage();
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
        };
        let admitted =
            TypeEnvironment::bounded([], declarations(parents), limits, &bounds, &storage)
                .expect("exact closure edge bound admits");
        assert_public_results(name, parents, &admitted);
        let Some(bound) = required.checked_sub(1) else {
            continue;
        };
        let limits = TypeEnvironmentLimits {
            ancestor_steps: bound,
        };
        let expected = EnvironmentError::Failure(EnvironmentFailure::Limit(EnvironmentLimit::new(
            EnvironmentLimitKind::AncestorSteps,
            bound,
            u128::from(bound) + 1,
        )));
        let strict = TypeEnvironment::bounded([], declarations(parents), limits, &bounds, &storage)
            .expect_err("one short refuses");
        assert_eq!(strict, expected, "{name}: strict bound");
        let staged =
            TypeEnvironment::stage_model([], declarations(parents), limits, &bounds, &storage)
                .err()
                .expect("one short refuses before a model verdict");
        assert_eq!(staged, expected, "{name}: staged bound");
    }
}

#[trace("FR-110-AC-2")]
#[test]
fn missing_parent_precedes_cycles_and_cycles_follow_key_order() {
    let bounds = common::bounds();
    let storage = common::storage();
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
        let expected = EnvironmentError::Failure(EnvironmentFailure::Refused(refusal.clone()));
        let strict = TypeEnvironment::bounded(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .expect_err("structural graph fault refuses");
        assert_eq!(strict, expected);
        let staged = TypeEnvironment::stage_model(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .err()
        .expect("structural graph fault refuses before a model verdict");
        assert_eq!(staged, expected);
    }
}

/// Every storage stop is the kernel stop with its size in bytes, leaves no
/// partial environment, and admits the same graph once the need is allowed.
#[trace("FR-108-AC-1", "FR-108-AC-3")]
#[test]
fn every_observed_ancestry_storage_stop_is_typed_in_bytes_and_retryable() {
    let parents: &[&[usize]] = &[&[4], &[4, 2, 4], &[], &[1, 0], &[2]];
    let mut bound = 0;
    let mut stops = 0;
    let admitted = loop {
        let storage = common::storage_of(bound);
        match TypeEnvironment::bounded(
            [],
            declarations(parents),
            TypeEnvironmentLimits::default(),
            &common::bounds(),
            &storage,
        ) {
            Ok(environment) => {
                assert_eq!(storage.live(), 0);
                break environment;
            }
            Err(EnvironmentError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound: checked,
                requested: Needed::Exact(needed),
                ..
            }))) => {
                assert_eq!(checked, bound);
                assert!(needed > bound, "each retry names a larger byte need");
                assert_eq!(storage.live(), 0);
                bound = needed;
                stops += 1;
            }
            Err(other) => panic!("expected a workspace limit stop, got {other:?}"),
        }
    };
    assert!(stops >= 1, "admission must observe real growth");
    assert_public_results("storage retry", parents, &admitted);
    let one_less = common::storage_of(bound - 1);
    assert!(TypeEnvironment::bounded(
        [],
        declarations(parents),
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &one_less,
    )
    .is_err());
}

#[trace("FR-108-AC-4")]
#[test]
fn duplicate_parent_edges_admit_and_conform() {
    let declarations = |parent_edges| {
        [
            ObjectTypeDeclaration::new(key(0), "Parent", vec![]),
            ObjectTypeDeclaration::new(key(1), "Child", vec![])
                .with_supertypes((0..parent_edges).map(|_| key(0)).collect()),
        ]
    };
    for edges in [1, 2] {
        let environment = TypeEnvironment::bounded(
            [],
            declarations(edges),
            TypeEnvironmentLimits::default(),
            &common::bounds(),
            &common::storage(),
        )
        .expect("duplicate parent admits");
        assert!(environment
            .conforms(&key(1), &key(0), &common::bounds(), &common::storage())
            .unwrap());
    }
}
