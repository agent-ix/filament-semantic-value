// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native object-closure reservations under real allocator denial.
mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{
    from_admitted_map, FieldValue, MapType, ObjectReference, OptionValue, PhysicalStop, Presence,
    Stop, Value, ValueType,
};
use filament_semantic_value::declaration::{
    FieldDeclaration, ObjectTypeDeclaration, TypeEnvironment,
};
use filament_semantic_value::object_closure::{ObjectClosure, ObjectClosureError};
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

type Objects = Vec<(ObjectReference, Vec<(&'static str, FieldValue)>)>;

fn types(value_type: ValueType) -> TypeEnvironment {
    environment::environment(
        [],
        [ObjectTypeDeclaration::new(
            common::effective(1),
            "Type",
            vec![FieldDeclaration::new("x", value_type, Presence::Required)],
        )],
    )
}

fn input(unknown_type: bool, value: Value) -> Objects {
    vec![(
        common::object_reference(
            common::universe(1),
            common::effective(if unknown_type { 2 } else { 1 }),
            common::object_id("owner"),
        ),
        vec![("x", FieldValue::Present(value))],
    )]
}

fn int(n: i64) -> Value {
    Value::Integer(n.into())
}

fn assert_native_blocks(
    environment: &TypeEnvironment,
    make: &dyn Fn() -> Objects,
    unknown_type: bool,
) {
    let (bounds, budget) = (environment::bounds(), environment::storage());
    let objects = make();
    fsv_failing_allocator::begin_counting();
    let control = ObjectClosure::new(environment, objects, &[], &bounds, &budget);
    let allocations = fsv_failing_allocator::end_counting();
    assert!(
        allocations > 0 || unknown_type,
        "a refusal may allocate nothing"
    );
    assert_eq!(budget.live(), 0, "every scratch lease is released");
    if unknown_type {
        assert!(matches!(control, Err(ObjectClosureError::Invalid(_))));
    } else {
        assert!(control.is_ok());
    }
    for successful in 0..allocations {
        let objects = make();
        let (bounds, budget) = (environment::bounds(), environment::storage());
        fsv_failing_allocator::arm(successful);
        let result = ObjectClosure::new(environment, objects, &[], &bounds, &budget);
        let denied = fsv_failing_allocator::disarm();
        let Err(ObjectClosureError::Stopped(Stop::Physical(PhysicalStop::Allocation {
            requested_bytes,
        }))) = result
        else {
            panic!("native allocator denial must retain its typed allocation cause: arm {successful} of {allocations}: {:?}", result.as_ref().map(|_| ()));
        };
        assert_eq!(
            Some(requested_bytes),
            denied,
            "the reported bytes equal the actual native block"
        );
        assert_eq!(budget.live(), 0, "a denied growth leaves no live lease");
    }
}

fn leaf_map_type() -> MapType {
    MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap()
}

fn outer_map_type() -> MapType {
    MapType::new(ValueType::Integer, common::map(leaf_map_type()), None).unwrap()
}

fn admitted_map(map_type: MapType, entries: Vec<(Value, Value)>) -> Value {
    from_admitted_map(
        map_type,
        entries,
        &environment::bounds(),
        &environment::storage(),
    )
    .unwrap()
}

fn inner_map() -> Value {
    admitted_map(leaf_map_type(), vec![(int(10), int(2)), (int(9), int(3))])
}

#[trace("FR-106-AC-16", "FR-106-AC-17", "FR-137-AC-8")]
#[test]
fn ordinary_scalar_nested_map_and_type_link_blocks_report_allocator_denial_in_bytes() {
    assert_native_blocks(&types(ValueType::Integer), &|| input(false, int(1)), false);

    assert_native_blocks(
        &types(common::map(outer_map_type())),
        &|| {
            input(
                false,
                admitted_map(
                    outer_map_type(),
                    vec![(int(10), inner_map()), (int(9), inner_map())],
                ),
            )
        },
        false,
    );

    let nested = || {
        let inside = environment::option_of(ValueType::Integer, Some(int(1)));
        environment::option_of(common::option(ValueType::Integer), Some(inside))
    };
    let _ = OptionValue::construct; // the public constructor the fixture helper wraps
    assert_native_blocks(
        &types(common::option(common::option(ValueType::Integer))),
        &|| input(false, nested()),
        false,
    );
}

#[trace("FR-106-AC-16", "FR-106-AC-17", "FR-137-AC-8")]
#[test]
fn native_refusal_copy_blocks_retain_the_actual_denied_request() {
    assert_native_blocks(&types(ValueType::Integer), &|| input(true, int(1)), true);
}
