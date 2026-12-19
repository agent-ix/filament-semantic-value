// SPDX-License-Identifier: AGPL-3.0-or-later
//! Storage bounds on real type-environment admission boundaries: a denied
//! reservation names its size in bytes and the same call succeeds once the
//! reported bytes are allowed.

mod common;

use filament_exact::{
    Integer, Needed, NodeKey, PhysicalStop, Stop, StorageBudget, Value, ValueType,
};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, EnvironmentError, FieldDeclaration, TypeEnvironment,
    TypeEnvironmentLimits,
};
use ix_trace_rs::trace;

#[allow(
    clippy::disallowed_methods,
    reason = "the fixture supplies a checked declaration key without minting one in production"
)]
fn key() -> NodeKey {
    common::node(17)
}

fn declaration() -> CompositeDeclaration {
    CompositeDeclaration::new(
        key(),
        "Pair",
        CompositeShape::Record(vec![FieldDeclaration::new(
            "left",
            ValueType::Integer,
            filament_exact::Presence::Required,
        )]),
    )
}

fn admit(storage: &StorageBudget) -> Result<TypeEnvironment, EnvironmentError> {
    TypeEnvironment::bounded(
        [declaration()],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        storage,
    )
}

/// The bytes a workspace-limit stop reports, with the bound it was checked against.
fn denied_bytes(error: &EnvironmentError) -> (u64, u64) {
    match error {
        EnvironmentError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
            bound,
            requested: Needed::Exact(needed),
            ..
        })) => (*bound, *needed),
        other => panic!("expected a workspace limit stop, got {other:?}"),
    }
}

/// A bound of zero denies the first registry reservation; allowing the
/// reported bytes admits, and one byte less than the final need still stops.
#[trace("FR-108-AC-1", "QSL-1150")]
#[test]
fn constructor_storage_stop_reports_bytes_and_exact_fit_admits() {
    let mut bound = 0;
    let mut stops = 0;
    let admitted = loop {
        let storage = common::storage_of(bound);
        match admit(&storage) {
            Ok(environment) => {
                assert_eq!(storage.live(), 0, "a success leaves nothing leased");
                break environment;
            }
            Err(error) => {
                let (checked, needed) = denied_bytes(&error);
                assert_eq!(checked, bound);
                assert!(needed > bound, "the stop names a larger byte need");
                assert_eq!(storage.live(), 0, "a stop leaves nothing leased");
                bound = needed;
                stops += 1;
            }
        }
    };
    assert!(stops >= 1);
    assert_eq!(admitted.composites().count(), 1);
    let one_less = common::storage_of(bound - 1);
    let error = admit(&one_less).expect_err("one byte under the final need must stop");
    assert_eq!(denied_bytes(&error), (bound - 1, bound));
}

/// Membership reserves its worklist from the same budget; the denial is the
/// kernel stop in bytes, and the unchanged call then admits.
#[trace("FR-109-AC-5", "QSL-1150")]
#[test]
fn membership_storage_stop_reports_bytes_and_retry_admits() {
    let key = common::node(8);
    let environment = TypeEnvironment::bounded(
        [CompositeDeclaration::new(
            key.clone(),
            "Cell",
            CompositeShape::Tuple(vec![ValueType::Integer]),
        )],
        [],
        TypeEnvironmentLimits::default(),
        &common::bounds(),
        &common::storage(),
    )
    .expect("tuple environment admits");
    let expected = ValueType::Composite(key.clone());
    let value = environment
        .tuple(
            key,
            vec![Value::Integer(Integer::from(3_i64))],
            &common::bounds(),
            &common::storage(),
        )
        .expect("matching tuple");

    let mut bound = 0;
    loop {
        let storage = common::storage_of(bound);
        match environment.admits(&expected, &value, &common::bounds(), &storage) {
            Ok(admitted) => {
                assert!(admitted);
                break;
            }
            Err(error) => {
                let (checked, needed) = denied_bytes(&error);
                assert_eq!(checked, bound);
                assert!(needed > bound);
                assert_eq!(storage.live(), 0);
                bound = needed;
            }
        }
    }
}
