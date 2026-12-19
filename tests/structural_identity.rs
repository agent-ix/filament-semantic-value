// SPDX-License-Identifier: AGPL-3.0-or-later
//! Discriminating structural identity controls for FR-128.

mod common;
#[path = "common/environment.rs"]
mod environment;

use std::collections::BTreeMap;

use filament_exact::{IllTypedCause, ValueType, VariantId};
use filament_semantic_value::declaration::{
    CompositeDeclaration, CompositeShape, DeclarationCause, EnvironmentError, EnvironmentFailure,
    FieldDeclaration, ObjectTypeDeclaration,
};
use filament_semantic_value::enumeration::{EnumDeclaration, EnumMemberIndex};
use filament_semantic_value::semantic_node::{InvalidSemanticGraph, SemanticGraphCause};
use filament_semantic_value::unit::{
    DimensionNode, NominalDeclaration, UnitGraph, UnitGraphError, UnitNode,
};
use ix_trace_rs::trace;

fn root(dimension: filament_exact::NodeKey) -> UnitNode {
    UnitNode::checked(
        dimension,
        None,
        environment::int_rational(1),
        environment::int_rational(0),
        NominalDeclaration::default(),
    )
    .expect("root fixture is canonical")
}

/// Package, path and ordinal each participate in all structural node lookups.
#[trace("FR-128-AC-1")]
#[test]
fn node_components_separate_dimension_unit_composite_and_enum_lookups() {
    let admitted = common::node_parts("P", "same", 1);
    let unit = common::node_parts("P", "unit", 1);
    let dimensions = BTreeMap::from([(
        admitted.clone(),
        DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
    )]);
    let units = BTreeMap::from([(unit.clone(), root(admitted.clone()))]);
    let (bounds, storage) = (environment::bounds(), environment::storage());
    let graph = UnitGraph::from_checked_nodes(&dimensions, &units, &bounds, &storage).unwrap();
    let types = environment::environment(
        [CompositeDeclaration::new(
            admitted.clone(),
            "Record",
            CompositeShape::Record(vec![]),
        )],
        [],
    );
    let enum_type = EnumDeclaration::new(
        admitted.clone(),
        false,
        vec!["Case".into()],
        &bounds,
        &storage,
    )
    .unwrap()
    .unwrap();
    let mut enum_index = EnumMemberIndex::default();
    enum_index
        .record(
            enum_type
                .member("Case", unit.clone(), &bounds, &storage)
                .unwrap()
                .unwrap(),
            &bounds,
            &storage,
        )
        .unwrap();

    assert!(graph.dimension(admitted.clone()).is_some());
    assert!(graph.unit(unit.clone()).is_some());
    assert!(types
        .composite(&admitted, &bounds, &storage)
        .unwrap()
        .is_some());
    assert!(enum_index
        .resolve(
            &VariantId::construct(admitted.clone(), "Case".into(), &bounds, &storage).unwrap(),
            &bounds,
            &storage
        )
        .unwrap()
        .is_some());

    for foreign in [
        common::node_parts("Other", "same", 1),
        common::node_parts("P", "other", 1),
        common::node_parts("P", "same", 2),
    ] {
        assert!(graph.dimension(foreign.clone()).is_none());
        assert!(types
            .composite(&foreign, &bounds, &storage)
            .unwrap()
            .is_none());
        assert!(enum_index
            .resolve(
                &VariantId::construct(foreign.clone(), "Case".into(), &bounds, &storage).unwrap(),
                &bounds,
                &storage
            )
            .unwrap()
            .is_none());
        assert_eq!(
            graph.declared_unit_id(foreign.clone()).unwrap_err().key,
            foreign
        );
    }
    for foreign in [
        common::node_parts("Other", "unit", 1),
        common::node_parts("P", "other", 1),
        common::node_parts("P", "unit", 2),
    ] {
        assert!(graph.unit(foreign).is_none());
    }
}

/// Root ownership, owner chain and original declaration are separate keys.
#[trace("FR-128-AC-2")]
#[test]
fn effective_components_separate_object_and_reference_checks() {
    let admitted = common::effective_parts("P", "Type", None);
    let foreign = [
        common::effective_parts("Other", "Type", None),
        common::effective_parts("P", "Other", None),
        common::effective_parts(
            "P",
            "Type",
            Some(common::effective_parts("P", "Owner", None)),
        ),
    ];
    let types = environment::environment(
        [],
        [ObjectTypeDeclaration::new(admitted.clone(), "Type", vec![])],
    );
    assert!(types.object_type(admitted.clone()).is_some());
    for key in foreign {
        assert!(types.object_type(key.clone()).is_none());
        assert!(!types
            .conforms(&key, &admitted, &common::bounds(), &common::storage())
            .unwrap());
        assert!(!types
            .conforms(&admitted, &key, &common::bounds(), &common::storage())
            .unwrap());
        let refusal = environment::try_environment(
            [CompositeDeclaration::new(
                common::node_parts("P", "record", 1),
                "Record",
                CompositeShape::Record(vec![FieldDeclaration::new(
                    "ref",
                    ValueType::Reference(key.clone()),
                    filament_exact::Presence::Required,
                )]),
            )],
            [ObjectTypeDeclaration::new(admitted.clone(), "Type", vec![])],
        );
        assert!(
            matches!(
                refusal,
                Err(EnvironmentError::Failure(EnvironmentFailure::Refused(ref invalid)))
                    if invalid.cause == DeclarationCause::Type(IllTypedCause::TypeMismatch)
            ),
            "{refusal:?}"
        );
    }
}

/// A near-matching key cannot replace the first absent dimension or target.
#[trace("FR-128-AC-5")]
#[test]
fn missing_references_refuse_before_partial_identity_selection() {
    let dimension = common::node_parts("P", "dimension", 1);
    let root_key = common::node_parts("P", "root", 1);
    let missing_dimension = common::node_parts("Other", "dimension", 1);
    let missing_target = common::node_parts("P", "root", 2);
    let dimensions = BTreeMap::from([(
        dimension.clone(),
        DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
    )]);
    let missing_dimension_unit = BTreeMap::from([(
        root_key.clone(),
        UnitNode::checked(
            missing_dimension.clone(),
            Some(missing_target.clone()),
            environment::int_rational(1),
            environment::int_rational(0),
            NominalDeclaration::default(),
        )
        .unwrap(),
    )]);
    // Both references are absent. The dimension check must still refuse first.
    assert_eq!(
        UnitGraph::from_checked_nodes(
            &dimensions,
            &missing_dimension_unit,
            &environment::bounds(),
            &environment::storage()
        ),
        Err(UnitGraphError::Invalid(InvalidSemanticGraph {
            cause: SemanticGraphCause::UnknownDimension,
        }))
    );

    let present_root = root(dimension.clone());
    let pointed = UnitNode::checked(
        dimension,
        Some(missing_target),
        environment::int_rational(1),
        environment::int_rational(0),
        NominalDeclaration::default(),
    )
    .unwrap();
    let units = BTreeMap::from([
        (root_key, present_root),
        (common::node_parts("P", "child", 1), pointed),
    ]);
    assert_eq!(
        UnitGraph::from_checked_nodes(
            &dimensions,
            &units,
            &environment::bounds(),
            &environment::storage()
        ),
        Err(UnitGraphError::Invalid(InvalidSemanticGraph {
            cause: SemanticGraphCause::UnknownTarget,
        }))
    );
}
