// SPDX-License-Identifier: AGPL-3.0-or-later
//! The supplied-membership path arena under real allocator denial: a denied
//! growth publishes no node and the arena's lease keeps only the capacity that
//! was admitted before it.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    Bounds, NodeKey, PhysicalStop, Stop, StorageBudget, StorageClass, UnionMember, Value, ValueType,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, TypeEnvironment, UnionMemberDeclaration,
};
use filament_semantic_value::supplied_membership::{
    InvalidMembershipCause, MembershipLocus, MembershipPart, MembershipPathArena,
    SuppliedAdmissionError, SuppliedMembershipBudget,
};
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

fn key(n: u64) -> NodeKey {
    common::node(n)
}

fn sealed_shape() -> TypeEnvironment {
    let member = |name: &str, positions: Vec<ValueType>| {
        UnionMemberDeclaration::resolved(environment::identifier(name), positions)
    };
    let shape = CompositeDeclaration::new(
        key(1),
        "Shape",
        CompositeShape::Union(vec![
            member("Empty", vec![]),
            member("Rect", vec![ValueType::Integer, ValueType::Integer]),
        ]),
    );
    let mut env = environment::environment([shape], []);
    let bindings: Vec<UnionMember> = ["Empty", "Rect"]
        .into_iter()
        .map(|name| environment::union_member(key(40), name))
        .collect();
    env.seal_union_verified(
        key(1),
        key(40),
        bindings,
        &environment::bounds(),
        &environment::storage(),
    )
    .expect("the fixture seals");
    env
}

fn rect() -> Value {
    let integer = |n: i64| Value::Integer(n.into());
    environment::trusted_union(
        key(40),
        "Rect",
        &[ValueType::Integer, ValueType::Integer],
        vec![integer(2), integer(3)],
    )
}

/// Everything an admission needs, built before any denial is armed.
struct Run {
    env: TypeEnvironment,
    value: Value,
    expected: ValueType,
    bounds: Bounds,
}

impl Run {
    fn new() -> Self {
        Self {
            env: sealed_shape(),
            value: rect(),
            expected: ValueType::Composite(key(1)),
            bounds: environment::bounds(),
        }
    }

    fn admit(
        &self,
        arena: &mut MembershipPathArena,
        storage: &StorageBudget,
        ceiling: u64,
    ) -> Result<(), SuppliedAdmissionError<InvalidMembershipCause>> {
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        let mut budget = SuppliedMembershipBudget::new(ceiling);
        self.env.admit_supplied::<InvalidMembershipCause>(
            &self.expected,
            &self.value,
            arena,
            at,
            &mut budget,
            &self.bounds,
            storage,
        )
    }
}

/// An allocator denial of the arena's first growth, and of a later growth,
/// leaves the arena's lease on the capacity it actually holds: the denied
/// growth's bytes are not retained, the lease equals the live bytes, and
/// dropping the arena releases it.
#[trace("FR-109-AC-11")]
#[test]
fn a_denied_allocation_keeps_only_the_admitted_arena_capacity() {
    let run = Run::new();

    // The node size is the smallest lease any prefix of the admission holds.
    let node = (0..64)
        .filter_map(|ceiling| {
            let storage = StorageBudget::new(StorageClass::Workspace, u64::MAX);
            let mut arena = MembershipPathArena::new().unwrap();
            let _ = run.admit(&mut arena, &storage, ceiling);
            Some(arena.retained_bytes()).filter(|bytes| *bytes > 0)
        })
        .min()
        .expect("some prefix retains a node");
    let node_size = usize::try_from(node).unwrap();

    let storage = StorageBudget::new(StorageClass::Workspace, u64::MAX);
    let mut control = MembershipPathArena::new().unwrap();
    run.admit(&mut control, &storage, 64)
        .expect("the control admits");
    let full = control.retained_bytes();
    assert!(
        full >= 2 * node,
        "the admission grows the arena at least twice"
    );
    drop(control);

    // Deny the first growth (`node` bytes) and a later one (`2 * node`); other
    // allocations of those sizes are skipped until the arena's own is reached.
    let denied_growth = |size: usize, kept: u64| {
        (0..16)
            .find_map(|skip| {
                let storage = StorageBudget::new(StorageClass::Workspace, u64::MAX);
                let mut arena = MembershipPathArena::new().unwrap();
                fsv_failing_allocator::arm_size(size, skip);
                let result = run.admit(&mut arena, &storage, 64);
                let denied = fsv_failing_allocator::disarm();
                let is_growth = matches!(
                    result,
                    Err(SuppliedAdmissionError::Stopped {
                        stop: Stop::Physical(PhysicalStop::Allocation { requested_bytes }),
                        ..
                    }) if requested_bytes == size
                ) && denied == Some(size)
                    && storage.live() == arena.retained_bytes()
                    && arena.retained_bytes() == kept;
                is_growth.then_some((arena, storage))
            })
            .expect("the arena's own growth is denied at some skip")
    };
    for (size, kept) in [(node_size, 0), (2 * node_size, node)] {
        let (arena, storage) = denied_growth(size, kept);
        assert_eq!(
            arena.retained_bytes(),
            kept,
            "{size}: only admitted capacity"
        );
        assert_eq!(storage.live(), kept);
        drop(arena);
        assert_eq!(storage.live(), 0, "{size}: drop releases the lease");
    }
}
