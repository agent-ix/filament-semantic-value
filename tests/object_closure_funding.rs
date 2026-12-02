// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native object-closure reservations under real allocator denial.
mod common;

use filament_exact::{
    from_admitted_map, FieldValue, MapType, ObjectId, ObjectReference, OptionValue, Presence,
    Value, ValueType,
};
use filament_semantic_value::declaration::{
    FieldDeclaration, ObjectTypeDeclaration, StorageUnit, TypeEnvironment,
};
use filament_semantic_value::object_closure::{
    ObjectClosure, ObjectClosureFundingRefusal, ObjectClosureRequest,
};
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

fn types(value_type: ValueType) -> TypeEnvironment {
    TypeEnvironment::new(
        [],
        [ObjectTypeDeclaration::new(
            common::effective(1),
            "Type",
            vec![FieldDeclaration::new("x", value_type, Presence::Required)],
        )],
    )
    .unwrap()
}

fn input(
    unknown_type: bool,
    value: Value,
) -> [(ObjectReference, Vec<(&'static str, FieldValue)>); 1] {
    [(
        ObjectReference::new(
            common::universe(1),
            common::effective(if unknown_type { 2 } else { 1 }),
            ObjectId::new("owner").unwrap(),
        ),
        vec![("x", FieldValue::Present(value))],
    )]
}

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
#[error("caller refused block {index}: {bytes} bytes")]
struct Stop {
    index: usize,
    bytes: usize,
}

fn assert_native_blocks(
    environment: &TypeEnvironment,
    template: &[(ObjectReference, Vec<(&str, FieldValue)>)],
    unknown_type: bool,
) {
    let mut allocations = 0;
    let objects = template.to_vec();
    fsv_failing_allocator::begin_counting();
    let control = ObjectClosure::new_with_funding(environment, objects, &[], &mut |request| {
        if matches!(request, ObjectClosureRequest::Reserve { .. }) {
            allocations += 1;
        }
        Ok::<_, core::convert::Infallible>(())
    });
    let physical = fsv_failing_allocator::end_counting();
    assert_eq!(
        physical, allocations,
        "every physical block needs prior caller funding, including the last one"
    );
    assert!(allocations > 0);
    if unknown_type {
        assert!(matches!(
            control,
            Err(ObjectClosureFundingRefusal::Invalid(_))
        ));
    } else {
        assert!(control.is_ok());
    }
    for successful in 0..allocations {
        let objects = template.to_vec();
        let mut last_request = None;
        fsv_failing_allocator::arm(successful);
        let result = ObjectClosure::new_with_funding(environment, objects, &[], &mut |request| {
            if let ObjectClosureRequest::Reserve { bytes } = request {
                last_request = Some(bytes);
            }
            Ok::<_, core::convert::Infallible>(())
        });
        let denied = fsv_failing_allocator::disarm();
        assert_eq!(
            denied, last_request,
            "the admitted byte request equals the actual native block"
        );
        let Err(ObjectClosureFundingRefusal::Allocation { request }) = result else {
            panic!("native allocator denial must retain its typed allocation cause");
        };
        if request.unit() == StorageUnit::Bytes {
            assert_eq!(Some(request.amount()), denied);
        }
    }
    for denied_at in 0..allocations {
        let objects = template.to_vec();
        let mut requested = 0;
        fsv_failing_allocator::begin_counting();
        let result = ObjectClosure::new_with_funding(environment, objects, &[], &mut |request| {
            if let ObjectClosureRequest::Reserve { bytes } = request {
                let index = requested;
                requested += 1;
                if index == denied_at {
                    return Err(Stop { index, bytes });
                }
            }
            Ok(())
        });
        let physical = fsv_failing_allocator::end_counting();
        assert!(
            matches!(result, Err(ObjectClosureFundingRefusal::Caller(Stop { index, .. })) if index == denied_at)
        );
        assert_eq!(
            requested,
            denied_at + 1,
            "no later block is requested after caller denial"
        );
        assert_eq!(
            physical, denied_at,
            "the denied or any later block must not allocate"
        );
    }
}

#[trace("FR-106-AC-16", "FR-106-AC-17")]
#[test]
fn ordinary_scalar_nested_map_and_type_link_blocks_are_funded_before_allocation() {
    let environment = types(ValueType::Integer);
    assert_native_blocks(
        &environment,
        &input(false, Value::Integer(1_i64.into())),
        false,
    );

    let leaf_type = MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap();
    let inner = from_admitted_map(
        leaf_type.clone(),
        vec![
            (Value::Integer(10_i64.into()), Value::Integer(2_i64.into())),
            (Value::Integer(9_i64.into()), Value::Integer(3_i64.into())),
        ],
    )
    .unwrap();
    let map_type = MapType::new(ValueType::Integer, ValueType::map(leaf_type), None).unwrap();
    let nested = from_admitted_map(
        map_type.clone(),
        vec![
            (Value::Integer(10_i64.into()), inner.clone()),
            (Value::Integer(9_i64.into()), inner),
        ],
    )
    .unwrap();
    assert_native_blocks(
        &types(ValueType::map(map_type)),
        &input(false, nested),
        false,
    );

    let inside = OptionValue::present(ValueType::Integer, Value::Integer(1_i64.into())).unwrap();
    let expected = ValueType::option(ValueType::Integer);
    let nested = OptionValue::present(expected.clone(), inside).unwrap();
    assert_native_blocks(
        &types(ValueType::option(expected)),
        &input(false, nested),
        false,
    );
}

#[trace("FR-106-AC-16", "FR-106-AC-17")]
#[test]
fn native_refusal_copy_blocks_retain_the_actual_denied_request() {
    assert_native_blocks(
        &types(ValueType::Integer),
        &input(true, Value::Integer(1_i64.into())),
        true,
    );
}
