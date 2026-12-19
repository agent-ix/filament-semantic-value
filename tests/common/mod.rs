// SPDX-License-Identifier: AGPL-3.0-or-later
//! One structural identity fixture shared by unit and integration tests.
#![allow(
    dead_code,
    reason = "each integration test uses a subset of shared identity fixtures"
)]

use std::{format, string::String, vec, vec::Vec};

use filament_exact::{
    EffectiveId, NodeKey, OriginalDeclarationKey, PathSegment, UniverseId, VariantId,
};

fn fixture_node(package: &str, path: Vec<PathSegment>, ordinal: u64) -> NodeKey {
    NodeKey::construct(package.into(), path, ordinal, &bounds(), &storage())
        .expect("fixture node components are valid")
}

pub fn node(n: u64) -> NodeKey {
    fixture_node("fsv-test", vec![PathSegment::Text(format!("{n:020}"))], 0)
}

pub fn node_parts(package: &str, path: &str, ordinal: u64) -> NodeKey {
    fixture_node(package, vec![PathSegment::Text(path.into())], ordinal)
}

fn fixture_effective(owner: Option<EffectiveId>, package: &str, original: String) -> EffectiveId {
    let (bounds, storage) = (bounds(), storage());
    let original = OriginalDeclarationKey::construct(package.into(), original, &bounds, &storage)
        .expect("fixture declaration key is valid");
    EffectiveId::construct(owner.as_ref(), original, &bounds, &storage)
        .expect("fixture effective identity is valid")
}

pub fn effective(n: u64) -> EffectiveId {
    fixture_effective(None, "fsv-test", format!("Type{n:03}"))
}

pub fn effective_parts(package: &str, original: &str, owner: Option<EffectiveId>) -> EffectiveId {
    fixture_effective(owner, package, original.into())
}

pub fn universe(n: u64) -> UniverseId {
    UniverseId::construct(node(n), &bounds(), &storage()).expect("fixture universe is valid")
}

pub fn variant(n: u64) -> VariantId {
    VariantId::construct(node(n), "Case".into(), &bounds(), &storage())
        .expect("fixture case is nonempty")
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

/// Value limits no fixture reaches.
pub fn limits() -> filament_exact::ValueLimits {
    filament_exact::ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}

/// Unlimited bounds over a fresh, untripped cancellation handle.
pub fn bounds() -> filament_exact::Bounds {
    filament_exact::Bounds::new(limits(), filament_exact::Cancel::new())
}

/// Unlimited bounds sharing `cancel`, so a test can trip it mid-operation.
pub fn bounds_with(cancel: &filament_exact::Cancel) -> filament_exact::Bounds {
    filament_exact::Bounds::new(limits(), cancel.clone())
}

/// A workspace storage budget of `bound` live bytes.
pub fn storage_of(bound: u64) -> filament_exact::StorageBudget {
    filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, bound)
}

/// A storage budget no fixture exhausts.
pub fn storage() -> filament_exact::StorageBudget {
    storage_of(u64::MAX)
}

/// A native String value under unlimited bounds.
pub fn string(text: &str) -> filament_exact::Value {
    filament_exact::Value::string(text, &bounds(), &storage()).expect("fixture string admits")
}

/// `Option<payload>` type descriptor under unlimited bounds.
pub fn option(payload: filament_exact::ValueType) -> filament_exact::ValueType {
    filament_exact::ValueType::option(payload, &bounds(), &storage()).expect("fixture option type")
}

/// Collection type descriptor under unlimited bounds.
pub fn collection(collection: filament_exact::CollectionType) -> filament_exact::ValueType {
    filament_exact::ValueType::collection(collection, &bounds(), &storage())
        .expect("fixture collection type")
}

/// Map type descriptor under unlimited bounds.
pub fn map(map: filament_exact::MapType) -> filament_exact::ValueType {
    filament_exact::ValueType::map(map, &bounds(), &storage()).expect("fixture map type")
}

/// Bounded quantity type descriptor under unlimited bounds.
pub fn bounded_quantity(bounded: filament_exact::BoundedQuantityType) -> filament_exact::ValueType {
    filament_exact::ValueType::bounded_quantity(bounded, &bounds(), &storage())
        .expect("fixture bounded quantity type")
}

/// Carried quantity type descriptor under unlimited bounds.
pub fn carried_quantity(carried: filament_exact::CarriedQuantityType) -> filament_exact::ValueType {
    filament_exact::ValueType::carried_quantity(carried, &bounds(), &storage())
        .expect("fixture carried quantity type")
}

/// A lexical identifier under unlimited bounds.
pub fn identifier(text: &str) -> filament_exact::Identifier {
    filament_exact::Identifier::construct(text.into(), &bounds(), &storage())
        .expect("fixture identifier")
}

/// An object identity under unlimited bounds.
pub fn object_id(text: &str) -> filament_exact::ObjectId {
    filament_exact::ObjectId::construct(text.into(), &bounds(), &storage())
        .expect("fixture object identity")
}

/// A full object reference under unlimited bounds.
pub fn object_reference(
    universe: filament_exact::UniverseId,
    object_type: filament_exact::EffectiveId,
    object: filament_exact::ObjectId,
) -> filament_exact::ObjectReference {
    filament_exact::ObjectReference::construct(universe, object_type, object, &bounds(), &storage())
        .expect("fixture object reference")
}
