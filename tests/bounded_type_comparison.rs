// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded type comparison and union-member lookup: the invocation's `Bounds`
//! carries the cancellation handle, and a cancelled walk returns its own stop.

mod common;
#[path = "common/environment.rs"]
mod environment;

use filament_exact::{Bounds, Cancel, CancelCause, Stop, ValueType};
use filament_semantic_value::declaration::TypeEnvironment;
use ix_trace_rs::trace;

/// `Option` nested `depth` times around `Boolean`.
fn nested(depth: usize) -> ValueType {
    (0..depth).fold(ValueType::Boolean, |inner, _| common::option(inner))
}

fn tripped(cause: CancelCause) -> Bounds {
    let cancel = Cancel::new();
    cancel.cancel(cause);
    common::bounds_with(&cancel)
}

fn empty() -> TypeEnvironment {
    environment::environment([], [])
}

/// A deep comparison answers under live bounds and stops with the recorded
/// cause, never `false`, once the handle is tripped.
#[trace("FR-137-AC-5")]
#[test]
fn a_cancelled_deep_same_type_comparison_returns_its_stop() {
    let types = empty();
    let (left, right) = (nested(512), nested(512));
    assert_eq!(types.same_type(&left, &right, &common::bounds()), Ok(true));
    assert_eq!(
        types.same_type(&left, &nested(511), &common::bounds()),
        Ok(false)
    );
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        assert_eq!(
            types.same_type(&left, &right, &tripped(cause)),
            Err(Stop::Cancelled { cause })
        );
    }
}
