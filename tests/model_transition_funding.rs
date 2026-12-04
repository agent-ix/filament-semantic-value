// SPDX-License-Identifier: AGPL-3.0-or-later
//! The actual SV-owned output allocation block, distinct from logical copies.

use filament_canonical::Limits;
use filament_semantic_value::model_transition::{ModelTransition, TransitionFundingRefusal};
use filament_semantic_value::semantic_node::IdentityRefusal;
use ix_trace_rs::trace;

#[global_allocator]
static ALLOCATOR: fsv_failing_allocator::FailingAllocator = fsv_failing_allocator::FailingAllocator;

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
#[error("original caller declined {bytes} bytes after prefix {prefix}")]
struct Stop {
    bytes: usize,
    prefix: usize,
}

#[trace("FR-120-AC-19", "FR-120-AC-21", "FR-120-AC-23")]
#[test]
fn final_private_output_block_has_full_physical_permission_and_exact_native_failure() {
    let transition = ModelTransition::new("true".into(), None, vec![], Limits::new(128)).unwrap();
    let expected = br#"{"arguments":[],"operation":"true","receiver":null,"type":"transition"}"#;
    let mut requests = 0;
    let mut last_request = 0;
    fsv_failing_allocator::begin_counting();
    let result = transition.canonical_bytes_with_funding(Limits::new(4096), &mut |bytes| {
        requests += 1;
        last_request = bytes;
        Ok::<_, Stop>(())
    });
    let allocations = fsv_failing_allocator::end_counting();
    assert_eq!(result.unwrap(), expected);
    assert_eq!(
        allocations, requests,
        "each native block is admitted separately"
    );
    assert!(allocations > 1);

    let mut last_grant = 0;
    fsv_failing_allocator::arm(allocations - 1);
    let result = transition.canonical_bytes_with_funding(Limits::new(4096), &mut |bytes| {
        last_grant = bytes;
        Ok::<_, Stop>(())
    });
    let denied = fsv_failing_allocator::disarm().expect("the final physical block is reached");
    assert_eq!(last_grant, last_request);
    assert_eq!(
        denied, last_grant,
        "physical permission is the full new allocation, never the capacity delta"
    );
    assert_eq!(
        result,
        Err(TransitionFundingRefusal::Identity(
            IdentityRefusal::Allocation { requested: denied }
        ))
    );

    let mut consumed = 17;
    let mut last_declined = 0;
    fsv_failing_allocator::begin_counting();
    let result = transition.canonical_bytes_with_funding(Limits::new(4096), &mut |bytes| {
        if consumed == 17 + requests - 1 {
            last_declined = bytes;
            return Err(Stop {
                bytes,
                prefix: consumed,
            });
        }
        consumed += 1;
        Ok(())
    });
    let physical = fsv_failing_allocator::end_counting();
    assert_eq!(
        result,
        Err(TransitionFundingRefusal::Caller(Stop {
            bytes: last_request,
            prefix: 17 + requests - 1
        }))
    );
    assert_eq!(last_declined, last_request);
    assert_eq!(consumed, 17 + requests - 1);
    assert_eq!(
        physical,
        allocations - 1,
        "the denied block and all later actions do not allocate"
    );
}
