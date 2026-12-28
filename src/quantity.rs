// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-142 quantities: exact arithmetic under normalized dimensions and
//! explicit affine conversion through the canonical root. Every operation runs
//! under the caller's [`Bounds`] and [`StorageBudget`]: each rational event
//! checks its operands and reduced result against the integer-bit limit, and a
//! unit path is checked against the unit-edge limit once before any event.

use crate::declaration::OrderedIndex;
use crate::scratch::Scratch;
use alloc::boxed::Box;
#[cfg(test)]
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::semantic_node::{IdentityRefusal, IDENTITY_LIMITS};
use crate::unit::{CompoundUnit, Dimension, NominalUnitNode, Unit, UnitEdge, UnitGraph};
use filament_canonical::Limits;
use filament_exact::Undefined;
use filament_exact::{
    evaluate_decimal, evaluate_integer_arithmetic, Decimal, DecimalLoss, DecimalOperation,
    DecimalResult, DecimalType, InexactTarget, Integer, IntegerArithmetic, IntegerInterval,
    LimitKind, Quantity, RationalDomain, RoundingMode, UnitId,
};
use filament_exact::{
    evaluate_rational_arithmetic, Bounds, Needed, Rational, RationalArithmetic, SemanticStop, Stop,
    StorageBudget,
};
use filament_exact::{ComparisonOperator, IllTyped, IllTypedCause, Outcome, QuantityCarrier};
use ix_trace_rs::implements;

/// The unit of a quantity: an admitted declared unit or a compound unit
/// produced by multiplication, division or power.
#[derive(Debug, Eq, Hash, PartialEq)]
pub enum QuantityUnit {
    /// An admitted declared unit.
    Declared(Box<Unit>),
    /// An evaluator-owned `filament.value.compound-unit/v1` unit over canonical
    /// roots.
    Compound(CompoundUnit),
}

impl QuantityUnit {
    /// Copy this unit under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy(&Scratch::new(bounds, storage))
    }

    /// Copy this unit under the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        scratch.poll()?;
        match self {
            Self::Declared(unit) => scratch.boxed(unit.copy(scratch)?).map(Self::Declared),
            Self::Compound(unit) => unit.copy(scratch).map(Self::Compound),
        }
    }

    /// Whether `other` is this unit, observing the caller's cancellation.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same(&self, other: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        scratch.poll()?;
        match (self, other) {
            (Self::Declared(a), Self::Declared(b)) => a.same(b, scratch),
            (Self::Compound(a), Self::Compound(b)) => a.same(b, scratch),
            (Self::Declared(_), Self::Compound(_)) | (Self::Compound(_), Self::Declared(_)) => {
                Ok(false)
            }
        }
    }

    /// The kernel [`UnitId`] a quantity in this unit carries: the declared
    /// unit's node key or the compound unit's ordered root terms, identified
    /// under `limits`.
    ///
    /// # Errors
    ///
    /// The outer error is the kernel stop. The inner [`IdentityRefusal`] is a
    /// compound unit's bounded structural encoding refusing, as
    /// [`crate::unit::compound_unit_id`].
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn id(
        &self,
        limits: Limits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
        self.identify(limits, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn identify(
        &self,
        limits: Limits,
        scratch: &Scratch<'_>,
    ) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
        scratch.poll()?;
        match self {
            Self::Declared(unit) => Ok(Ok(unit.id())),
            Self::Compound(unit) => unit.identify(limits, scratch),
        }
    }

    /// The normalized dimension map.
    pub fn dimension(&self) -> &Dimension {
        match self {
            Self::Declared(unit) => unit.dimension(),
            Self::Compound(unit) => unit.dimension(),
        }
    }

    /// Whether an operation requiring equal dimensions admits `self` and
    /// `other`: their normalized base-dimension maps are equal.
    pub fn has_dimension_of(&self, other: &Self) -> bool {
        self.dimension() == other.dimension()
    }

    /// Whether direct conversion from `self` into `target` is admitted. Two
    /// declared units need one dimension node or an explicitly admitted
    /// conversion class. Equal maps alone (torque and energy) are not enough;
    /// a compound side compares normalized base-dimension maps.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn converts_to(
        &self,
        target: &Self,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        self.converts_with(target, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    fn converts_with(&self, target: &Self, scratch: &Scratch<'_>) -> Result<bool, Stop> {
        scratch.poll()?;
        match (self, target) {
            (Self::Declared(source), Self::Declared(target)) => Ok(scratch
                .compare(source.dimension_node_ref(), target.dimension_node_ref())?
                .is_eq()
                || scratch
                    .compare(source.conversion_class(), target.conversion_class())?
                    .is_eq()),
            _ => self.dimension().same(target.dimension(), scratch),
        }
    }

    fn is_affine(&self) -> bool {
        matches!(self, Self::Declared(unit) if unit.is_affine())
    }

    /// Edges from this unit to its canonical root, in source-to-root order.
    fn path(&self) -> &[UnitEdge] {
        match self {
            Self::Declared(unit) => unit.path(),
            Self::Compound(_) => &[],
        }
    }

    /// A declared operand's canonical-root value in the compound of its
    /// base-class roots (FR-134 behavior 3): one without a derived class root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn in_compound(&self, value: Rational, scratch: &Scratch<'_>) -> Result<Rational, Stop> {
        match self {
            Self::Declared(unit) => rational_event(
                RationalArithmetic::Multiply(&value, unit.coherence()),
                scratch,
            ),
            Self::Compound(_) => Ok(value),
        }
    }

    /// The compound unit of this unit's canonical root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn canonical_compound(&self, scratch: &Scratch<'_>) -> Result<CompoundUnit, Stop> {
        scratch.poll()?;
        match self {
            Self::Declared(unit) => CompoundUnit::of_root(unit, scratch),
            Self::Compound(unit) => unit.copy(scratch),
        }
    }
}

/// A [`QuantityUnit`] with its kernel [`UnitId`], computed once. A compound
/// unit's id is checked against the structural encoding bound once, then
/// passed along without repeating the check.
#[derive(Debug, Eq, PartialEq)]
pub struct IdentifiedUnit {
    id: UnitId,
    unit: QuantityUnit,
}

impl IdentifiedUnit {
    /// `unit` with its id, identified under `limits`.
    ///
    /// # Errors
    ///
    /// As [`QuantityUnit::id`].
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn new(
        unit: QuantityUnit,
        limits: Limits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<Self, IdentityRefusal>, Stop> {
        Self::identified(unit, limits, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn identified(
        unit: QuantityUnit,
        limits: Limits,
        scratch: &Scratch<'_>,
    ) -> Result<Result<Self, IdentityRefusal>, Stop> {
        Ok(unit.identify(limits, scratch)?.map(|id| Self { id, unit }))
    }

    /// Copy this identified unit under the caller's bounds and storage
    /// budget. The id is kept as computed; it is not identified again.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    /// Copy every unit of `units` under one lease, so the bytes live at once
    /// are the sum of the copies and the result vector.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds or storage budget; no copied byte
    /// stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy_all(
        units: &[Self],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<Self>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let mut copied = scratch.vector(units.len())?;
        for unit in units {
            let unit = unit.copy_in(&scratch)?;
            scratch.push(&mut copied, unit)?;
        }
        Ok(copied)
    }

    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            id: scratch.unit_id(&self.id)?,
            unit: self.unit.copy(scratch)?,
        })
    }

    /// The unit's kernel id.
    pub fn id(&self) -> UnitId {
        self.id.clone()
    }

    /// The unit.
    pub fn unit(&self) -> &QuantityUnit {
        &self.unit
    }
}

/// The unit graph over kernel [`UnitId`]s: each id's [`QuantityUnit`]. A
/// kernel [`Quantity`] carries only its unit's id, so every QSpec FR-142 operation
/// reads its operands through a table (the unit graph stays in
/// this crate). A table read from an admitted graph also holds each
/// admitted dimension's and unit's nominal preimage bytes, which lowering
/// builds their nodes from (FSL FR-094).
#[derive(Default, Eq, PartialEq)]
pub struct UnitTable {
    units: OrderedIndex<UnitId, QuantityUnit>,
    /// Each admitted dimension and unit node as lowering builds it, by its
    /// structural key.
    nominal: OrderedIndex<filament_exact::NodeKey, NominalUnitNode>,
}

impl fmt::Debug for UnitTable {
    #[implements("FR-137-AC-6")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UnitTable")
            .field("units", &self.units.debug_as_map())
            .field("nominal", &self.nominal.debug_as_map())
            .finish()
    }
}

impl UnitTable {
    /// Every admitted unit of `graph`, by its declared-arm id, with every
    /// admitted dimension's and unit's nominal preimage, copied under the
    /// caller's bounds.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds.
    #[implements("FR-137-AC-6")]
    pub fn declared(
        graph: &UnitGraph,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let mut table = Self::default();
        for unit in graph.units() {
            let copied = QuantityUnit::Declared(scratch.boxed(unit.copy(&scratch)?)?);
            table.insert_held(scratch.unit_id(&unit.id())?, copied, &scratch)?;
        }
        for node in graph.nominal_nodes() {
            scratch.insert(
                &mut table.nominal,
                scratch.node(&node.key)?,
                node.copy(&scratch)?,
            )?;
        }
        Ok(table)
    }

    /// Copy this table, every unit and nominal node, under the caller's
    /// bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        let mut table = Self::default();
        for (id, unit) in self.units.iter() {
            table.insert_held(scratch.unit_id(id)?, unit.copy(scratch)?, scratch)?;
        }
        for (key, node) in self.nominal.iter() {
            scratch.insert(&mut table.nominal, scratch.node(key)?, node.copy(scratch)?)?;
        }
        Ok(table)
    }

    /// Move every unit and nominal node of `other` into this table under
    /// the scratch's reservation and cancellation. An entry both tables
    /// hold stays once when equal; the inner `Err` is a pair that differs,
    /// and the table is then partly merged.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn merge_in(
        &mut self,
        other: Self,
        scratch: &Scratch<'_>,
    ) -> Result<Result<(), ()>, Stop> {
        for (id, unit) in other.units {
            match scratch.get(&self.units, &id)? {
                Some(held) if *held == unit => {}
                Some(_) => return Ok(Err(())),
                None => self.insert_held(id, unit, scratch)?,
            }
        }
        for (key, node) in other.nominal {
            match scratch.get(&self.nominal, &key)? {
                Some(held) if *held == node => {}
                Some(_) => return Ok(Err(())),
                None => {
                    scratch.insert(&mut self.nominal, key, node)?;
                }
            }
        }
        Ok(Ok(()))
    }

    /// Record `unit` under its id and return the id, identified under
    /// [`IDENTITY_LIMITS`].
    ///
    /// # Errors
    ///
    /// As [`QuantityUnit::id`]; the table is left unchanged.
    pub fn insert(
        &mut self,
        unit: QuantityUnit,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<UnitId, IdentityRefusal>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        match IdentifiedUnit::identified(unit, IDENTITY_LIMITS, &scratch)? {
            Ok(unit) => self.insert_identified(unit, &scratch).map(Ok),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    /// Record `unit` under `id`, the id another table already holds it by.
    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_held(
        &mut self,
        id: UnitId,
        unit: QuantityUnit,
        scratch: &Scratch<'_>,
    ) -> Result<(), Stop> {
        self.units.insert_controlled(
            id,
            unit,
            &mut |_| scratch.poll(),
            &mut |left, right| scratch.compare(left, right),
            |entries| scratch.reserve(entries, 1),
            crate::declaration::ExistingEntry::Keep,
        )?;
        Ok(())
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_materialized<X: From<Stop>>(
        &mut self,
        id: &UnitId,
        scratch: &Scratch<'_>,
        build: impl FnOnce() -> Result<QuantityUnit, X>,
    ) -> Result<(), X> {
        self.units.insert_candidate(
            id,
            &mut |_| scratch.poll().map_err(X::from),
            &mut |left, right| scratch.compare(left, *right).map_err(X::from),
            |entries| scratch.reserve(entries, 1).map_err(X::from),
            |id| {
                let id = scratch.unit_id(id)?;
                Ok((id, build()?))
            },
            crate::declaration::ExistingEntry::Keep,
        )?;
        Ok(())
    }

    /// Move every unit of `other` into this table under the id it already
    /// has, keeping this table's entry where both hold an id.
    #[implements("FR-137-AC-6")]
    pub fn append(&mut self, other: Self) {
        for (id, unit) in other.units {
            self.units.insert_if_absent(id, unit);
        }
        for (key, node) in other.nominal {
            self.nominal.insert_if_absent(key, node);
        }
    }

    /// Record a unit whose id is already computed and return the id.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn insert_identified(
        &mut self,
        identified: IdentifiedUnit,
        scratch: &Scratch<'_>,
    ) -> Result<UnitId, Stop> {
        let IdentifiedUnit { id, unit } = identified;
        let copied = scratch.unit_id(&id)?;
        self.insert_held(copied, unit, scratch)?;
        Ok(id)
    }

    /// The unit with this id.
    pub fn get(&self, id: UnitId) -> Option<&QuantityUnit> {
        self.units.get(&id)
    }

    /// The admitted dimension or unit node named by the structural key
    /// `id`, as lowering builds it (FSL FR-094).
    pub fn nominal_node(&self, id: &filament_exact::NodeKey) -> Option<&NominalUnitNode> {
        self.nominal.get(id)
    }

    /// Every unit id in this table, ascending.
    pub fn ids(&self) -> impl Iterator<Item = UnitId> + '_ {
        self.units.keys().cloned()
    }

    /// `quantity` with its unit resolved, or `None` when this table has no
    /// unit with the quantity's id.
    pub fn resolve<'a>(&'a self, quantity: &'a Quantity) -> Option<UnitQuantity<'a>> {
        self.get(quantity.unit().clone())
            .map(|unit| UnitQuantity { quantity, unit })
    }
}

impl IntoIterator for UnitTable {
    type Item = QuantityUnit;
    type IntoIter = core::iter::Map<
        alloc::vec::IntoIter<(UnitId, QuantityUnit)>,
        fn((UnitId, QuantityUnit)) -> QuantityUnit,
    >;

    #[implements("FR-137-AC-6")]
    fn into_iter(self) -> Self::IntoIter {
        self.units.into_iter().map(|(_, unit)| unit)
    }
}

/// One stage's units: the package's [`UnitTable`], then every compound unit
/// the stage itself formed. Checking forms each static product and quotient
/// unit; evaluation forms each computed one, so a later operation can read a
/// compound operand the package never declared.
#[derive(Debug)]
pub struct UnitScope<'a> {
    package: &'a UnitTable,
    formed: UnitTable,
}

impl<'a> UnitScope<'a> {
    /// A scope over `package` with no stage-formed units yet.
    pub fn new(package: &'a UnitTable) -> Self {
        Self {
            package,
            formed: UnitTable::default(),
        }
    }

    /// Seed this scope from genuinely borrowed, already identified units.
    /// Each row is copied under the caller's bounds before the ordinary
    /// formation algorithm runs. The scope is returned only after every row
    /// succeeds; a refused seed cannot publish a partially seeded scope.
    ///
    /// # Errors
    /// The kernel stop of the caller's bounds. Borrowed rows and the package
    /// table remain unchanged.
    #[implements("FR-138-AC-1", "FR-138-AC-2")]
    pub fn seed<'u>(
        mut self,
        units: impl IntoIterator<Item = &'u IdentifiedUnit>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        let scratch = Scratch::new(bounds, storage);
        for unit in units {
            scratch.poll()?;
            let copied = IdentifiedUnit {
                id: scratch.unit_id(&unit.id)?,
                unit: unit.unit.copy(&scratch)?,
            };
            self.form_with(copied, &scratch)?;
        }
        Ok(self)
    }

    /// The unit with this id: the package's, then a stage-formed one.
    pub fn get(&self, id: UnitId) -> Option<&QuantityUnit> {
        self.package.get(id.clone()).or_else(|| self.formed.get(id))
    }

    /// Record a unit this stage formed and return its id. An existing package
    /// or formed entry wins; no failed request publishes a table mutation.
    ///
    /// # Errors
    /// The kernel stop of the caller's bounds.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn form(
        &mut self,
        unit: IdentifiedUnit,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<UnitId, Stop> {
        self.form_with(unit, &Scratch::new(bounds, storage))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn form_with(&mut self, unit: IdentifiedUnit, scratch: &Scratch<'_>) -> Result<UnitId, Stop> {
        let id = scratch.unit_id(&unit.id)?;
        if self.package.get(id.clone()).is_none() {
            self.formed.insert_identified(unit, scratch)?;
        }
        Ok(id)
    }

    /// Every unit this stage formed. FSL FR-094: the check stage keeps them
    /// until lowering has keyed each compound unit's type node.
    pub fn into_formed(self) -> UnitTable {
        self.formed
    }

    /// `quantity` read against the package's units, then this stage's
    /// formed ones; `None` when neither table holds its unit.
    pub fn resolve<'q>(&'q self, quantity: &'q Quantity) -> Option<UnitQuantity<'q>> {
        self.package
            .resolve(quantity)
            .or_else(|| self.formed.resolve(quantity))
    }
}

/// A kernel [`Quantity`] read against the unit graph: its magnitude and its
/// unit. Built only by resolving the quantity's own [`UnitId`]
/// ([`UnitTable::resolve`]), so the unit is always the quantity's.
#[derive(Clone, Copy, Debug)]
pub struct UnitQuantity<'a> {
    quantity: &'a Quantity,
    unit: &'a QuantityUnit,
}

impl<'a> UnitQuantity<'a> {
    /// The kernel quantity.
    pub fn quantity(&self) -> &'a Quantity {
        self.quantity
    }

    /// The resolved unit.
    pub fn unit(&self) -> &'a QuantityUnit {
        self.unit
    }

    fn value(&self) -> &'a Rational {
        self.quantity.magnitude()
    }
}

/// A quantity operation over resolved operands.
#[derive(Clone, Copy, Debug)]
pub enum QuantityOperation<'a> {
    /// `-a` in the operand's unit.
    Negate(UnitQuantity<'a>),
    /// `a + b` in one common unit.
    Add(UnitQuantity<'a>, UnitQuantity<'a>),
    /// `a - b` in one common unit.
    Subtract(UnitQuantity<'a>, UnitQuantity<'a>),
    /// `a * b` under the canonical compound unit.
    Multiply(UnitQuantity<'a>, UnitQuantity<'a>),
    /// `a / b` under the canonical compound unit.
    Divide(UnitQuantity<'a>, UnitQuantity<'a>),
    /// `a ^ n` for a mathematical integer `n`.
    Power(UnitQuantity<'a>, &'a Integer),
    /// `a * k` for an exact factor `k`, in the operand's own unit (FR-142).
    /// An affine operand is ill-typed, as for every affine arithmetic.
    Scale(UnitQuantity<'a>, QuantityFactor<'a>),
    /// `a / k` for an exact factor `k`, in the operand's own unit; a zero `k`
    /// is `Undefined(DivisionByZero)` before any admission. An affine operand
    /// is ill-typed, as for every affine arithmetic.
    ScaleDiv(UnitQuantity<'a>, QuantityFactor<'a>),
}

/// The exact factor of a scale operation.
#[derive(Clone, Copy, Debug)]
pub enum QuantityFactor<'a> {
    /// An integer factor.
    Integer(&'a Integer),
    /// A rational factor.
    Rational(&'a Rational),
}

impl QuantityFactor<'_> {
    fn is_zero(self) -> bool {
        match self {
            Self::Integer(value) => value.is_zero(),
            Self::Rational(value) => value.is_zero(),
        }
    }
}

/// The value representation of an explicit conversion target.
#[derive(Debug, Eq, PartialEq)]
pub enum QuantityTarget {
    /// An unbounded exact rational; conversion reports no loss.
    Exact,
    /// An QSpec FR-140 decimal type with its rounding and membership.
    Decimal(DecimalType),
    /// An integer domain, placed as a decimal target of scale zero under
    /// `rounding` and then admitted by integer-domain membership.
    Integer {
        /// The inclusive integer domain.
        domain: IntegerInterval,
        /// The rounding spelling of the scale-zero placement.
        rounding: RoundingMode,
    },
    /// A bounded exact Rational type. Conversion preserves the exact value
    /// and refuses when its reduced numerator or denominator is out of range.
    Rational(RationalDomain),
    /// A carried-quantity target whose carrier and rounding mode are part of
    /// its declared type. An inexact placement under `exact` is reported as
    /// `Refusal::InexactConversion`; non-exact modes retain their loss record.
    Carried(QuantityCarrier),
}

/// A converted value in its target representation.
#[derive(Debug, Eq, PartialEq)]
pub enum ConvertedValue {
    /// The exact converted rational.
    Exact(Rational),
    /// The QSpec FR-140 decimal result with any loss record.
    Decimal(DecimalResult),
    /// The integer admitted into the target domain, with the scale-zero
    /// placement that produced it.
    Integer {
        /// The integer-domain member.
        value: Integer,
        /// The placement; its loss record names any rounding step.
        placed: DecimalResult,
    },
}

impl ConvertedValue {
    /// The loss record when a rounding step occurred.
    pub fn loss(&self) -> Option<&DecimalLoss> {
        match self {
            Self::Exact(_) => None,
            Self::Decimal(result) => result.loss(),
            Self::Integer { placed, .. } => placed.loss(),
        }
    }
}

/// A completed explicit conversion with its provenance.
#[derive(Debug, Eq, PartialEq)]
pub struct Conversion {
    source: Quantity,
    canonical: Rational,
    value: ConvertedValue,
    unit: QuantityUnit,
}

impl Conversion {
    /// The original quantity.
    pub fn source(&self) -> &Quantity {
        &self.source
    }

    /// The exact value in the canonical root unit.
    pub fn canonical(&self) -> &Rational {
        &self.canonical
    }

    /// The converted value.
    pub fn value(&self) -> &ConvertedValue {
        &self.value
    }

    /// The target unit.
    pub fn unit(&self) -> &QuantityUnit {
        &self.unit
    }

    /// The converted value as a kernel [`Quantity`] in the target unit, with
    /// the target unit identified once under `limits`, for a later operation
    /// that reads the quantity through [`UnitScope::resolve`] after
    /// [`UnitScope::form`] records the unit.
    ///
    /// # Errors
    ///
    /// The outer error is the kernel stop of the caller's bounds. The inner
    /// [`HandoffRefusal::NotExact`] is a decimal or an integer value, which is
    /// a number in the target representation, not a quantity of the unit;
    /// [`HandoffRefusal::Identity`] is a target compound unit with no id, as
    /// [`QuantityUnit::id`].
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn identified_quantity(
        &self,
        limits: Limits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Result<(Quantity, IdentifiedUnit), HandoffRefusal>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        scratch.poll()?;
        let ConvertedValue::Exact(value) = &self.value else {
            return Ok(Err(HandoffRefusal::NotExact));
        };
        let unit = self.unit.copy(&scratch)?;
        let unit = match IdentifiedUnit::identified(unit, limits, &scratch)? {
            Ok(unit) => unit,
            Err(error) => return Ok(Err(HandoffRefusal::Identity(error))),
        };
        let value = value.checked_copy(bounds, storage)?;
        let id = scratch.unit_id(&unit.id)?;
        Ok(Ok((Quantity::new(value, id), unit)))
    }
}

/// Why [`Conversion::identified_quantity`] produced no quantity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HandoffRefusal {
    /// The conversion's value is a decimal or an integer, not an exact
    /// rational.
    #[error("the conversion's value is not an exact quantity")]
    NotExact,
    /// The target compound unit has no id.
    #[error(transparent)]
    Identity(#[from] IdentityRefusal),
}

/// The completed `(quantity, unit)` of an operation with its once-identified
/// unit, or the operation's type/identity refusal.
pub type QuantityUnitEvaluation = Result<Outcome<(Quantity, IdentifiedUnit)>, QuantityRefusal>;

/// Why [`evaluate_quantity`] produced no outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum QuantityRefusal {
    /// The operation is ill-typed and consumed nothing.
    #[error(transparent)]
    IllTyped(#[from] IllTyped),
    /// The result's compound unit has no id (FSL FR-259 Behavior 4).
    #[error(transparent)]
    Identity(#[from] IdentityRefusal),
}

/// Evaluate a quantity operation under the caller's bounds. The result
/// carries the id of its unit: the operand's unit for negation and scaling,
/// the operands' identical unit for `+` and `-`, otherwise the canonical
/// compound unit. Incompatible dimensions, affine-unit arithmetic and distinct
/// units are ill-typed and consume nothing. A stop of the bounds, whenever it
/// occurs, is the outcome's [`Stop`].
///
/// # Errors
///
/// [`QuantityRefusal::IllTyped`] for an ill-typed operation, and
/// [`QuantityRefusal::Identity`] when the result's compound unit has no id
/// under the identity byte limit.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn evaluate_quantity(
    operation: QuantityOperation<'_>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Outcome<Quantity>, QuantityRefusal> {
    evaluate_quantity_unit(operation, IDENTITY_LIMITS, bounds, storage).map(|outcome| match outcome
    {
        Outcome::Completed((quantity, _)) => Outcome::Completed(quantity),
        Outcome::Stopped(stop) => Outcome::Stopped(stop),
    })
}

/// [`evaluate_quantity`] with the result's unit and its id, formed once at
/// type time and carried by the result quantity's id, for a caller that
/// records it ([`UnitScope::form`]). `limits` bounds the identity encoding.
///
/// # Errors
///
/// As [`evaluate_quantity`].
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn evaluate_quantity_unit(
    operation: QuantityOperation<'_>,
    limits: Limits,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> QuantityUnitEvaluation {
    let scratch = Scratch::new(bounds, storage);
    let unit = match type_check(operation, &scratch) {
        Ok(Ok(unit)) => unit,
        Ok(Err(error)) => return Err(QuantityRefusal::IllTyped(error)),
        Err(stop) => return Ok(Outcome::Stopped(stop)),
    };
    let unit = match IdentifiedUnit::identified(unit, limits, &scratch) {
        Ok(Ok(unit)) => unit,
        Ok(Err(error)) => return Err(QuantityRefusal::Identity(error)),
        Err(stop) => return Ok(Outcome::Stopped(stop)),
    };
    Ok(
        match scratch
            .unit_id(&unit.id)
            .and_then(|id| evaluate(operation, id, &scratch))
        {
            Ok(quantity) => Outcome::Completed((quantity, unit)),
            Err(stop) => Outcome::Stopped(stop),
        },
    )
}

/// Explicitly convert `source` into `unit` with the `target` representation.
/// Incompatible dimensions are ill-typed and consume nothing.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn convert_quantity(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Outcome<Conversion>, IllTyped> {
    let scratch = Scratch::new(bounds, storage);
    match source.unit.converts_with(unit, &scratch) {
        Ok(true) => {}
        Ok(false) => return Err(ill_typed(IllTypedCause::IncompatibleDimensions)),
        Err(stop) => return Ok(Outcome::Stopped(stop)),
    }
    Ok(match convert_with(source, unit, target, &scratch) {
        Ok(conversion) => Outcome::Completed(conversion),
        Err(stop) => Outcome::Stopped(stop),
    })
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn convert_with(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    scratch: &Scratch<'_>,
) -> Result<Conversion, Stop> {
    let target = match target {
        QuantityTarget::Exact => Target::Exact,
        QuantityTarget::Decimal(decimal) => Target::Decimal {
            decimal,
            inexact_conversion: false,
        },
        QuantityTarget::Integer { domain, rounding } => Target::Integer {
            domain,
            rounding: *rounding,
            inexact_conversion: false,
        },
        QuantityTarget::Rational(domain) => Target::Rational(domain),
        QuantityTarget::Carried(carrier) => match carrier {
            QuantityCarrier::Decimal(decimal) => Target::Decimal {
                decimal,
                inexact_conversion: true,
            },
            QuantityCarrier::Integer { domain, rounding } => Target::Integer {
                domain,
                rounding: *rounding,
                inexact_conversion: true,
            },
            QuantityCarrier::Rational(domain) => Target::Rational(domain),
        },
    };
    convert(source, unit, &target, scratch)
}

/// Compare two quantities of the identical unit under the caller's bounds by
/// their exact values mapped to the canonical root, so affine units and
/// negative composed scales compare by root value. Operands of different
/// dimensions or units are ill-typed and consume nothing.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
pub fn compare_quantity(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Outcome<bool>, IllTyped> {
    let scratch = Scratch::new(bounds, storage);
    match check_comparable_with(left.unit, right.unit, &scratch) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(error),
        Err(stop) => return Ok(Outcome::Stopped(stop)),
    }
    Ok(match compare(left, right, &scratch) {
        Ok(ordering) => Outcome::Completed(operator.holds(ordering)),
        Err(stop) => Outcome::Stopped(stop),
    })
}

fn ill_typed(cause: IllTypedCause) -> IllTyped {
    IllTyped { cause }
}

/// One exact rational event under the caller's bounds. The kernel admits both
/// operands and the reduced result against the integer-bit limit and one value
/// occurrence; a zero divisor is `Undefined(DivisionByZero)`.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
pub(crate) fn rational_event(
    operation: RationalArithmetic<'_>,
    scratch: &Scratch<'_>,
) -> Result<Rational, Stop> {
    match evaluate_rational_arithmetic(operation, None, scratch.bounds(), scratch.storage()) {
        Outcome::Completed(value) => Ok(value),
        Outcome::Stopped(stop) => Err(stop),
    }
}

/// The direction an edge is traversed.
#[derive(Clone, Copy)]
enum Direction {
    /// `scale × v + offset`: multiply then add.
    Forward,
    /// `(v - offset) / scale`: subtract then divide.
    Reverse,
}

/// Check the edge count of one whole operation, numbered across every root
/// path it traverses, against the unit-edge limit once, before any rational
/// event; `needed` is the exact count.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn check_edges(count: usize, scratch: &Scratch<'_>) -> Result<(), Stop> {
    scratch.poll()?;
    let bound = scratch.bounds().limits().unit_edges;
    let count = u64::try_from(count).unwrap_or(u64::MAX);
    if count > bound {
        return Err(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            bound,
            needed: Needed::Exact(count),
        });
    }
    Ok(())
}

/// The sum of two edge counts, or the unrepresentable-size stop at the
/// caller's configured edge bound.
fn edge_total(left: usize, right: usize, scratch: &Scratch<'_>) -> Result<usize, Stop> {
    left.checked_add(right).ok_or(Stop::ValueLimit {
        limit: LimitKind::UnitEdges,
        bound: scratch.bounds().limits().unit_edges,
        needed: Needed::Unrepresentable,
    })
}

/// Forward edges from a unit to its canonical root.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
fn to_root(
    unit: &QuantityUnit,
) -> impl ExactSizeIterator<Item = (&UnitEdge, Direction)> + DoubleEndedIterator {
    unit.path().iter().map(|edge| (edge, Direction::Forward))
}

/// The type-time refusals of an operation, in cause order: incompatible
/// dimensions, affine-unit arithmetic, distinct units; otherwise its result
/// unit. Scale division checks the factor before copying that unit.
#[implements("FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn type_check(
    operation: QuantityOperation<'_>,
    scratch: &Scratch<'_>,
) -> Result<Result<QuantityUnit, IllTyped>, Stop> {
    let (unit_operation, a, b) = match operation {
        QuantityOperation::Negate(operand)
        | QuantityOperation::Scale(operand, _)
        | QuantityOperation::ScaleDiv(operand, _) => {
            scratch.poll()?;
            if operand.unit.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            check_undefined(operation)?;
            return operand.unit.copy(scratch).map(Ok);
        }
        QuantityOperation::Add(a, b) => (UnitOperation::Add, a, b),
        QuantityOperation::Subtract(a, b) => (UnitOperation::Subtract, a, b),
        QuantityOperation::Multiply(a, b) => (UnitOperation::Multiply, a, b),
        QuantityOperation::Divide(a, b) => (UnitOperation::Divide, a, b),
        QuantityOperation::Power(a, exponent) => {
            scratch.poll()?;
            if a.unit.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            return a
                .unit
                .canonical_compound(scratch)?
                .power(exponent, scratch)
                .map(QuantityUnit::Compound)
                .map(Ok);
        }
    };
    result_unit_with(unit_operation, a.unit, b.unit, scratch)
}

/// A binary quantity operation, before its operand values exist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnitOperation {
    /// `a + b`.
    Add,
    /// `a - b`.
    Subtract,
    /// `a * b`.
    Multiply,
    /// `a / b`.
    Divide,
}

/// The static result unit of `left op right`, or its type-time refusal in
/// cause order: incompatible dimensions, affine-unit arithmetic, distinct
/// units. Addition and subtraction keep the identical unit; multiplication
/// and division form the canonical compound unit.
///
/// # Errors
/// The outer error is the kernel stop of the caller's bounds; the inner error
/// is the type-time cause.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn result_unit(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Result<QuantityUnit, IllTyped>, Stop> {
    result_unit_with(operation, left, right, &Scratch::new(bounds, storage))
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
fn result_unit_with(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
    scratch: &Scratch<'_>,
) -> Result<Result<QuantityUnit, IllTyped>, Stop> {
    match operation {
        UnitOperation::Add | UnitOperation::Subtract => {
            if !left.dimension().same(right.dimension(), scratch)? {
                return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
            }
            if left.is_affine() || right.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            if !left.same(right, scratch)? {
                return Ok(Err(ill_typed(IllTypedCause::DistinctUnits)));
            }
            left.copy(scratch).map(Ok)
        }
        UnitOperation::Multiply | UnitOperation::Divide => {
            if left.is_affine() || right.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            let left = left.canonical_compound(scratch)?;
            let right = right.canonical_compound(scratch)?;
            let result = if operation == UnitOperation::Multiply {
                left.multiply(&right, scratch)?
            } else {
                left.divide(&right, scratch)?
            };
            Ok(Ok(QuantityUnit::Compound(result)))
        }
    }
}

/// Whether quantities in `left` and `right` may be compared: equal dimensions,
/// then the identical unit.
///
/// # Errors
/// The outer error is the kernel stop of the caller's bounds; the inner error
/// is the type-time cause.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn check_comparable(
    left: &QuantityUnit,
    right: &QuantityUnit,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Result<(), IllTyped>, Stop> {
    check_comparable_with(left, right, &Scratch::new(bounds, storage))
}

#[implements("FR-137-AC-2", "FR-137-AC-5")]
fn check_comparable_with(
    left: &QuantityUnit,
    right: &QuantityUnit,
    scratch: &Scratch<'_>,
) -> Result<Result<(), IllTyped>, Stop> {
    if !left.dimension().same(right.dimension(), scratch)? {
        return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
    }
    if !left.same(right, scratch)? {
        return Ok(Err(ill_typed(IllTypedCause::DistinctUnits)));
    }
    Ok(Ok(()))
}

/// The runtime conditions that have no value, first match wins: a zero
/// divisor, then a zero base under a negative exponent. They are decided
/// before any operand is admitted.
fn check_undefined(operation: QuantityOperation<'_>) -> Result<(), Stop> {
    let undefined = match operation {
        QuantityOperation::Negate(_) => false,
        QuantityOperation::Divide(_, divisor) => divisor.value().is_zero(),
        QuantityOperation::ScaleDiv(_, factor) => factor.is_zero(),
        QuantityOperation::Power(base, exponent) => {
            base.value().is_zero() && exponent.is_negative()
        }
        QuantityOperation::Scale(..)
        | QuantityOperation::Add(..)
        | QuantityOperation::Subtract(..)
        | QuantityOperation::Multiply(..) => false,
    };
    if undefined {
        return Err(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero,
        )));
    }
    Ok(())
}

/// Evaluate a type-checked operation whose result unit has id `unit`.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn evaluate(
    operation: QuantityOperation<'_>,
    unit: UnitId,
    scratch: &Scratch<'_>,
) -> Result<Quantity, Stop> {
    scratch.poll()?;
    check_undefined(operation)?;
    let result = match operation {
        QuantityOperation::Negate(a) => Quantity::new(
            rational_event(RationalArithmetic::Negate(a.value()), scratch)?,
            unit,
        ),
        QuantityOperation::Add(a, b) => Quantity::new(
            rational_event(RationalArithmetic::Add(a.value(), b.value()), scratch)?,
            unit,
        ),
        QuantityOperation::Subtract(a, b) => Quantity::new(
            rational_event(RationalArithmetic::Subtract(a.value(), b.value()), scratch)?,
            unit,
        ),
        QuantityOperation::Scale(a, factor) | QuantityOperation::ScaleDiv(a, factor) => {
            let factor = match factor {
                QuantityFactor::Integer(value) => {
                    scratch.integer_rational(scratch.integer(value)?)?
                }
                QuantityFactor::Rational(value) => scratch.rational(value)?,
            };
            let value = if matches!(operation, QuantityOperation::Scale(..)) {
                rational_event(RationalArithmetic::Multiply(a.value(), &factor), scratch)?
            } else {
                rational_event(RationalArithmetic::Divide(a.value(), &factor), scratch)?
            };
            Quantity::new(value, unit)
        }
        QuantityOperation::Multiply(a, b) | QuantityOperation::Divide(a, b) => {
            let (left_edges, right_edges) = (to_root(a.unit), to_root(b.unit));
            check_edges(
                edge_total(left_edges.len(), right_edges.len(), scratch)?,
                scratch,
            )?;
            let left = events(a.value(), left_edges, scratch)?;
            let right = events(b.value(), right_edges, scratch)?;
            let left = a.unit.in_compound(left, scratch)?;
            let right = b.unit.in_compound(right, scratch)?;
            let value = if matches!(operation, QuantityOperation::Multiply(..)) {
                rational_event(RationalArithmetic::Multiply(&left, &right), scratch)?
            } else {
                rational_event(RationalArithmetic::Divide(&left, &right), scratch)?
            };
            Quantity::new(value, unit)
        }
        QuantityOperation::Power(a, exponent) => {
            let edges = to_root(a.unit);
            check_edges(edges.len(), scratch)?;
            let base = events(a.value(), edges, scratch)?;
            let base = a.unit.in_compound(base, scratch)?;
            Quantity::new(
                base.pow(exponent, scratch.bounds(), scratch.storage())?,
                unit,
            )
        }
    };
    Ok(result)
}

/// The two rational events of each edge, in traversal order. Every event
/// admits its operands and its reduced result, so each edge's output is
/// checked where it is produced.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn events<'a>(
    value: &Rational,
    edges: impl IntoIterator<Item = (&'a UnitEdge, Direction)>,
    scratch: &Scratch<'_>,
) -> Result<Rational, Stop> {
    let mut current = value.checked_copy(scratch.bounds(), scratch.storage())?;
    for (edge, direction) in edges {
        scratch.poll()?;
        current = match direction {
            Direction::Forward => {
                let scaled = rational_event(
                    RationalArithmetic::Multiply(&current, edge.scale()),
                    scratch,
                )?;
                rational_event(RationalArithmetic::Add(&scaled, edge.offset()), scratch)?
            }
            Direction::Reverse => {
                let shifted = rational_event(
                    RationalArithmetic::Subtract(&current, edge.offset()),
                    scratch,
                )?;
                rational_event(RationalArithmetic::Divide(&shifted, edge.scale()), scratch)?
            }
        };
    }
    Ok(current)
}

/// A conversion target resolved at type-check time.
enum Target<'a> {
    Exact,
    Decimal {
        decimal: &'a DecimalType,
        inexact_conversion: bool,
    },
    Integer {
        domain: &'a IntegerInterval,
        rounding: RoundingMode,
        inexact_conversion: bool,
    },
    Rational(&'a RationalDomain),
}

/// `source → root → target` in full, with no shortcut and no operation event.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
fn convert(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &Target<'_>,
    scratch: &Scratch<'_>,
) -> Result<Conversion, Stop> {
    scratch.poll()?;
    let source_edges = to_root(source.unit);
    let target_edges = unit
        .path()
        .iter()
        .rev()
        .map(|edge| (edge, Direction::Reverse));
    check_edges(
        edge_total(source_edges.len(), target_edges.len(), scratch)?,
        scratch,
    )?;
    let canonical = events(source.value(), source_edges, scratch)?;
    let canonical = match (source.unit, unit) {
        (QuantityUnit::Declared(_), QuantityUnit::Compound(_)) => {
            source.unit.in_compound(canonical, scratch)?
        }
        (QuantityUnit::Compound(_), QuantityUnit::Declared(target)) => rational_event(
            RationalArithmetic::Divide(&canonical, target.coherence()),
            scratch,
        )?,
        _ => canonical,
    };
    let exact = events(&canonical, target_edges, scratch)?;
    let value = match target {
        Target::Exact => ConvertedValue::Exact(exact),
        Target::Rational(domain) => ConvertedValue::Exact(place_rational(&exact, domain, scratch)?),
        Target::Decimal {
            decimal,
            inexact_conversion,
        } => ConvertedValue::Decimal(place_decimal(
            &exact,
            decimal,
            *inexact_conversion,
            scratch,
        )?),
        Target::Integer {
            domain,
            rounding,
            inexact_conversion,
        } => {
            let (value, placed) =
                place_integer(&exact, domain, *rounding, *inexact_conversion, scratch)?;
            ConvertedValue::Integer { value, placed }
        }
    };
    let source = Quantity::new(
        source
            .value()
            .checked_copy(scratch.bounds(), scratch.storage())?,
        source.quantity.unit().clone(),
    );
    let unit = unit.copy(scratch)?;
    Ok(Conversion {
        source,
        canonical,
        value,
        unit,
    })
}

/// The top-level equality and ordering schedule: both root paths, left then
/// right, with no operation event.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
fn compare(
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    scratch: &Scratch<'_>,
) -> Result<core::cmp::Ordering, Stop> {
    scratch.poll()?;
    let (left_edges, right_edges) = (to_root(left.unit), to_root(right.unit));
    check_edges(
        edge_total(left_edges.len(), right_edges.len(), scratch)?,
        scratch,
    )?;
    let left = events(left.value(), left_edges, scratch)?;
    let right = events(right.value(), right_edges, scratch)?;
    compare_rationals(&left, &right, scratch)
}

/// The order of two exact rationals under the caller's bounds.
fn compare_rationals(
    left: &Rational,
    right: &Rational,
    scratch: &Scratch<'_>,
) -> Result<core::cmp::Ordering, Stop> {
    use filament_exact::{order_numbers, OrderedOperands, OrderingOperator};
    let operands = OrderedOperands::Rationals(left, right);
    for (operator, ordering) in [
        (OrderingOperator::Less, core::cmp::Ordering::Less),
        (OrderingOperator::Greater, core::cmp::Ordering::Greater),
    ] {
        match order_numbers(operator, operands, scratch.bounds(), scratch.storage()) {
            Outcome::Completed(true) => return Ok(ordering),
            Outcome::Completed(false) => {}
            Outcome::Stopped(stop) => return Err(stop),
        }
    }
    Ok(core::cmp::Ordering::Equal)
}

/// `exact` admitted into the bounded rational `domain`, or the kernel's
/// out-of-domain refusal.
fn place_rational(
    exact: &Rational,
    domain: &RationalDomain,
    scratch: &Scratch<'_>,
) -> Result<Rational, Stop> {
    let one = scratch.constant_rational(1)?;
    match evaluate_rational_arithmetic(
        RationalArithmetic::Multiply(exact, &one),
        Some(domain),
        scratch.bounds(),
        scratch.storage(),
    ) {
        Outcome::Completed(value) => Ok(value),
        Outcome::Stopped(stop) => Err(stop),
    }
}

/// `exact` as the divide of its numerator by its denominator into `placement`:
/// the kernel's placement, rounding, membership and loss record. A strict
/// `exact` placement that would discard a digit is the kernel's
/// `InexactDecimal`, reported as `InexactConversion` for a carried target.
fn place_exact(
    exact: &Rational,
    placement: &DecimalType,
    integer_domain: Option<&IntegerInterval>,
    inexact_conversion: bool,
    scratch: &Scratch<'_>,
) -> Result<DecimalResult, Stop> {
    let (bounds, storage) = (scratch.bounds(), scratch.storage());
    let numerator = Decimal::from_coefficient(
        exact.numerator().checked_copy(bounds, storage)?,
        0,
        bounds,
        storage,
    )?;
    let denominator = Decimal::from_coefficient(
        exact.denominator().checked_copy(bounds, storage)?,
        0,
        bounds,
        storage,
    )?;
    match evaluate_decimal(
        DecimalOperation::Divide(&numerator, &denominator),
        placement,
        bounds,
        storage,
    ) {
        Outcome::Completed(result) => Ok(result),
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            filament_exact::Refusal::InexactDecimal { target },
        ))) => {
            let target = match integer_domain {
                Some(domain) => InexactTarget::integer(domain, bounds, storage)?,
                None => target,
            };
            let refusal = if inexact_conversion {
                filament_exact::Refusal::InexactConversion { target }
            } else {
                filament_exact::Refusal::InexactDecimal { target }
            };
            Err(Stop::Semantic(SemanticStop::Refused(refusal)))
        }
        Outcome::Stopped(stop) => Err(stop),
    }
}

/// `exact` placed at the decimal target's scale.
fn place_decimal(
    exact: &Rational,
    decimal: &DecimalType,
    inexact_conversion: bool,
    scratch: &Scratch<'_>,
) -> Result<DecimalResult, Stop> {
    place_exact(exact, decimal, None, inexact_conversion, scratch)
}

/// `exact` rounded to a scale-zero integer, then admitted into `domain`.
///
/// The placement type spans zero to the numerator, which bounds every rounded
/// quotient, so the domain refusal is the kernel's integer-domain refusal and
/// never a placement-range one.
fn place_integer(
    exact: &Rational,
    domain: &IntegerInterval,
    rounding: RoundingMode,
    inexact_conversion: bool,
    scratch: &Scratch<'_>,
) -> Result<(Integer, DecimalResult), Stop> {
    let (bounds, storage) = (scratch.bounds(), scratch.storage());
    let zero = scratch.constant_integer(0)?;
    let numerator = scratch.integer(exact.numerator())?;
    let (lower, upper) = if numerator.is_negative() {
        (numerator, zero)
    } else {
        (zero, numerator)
    };
    let placement = match DecimalType::from_bounds(lower, upper, 0, 0, rounding, bounds, storage)? {
        Ok(placement) => placement,
        Err(_) => {
            return Err(Stop::Semantic(SemanticStop::Refused(
                filament_exact::Refusal::CheckedInvariant {
                    cause: filament_exact::CheckedInvariantCause::ExpectedIntegerPlacement,
                },
            )))
        }
    };
    let placed = place_exact(exact, &placement, Some(domain), inexact_conversion, scratch)?;
    let coefficient = placed.value().representation().coefficient();
    let zero = scratch.constant_integer(0)?;
    match evaluate_integer_arithmetic(
        IntegerArithmetic::Add(coefficient, &zero),
        Some(domain),
        bounds,
        storage,
    ) {
        Outcome::Completed(value) => Ok((value, placed)),
        Outcome::Stopped(stop) => Err(stop),
    }
}

#[cfg(test)]
mod checked_invariant_tests {
    use super::*;
    use crate::unit::{DimensionNode, NominalDeclaration, UnitNode};
    use filament_exact::{Cancel, Refusal, StorageClass, ValueLimits};
    use ix_trace_rs::trace;

    fn limits() -> ValueLimits {
        ValueLimits {
            integer_bits: 1024,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 1024,
            text_scalars: 1024,
            normalized_scalars: 1024,
            unit_edges: 1024,
            value_occurrences: 1024,
        }
    }

    fn bounds() -> Bounds {
        Bounds::new(limits(), Cancel::new())
    }

    fn storage() -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, 1 << 30)
    }

    fn rat(numerator: i64, denominator: i64) -> Rational {
        Rational::from_parts(
            &Integer::from(numerator),
            &Integer::from(denominator),
            &bounds(),
            &storage(),
        )
        .unwrap()
    }

    fn id_of(unit: &QuantityUnit) -> UnitId {
        unit.id(IDENTITY_LIMITS, &bounds(), &storage())
            .unwrap()
            .unwrap()
    }

    fn compound(graph: &UnitGraph, terms: &[(filament_exact::NodeKey, Integer)]) -> CompoundUnit {
        graph.compound_unit(terms, &bounds(), &storage()).unwrap()
    }

    fn graph_of(
        dimensions: &alloc::collections::BTreeMap<filament_exact::NodeKey, DimensionNode>,
        units: &alloc::collections::BTreeMap<filament_exact::NodeKey, UnitNode>,
    ) -> UnitGraph {
        UnitGraph::from_checked_nodes(dimensions, units, &bounds(), &storage()).unwrap()
    }

    #[trace("FR-137-AC-2", "FR-137-AC-6")]
    #[test]
    fn native_unit_tables_keep_first_insert_order_and_exact_iterator_hints_without_output_allocation(
    ) {
        fn unit(key: filament_exact::NodeKey, dimension: Dimension) -> QuantityUnit {
            let (bounds, storage) = (bounds(), storage());
            let scratch = Scratch::new(&bounds, &storage);
            QuantityUnit::Declared(Box::new(
                Unit::from_admitted(
                    key.clone(),
                    key.clone(),
                    dimension,
                    key,
                    Vec::new(),
                    UnitEdge::identity(&scratch).unwrap(),
                    &scratch,
                )
                .unwrap(),
            ))
        }
        let dimension_of = |key: &filament_exact::NodeKey| {
            Dimension::from_admitted(vec![(key.clone(), Integer::one())])
        };
        let (bounds, storage) = (bounds(), storage());
        let first = crate::test_identity::node(1);
        let second = crate::test_identity::node(2);
        let third = crate::test_identity::node(3);
        let mut table = UnitTable::default();
        for key in [third.clone(), first.clone(), second.clone()] {
            table
                .insert(unit(key.clone(), dimension_of(&first)), &bounds, &storage)
                .unwrap()
                .unwrap();
        }
        table
            .insert(
                unit(first.clone(), Dimension::dimensionless()),
                &bounds,
                &storage,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            table
                .get(UnitId::Declared(first.clone()))
                .unwrap()
                .dimension(),
            &dimension_of(&first)
        );
        let mut incoming = UnitTable::default();
        incoming
            .insert(
                unit(first.clone(), Dimension::dimensionless()),
                &bounds,
                &storage,
            )
            .unwrap()
            .unwrap();
        table.append(incoming);
        assert_eq!(
            table
                .get(UnitId::Declared(first.clone()))
                .unwrap()
                .dimension(),
            &dimension_of(&first)
        );
        let expected = [first, second, third].map(UnitId::Declared);
        let measured = allocation_counter::measure(|| {
            let mut ids = table.ids();
            for (position, expected) in expected.iter().enumerate() {
                let remaining = 3 - position;
                assert_eq!(ids.size_hint(), (remaining, Some(remaining)));
                assert_eq!(ids.next().as_ref(), Some(expected));
            }
            assert_eq!(ids.size_hint(), (0, Some(0)));
            assert_eq!(ids.next(), None);
        });
        assert_eq!(measured.count_total, 0);
        let units: Vec<_> = table.into_iter().collect();
        for (unit, expected) in units.iter().zip(&expected) {
            assert_eq!(&id_of(unit), expected);
        }
    }

    /// QSL-1731 AC1 / FR-142: negating a unit-less quantity returns the exact
    /// opposite magnitude and preserves its dimensionless unit id.
    #[trace("QSL-1731-AC-1", "FR-142")]
    #[test]
    fn negate_preserves_dimensionless_unit_id() {
        let unit = QuantityUnit::Compound(compound(&UnitGraph::default(), &[]));
        let unit_id = id_of(&unit);
        let quantity = Quantity::new(rat(7, 9), unit_id.clone());
        let operand = UnitQuantity {
            quantity: &quantity,
            unit: &unit,
        };
        let outcome =
            evaluate_quantity(QuantityOperation::Negate(operand), &bounds(), &storage()).unwrap();
        let Outcome::Completed(result) = outcome else {
            panic!("dimensionless negation must complete exactly, got {outcome:?}");
        };
        assert_eq!(result.magnitude(), &rat(-7, 9));
        assert_eq!(result.unit(), &unit_id);
        assert!(unit.dimension().is_dimensionless());
    }

    fn dimension_node() -> DimensionNode {
        DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap()
    }

    fn root_unit(dimension: u64) -> UnitNode {
        UnitNode::checked(
            crate::test_identity::node(dimension),
            None,
            rat(1, 1),
            rat(0, 1),
            NominalDeclaration::default(),
        )
        .unwrap()
    }

    /// FR-142 and FR-146-AC-9: negation preserves an exact rational value's
    /// unit, including a composed unit, and negates positive, negative and
    /// zero magnitudes without a definedness or range refusal.
    #[trace("FR-142", "FR-146-AC-9")]
    #[test]
    fn negate_preserves_composed_unit_and_exactly_negates_each_sign() {
        let dimensions = alloc::collections::BTreeMap::from([
            (crate::test_identity::node(1), dimension_node()),
            (crate::test_identity::node(2), dimension_node()),
        ]);
        let units = alloc::collections::BTreeMap::from([
            (crate::test_identity::node(3), root_unit(1)),
            (crate::test_identity::node(4), root_unit(2)),
        ]);
        let graph = graph_of(&dimensions, &units);
        let compound = QuantityUnit::Compound(compound(
            &graph,
            &[
                (crate::test_identity::node(3), Integer::one()),
                (crate::test_identity::node(4), Integer::from(-2_i64)),
            ],
        ));
        let unit_id = id_of(&compound);
        let values = [
            (rat(3, 7), rat(-3, 7)),
            (rat(-5, 11), rat(5, 11)),
            (rat(0, 1), rat(0, 1)),
        ];
        for (magnitude, expected) in values {
            let quantity = Quantity::new(magnitude, unit_id.clone());
            let operand = UnitQuantity {
                quantity: &quantity,
                unit: &compound,
            };
            let outcome =
                evaluate_quantity(QuantityOperation::Negate(operand), &bounds(), &storage())
                    .unwrap();
            let Outcome::Completed(result) = outcome else {
                panic!("negation must complete exactly, got {outcome:?}");
            };
            assert_eq!(result.magnitude(), &expected);
            assert_eq!(result.unit(), &unit_id);
        }
    }

    fn affine_graph() -> UnitGraph {
        let dimensions =
            alloc::collections::BTreeMap::from([(crate::test_identity::node(1), dimension_node())]);
        let units = alloc::collections::BTreeMap::from([
            (crate::test_identity::node(2), root_unit(1)),
            (
                crate::test_identity::node(3),
                UnitNode::checked(
                    crate::test_identity::node(1),
                    Some(crate::test_identity::node(2)),
                    rat(2, 1),
                    rat(5, 1),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        graph_of(&dimensions, &units)
    }

    /// FR-142 and FR-146-AC-9: negating an affine point is a type-time
    /// refusal that consumes no storage.
    #[trace("FR-142", "FR-146-AC-9")]
    #[test]
    fn negate_refuses_affine_unit_without_consuming_storage() {
        let graph = affine_graph();
        let affine = QuantityUnit::Declared(Box::new(
            graph
                .unit(crate::test_identity::node(3))
                .unwrap()
                .copy(&Scratch::new(&bounds(), &storage()))
                .unwrap(),
        ));
        let quantity = Quantity::new(rat(12, 1), id_of(&affine));
        let operand = UnitQuantity {
            quantity: &quantity,
            unit: &affine,
        };
        let storage = storage();
        assert_eq!(
            evaluate_quantity(QuantityOperation::Negate(operand), &bounds(), &storage),
            Err(QuantityRefusal::IllTyped(ill_typed(
                IllTypedCause::AffineUnitArithmetic
            )))
        );
        assert_eq!(storage.live(), 0);
    }

    /// FR-497-AC-8: rational carried quantity conversion is exact and enforces
    /// both reduced numerator and denominator bounds.
    #[trace("FR-497-AC-8", "TC-1287")]
    #[test]
    fn rational_carried_quantity_conversion_preserves_exact_value_and_bounds() {
        let (bounds, storage) = (bounds(), storage());
        let scratch = Scratch::new(&bounds, &storage);
        let unit = QuantityUnit::Compound(compound(&UnitGraph::default(), &[]));
        let mut table = UnitTable::default();
        let unit_id = table
            .insert(unit.copy(&scratch).unwrap(), &bounds, &storage)
            .unwrap()
            .unwrap();
        let interval = |lower: i64, upper: i64| {
            IntegerInterval::construct(
                Integer::from(lower),
                Integer::from(upper),
                &bounds,
                &storage,
            )
            .unwrap()
        };
        let domain =
            RationalDomain::construct(interval(-3, 7), interval(1, 12), &bounds, &storage).unwrap();
        let value = Quantity::new(rat(1, 4), unit_id);
        let converted = convert(
            table.resolve(&value).unwrap(),
            &unit,
            &Target::Rational(&domain),
            &scratch,
        )
        .unwrap();
        assert!(matches!(&converted.value, ConvertedValue::Exact(v) if v == value.magnitude()));

        let out_of_range = Quantity::new(rat(8, 1), value.unit().clone());
        assert!(matches!(
            convert(
                table.resolve(&out_of_range).unwrap(),
                &unit,
                &Target::Rational(&domain),
                &scratch,
            ),
            Err(Stop::Semantic(SemanticStop::Refused(
                Refusal::RationalOutOfDomain { .. }
            )))
        ));
    }
}
