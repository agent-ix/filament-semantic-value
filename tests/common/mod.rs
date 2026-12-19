// SPDX-License-Identifier: AGPL-3.0-or-later
//! One structural identity fixture shared by unit and integration tests.
#![allow(
    dead_code,
    reason = "each integration test uses a subset of shared identity fixtures"
)]

use std::{format, string::String, vec, vec::Vec};

use filament_exact::accounting_v2::{EventDescriptor, EventKind, EventLocus, SelectedAccount};
use filament_exact::{
    EffectiveId, NodeKey, OriginalDeclarationKey, PathSegment, UniverseId, VariantId,
};

pub fn construction_event(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition { route: 0, ordinal },
    }
}

pub fn construction_account(work_units: u64, result_units: u64) -> SelectedAccount {
    account(work_units, result_units, 0)
}

pub fn account(work_units: u64, result_units: u64, projection_bytes: u64) -> SelectedAccount {
    SelectedAccount::new(
        filament_exact::ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units,
            result_units,
            projection_bytes,
        },
        construction_event(0),
    )
    .expect("valid construction fixture account")
}

#[allow(
    clippy::disallowed_methods,
    reason = "the single shared test fixture supplies structural identities; FSV production carries them"
)]
fn fixture_node(package: &str, path: Vec<PathSegment>, ordinal: u64) -> NodeKey {
    NodeKey::new(package, path, ordinal).expect("fixture node components are valid")
}

pub fn node(n: u64) -> NodeKey {
    fixture_node("fsv-test", vec![PathSegment::Text(format!("{n:020}"))], 0)
}

pub fn node_parts(package: &str, path: &str, ordinal: u64) -> NodeKey {
    fixture_node(package, vec![PathSegment::Text(path.into())], ordinal)
}

#[allow(
    clippy::disallowed_methods,
    reason = "test fixtures supply structural identities; FSV production never constructs them"
)]
fn fixture_effective(owner: Option<EffectiveId>, package: &str, original: String) -> EffectiveId {
    EffectiveId::new(owner, OriginalDeclarationKey::new(package, original))
}

pub fn effective(n: u64) -> EffectiveId {
    fixture_effective(None, "fsv-test", format!("Type{n:03}"))
}

pub fn effective_parts(package: &str, original: &str, owner: Option<EffectiveId>) -> EffectiveId {
    fixture_effective(owner, package, original.into())
}

pub fn universe(n: u64) -> UniverseId {
    UniverseId::new(node(n))
}

pub fn variant(n: u64) -> VariantId {
    VariantId::new(node(n), "Case").expect("fixture case is nonempty")
}

pub fn nested_node() -> NodeKey {
    let inner = fixture_node("P", vec![PathSegment::Text("inner".into())], 1);
    fixture_node(
        "P",
        vec![PathSegment::Node(inner), PathSegment::Text("outer".into())],
        2,
    )
}

pub fn effective_child(owner: EffectiveId, n: u64) -> EffectiveId {
    fixture_effective(Some(owner), "fsv-test", format!("Member{n:03}"))
}

/// A node of `package` whose path is `text` and then the node `child`.
pub fn node_over(package: &str, text: &str, child: NodeKey, ordinal: u64) -> NodeKey {
    fixture_node(
        package,
        vec![PathSegment::Text(text.into()), PathSegment::Node(child)],
        ordinal,
    )
}
