// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounds, storage and unit-graph fixtures shared by the quantity tests.
#![allow(
    dead_code,
    reason = "each quantity test uses a subset of the shared fixtures"
)]

use std::collections::BTreeMap;

use filament_exact::{
    Bounds, Cancel, Integer, NodeKey, Rational, StorageBudget, StorageClass, UnitId, ValueLimits,
};
use filament_semantic_value::quantity::{QuantityUnit, UnitTable};
use filament_semantic_value::unit::{
    CompoundUnit, CompoundUnitError, DimensionEquivalenceError, DimensionEquivalenceRefusal,
    DimensionNode, UnitGraph, UnitGraphError, UnitNode,
};

/// Limits generous enough that no ordinary fixture reaches one.
pub fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 1024,
        decimal_digits: 1024,
        scale_expansion: 1024,
        text_input_bytes: 1024,
        text_scalars: 1024,
        normalized_scalars: 1024,
        unit_edges: 1 << 24,
        value_occurrences: 1 << 24,
    }
}

pub fn bounds() -> Bounds {
    Bounds::new(limits(), Cancel::new())
}

pub fn bounds_with(limits: ValueLimits) -> Bounds {
    Bounds::new(limits, Cancel::new())
}

pub fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 1 << 30)
}

/// `numerator / denominator`, reduced.
pub fn rational_of(numerator: Integer, denominator: Integer) -> Result<Rational, ()> {
    Rational::from_parts(&numerator, &denominator, &bounds(), &storage()).map_err(|_| ())
}

pub fn graph_from(
    dimensions: &BTreeMap<NodeKey, DimensionNode>,
    units: &BTreeMap<NodeKey, UnitNode>,
) -> Result<UnitGraph, UnitGraphError> {
    UnitGraph::from_checked_nodes(dimensions, units, &bounds(), &storage())
}

pub fn table_of(graph: &UnitGraph) -> UnitTable {
    UnitTable::declared(graph, &bounds(), &storage()).expect("the fixture fits its storage")
}

pub fn declared_id(key: NodeKey) -> UnitId {
    UnitId::Declared(key)
}

/// Graph and table operations under the shared generous bounds.
pub trait Fixture {
    fn compound(&self, terms: &[(NodeKey, Integer)]) -> Result<CompoundUnit, CompoundUnitError>;
    fn project(
        &self,
        rows: &[(NodeKey, NodeKey, Rational)],
    ) -> Result<UnitGraph, DimensionEquivalenceRefusal>;
}

impl Fixture for UnitGraph {
    fn compound(&self, terms: &[(NodeKey, Integer)]) -> Result<CompoundUnit, CompoundUnitError> {
        self.compound_unit(terms, &bounds(), &storage())
    }

    fn project(
        &self,
        rows: &[(NodeKey, NodeKey, Rational)],
    ) -> Result<UnitGraph, DimensionEquivalenceRefusal> {
        match self.with_dimension_equivalences(rows, &bounds(), &storage()) {
            Ok(graph) => Ok(graph),
            Err(DimensionEquivalenceError::Refused(refusal)) => Err(refusal),
            Err(DimensionEquivalenceError::Stopped(stop)) => {
                panic!("the fixture projection stopped: {stop:?}")
            }
        }
    }
}

pub trait TableFixture {
    fn admit(&mut self, unit: QuantityUnit) -> UnitId;
}

impl TableFixture for UnitTable {
    fn admit(&mut self, unit: QuantityUnit) -> UnitId {
        self.insert(unit, &bounds(), &storage())
            .expect("the fixture fits its storage")
            .expect("the fixture unit has an identity")
    }
}

use filament_exact::{ComparisonOperator, IllTyped, Outcome, Quantity};
use filament_semantic_value::quantity::{
    self, Conversion, HandoffRefusal, IdentifiedUnit, QuantityOperation, QuantityRefusal,
    QuantityTarget, UnitOperation, UnitQuantity,
};
use filament_semantic_value::semantic_node::IDENTITY_LIMITS;

pub fn convert_quantity(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
) -> Result<Outcome<Conversion>, IllTyped> {
    quantity::convert_quantity(source, unit, target, &bounds(), &storage())
}

pub fn compare_quantity(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
) -> Result<Outcome<bool>, IllTyped> {
    quantity::compare_quantity(operator, left, right, &bounds(), &storage())
}

/// The completed quantity and its identified unit; a stop is a test failure.
pub fn evaluate_quantity_unit(
    operation: QuantityOperation<'_>,
) -> Result<(Outcome<Quantity>, IdentifiedUnit), QuantityRefusal> {
    match quantity::evaluate_quantity_unit(operation, IDENTITY_LIMITS, &bounds(), &storage())? {
        Outcome::Completed((quantity, unit)) => Ok((Outcome::Completed(quantity), unit)),
        Outcome::Stopped(stop) => panic!("the fixture operation stopped: {stop:?}"),
    }
}

pub fn result_unit(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
) -> Result<QuantityUnit, IllTyped> {
    quantity::result_unit(operation, left, right, &bounds(), &storage())
        .expect("the fixture fits its bounds")
}

pub trait ConversionFixture {
    fn handoff(&self) -> Result<(Quantity, IdentifiedUnit), HandoffRefusal>;
}

impl ConversionFixture for Conversion {
    fn handoff(&self) -> Result<(Quantity, IdentifiedUnit), HandoffRefusal> {
        self.identified_quantity(IDENTITY_LIMITS, &bounds(), &storage())
            .expect("the fixture fits its bounds")
    }
}

pub trait UnitFixture {
    fn unit_id(&self) -> UnitId;
}

impl UnitFixture for QuantityUnit {
    fn unit_id(&self) -> UnitId {
        self.id(IDENTITY_LIMITS, &bounds(), &storage())
            .expect("the fixture fits its bounds")
            .expect("the fixture unit has an identity")
    }
}

impl UnitFixture for CompoundUnit {
    fn unit_id(&self) -> UnitId {
        self.id(IDENTITY_LIMITS, &bounds(), &storage())
            .expect("the fixture fits its bounds")
            .expect("the fixture unit has an identity")
    }
}

pub fn form(scope: &mut quantity::UnitScope<'_>, unit: IdentifiedUnit) -> UnitId {
    scope
        .form(unit, &bounds(), &storage())
        .expect("the fixture fits its storage")
}

/// The inclusive integer interval `[lower, upper]`.
pub fn interval(lower: Integer, upper: Integer) -> filament_exact::IntegerInterval {
    filament_exact::IntegerInterval::construct(lower, upper, &bounds(), &storage())
        .expect("the fixture interval is ordered and fits its bounds")
}

/// `Decimal[lower, upper; min_scale, max_scale; rounding]`.
pub fn decimal(
    lower: Integer,
    upper: Integer,
    min_scale: u64,
    max_scale: u64,
    rounding: filament_exact::RoundingMode,
) -> filament_exact::DecimalType {
    filament_exact::DecimalType::from_bounds(
        lower,
        upper,
        min_scale,
        max_scale,
        rounding,
        &bounds(),
        &storage(),
    )
    .expect("the fixture type fits its bounds")
    .expect("the fixture decimal type is well formed")
}

/// The identity of `unit` under the default identity limits, both layers.
pub fn unit_identity(
    unit: &QuantityUnit,
) -> Result<
    Result<UnitId, filament_semantic_value::semantic_node::IdentityRefusal>,
    filament_exact::Stop,
> {
    unit.id(IDENTITY_LIMITS, &bounds(), &storage())
}
