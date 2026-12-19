// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-142 quantities: exact arithmetic under normalized dimensions, explicit
//! affine conversion through the canonical root and the events of the
//! caller's sole v2 Cursor.

use crate::declaration::{CheckedAccounting, CheckedExactError, CheckedValueError, OrderedIndex};
use alloc::borrow::Cow;
use alloc::boxed::Box;
#[cfg(test)]
use alloc::vec;
#[cfg(test)]
use alloc::vec::Vec;
use core::fmt;

use crate::native_funding::{FundingFailure, NativeFunding};
use crate::semantic_node::{IdentityRefusal, IDENTITY_LIMITS};
use crate::stop::{outcome_from_stop, Stop};
use crate::unit::{identity_permitting, identity_result, IdentityFailure};
use crate::unit::{CompoundUnit, Dimension, NominalUnitNode, Unit, UnitEdge, UnitGraph};
use filament_canonical::Limits;
use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind, SizeIncrement};
use filament_exact::{
    BoundedInteger, Integer, IntegerInterval, LimitKind, Quantity, RationalDomain, UnitId,
};
use filament_exact::{ComparisonOperator, IllTyped, IllTypedCause};
use filament_exact::{DecimalLoss, DecimalResult, DecimalType, IntegerPlacement, RoundingMode};
use filament_exact::{InexactTarget, Outcome, QuantityCarrier, Refusal, Undefined};
use filament_exact::{Rational, RationalArithmetic};
use ix_trace_rs::implements;

/// The unit of a quantity: an admitted declared unit or a compound unit
/// produced by multiplication, division or power.
#[allow(
    clippy::derived_hash_with_manual_eq,
    reason = "manual equality shares caller-funded comparison without changing the derived field identity or hash"
)]
#[derive(Debug, Hash)]
pub enum QuantityUnit {
    /// An admitted declared unit.
    Declared(Box<Unit>),
    /// An evaluator-owned `filament.value.compound-unit/v1` unit over canonical
    /// roots.
    Compound(CompoundUnit),
}

impl Clone for QuantityUnit {
    #[implements("FR-137-AC-6")]
    fn clone(&self) -> Self {
        crate::native_funding::permitting(|funding| self.copy_native(funding))
    }
}

impl PartialEq for QuantityUnit {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        crate::native_funding::permitting(|funding| self.same_with_funding(other, funding))
    }
}
impl Eq for QuantityUnit {}

impl QuantityUnit {
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn copy_native<E>(
        &self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<Self, crate::native_funding::FundingFailure<E>> {
        funding.work(1)?;
        match self {
            Self::Declared(unit) => funding
                .boxed(unit.copy_native(funding)?)
                .map(Self::Declared),
            Self::Compound(unit) => unit.copy_native(funding).map(Self::Compound),
        }
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        funding.work(1)?;
        match (self, other) {
            (Self::Declared(a), Self::Declared(b)) => a.same_with_funding(b, funding),
            (Self::Compound(a), Self::Compound(b)) => a.same_with_funding(b, funding),
            (Self::Declared(_), Self::Compound(_)) | (Self::Compound(_), Self::Declared(_)) => {
                Ok(false)
            }
        }
    }

    /// The kernel [`UnitId`] a quantity in this unit carries: the declared
    /// unit's node key or the compound unit's ordered root terms.
    ///
    /// # Errors
    ///
    /// A compound unit's bounded structural encoding refuses as
    /// [`CompoundUnit::id`] does.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn id(&self) -> Result<UnitId, IdentityRefusal> {
        identity_permitting(|funding| self.id_native(IDENTITY_LIMITS, funding))
    }

    /// Identify this actual unit under the original caller's identity limit
    /// and native admission. The inner result preserves identity refusals.
    /// # Errors
    /// Returns the original caller denial or native capacity/allocation error.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn id_with_funding<E>(
        &self,
        limits: Limits,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<UnitId, IdentityRefusal>, filament_exact::ValueFundingError<E>> {
        identity_result(self.id_native(limits, &NativeFunding::new(before)))
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn id_native<E>(
        &self,
        limits: Limits,
        funding: &NativeFunding<'_, E>,
    ) -> Result<UnitId, IdentityFailure<E>> {
        funding.work(1)?;
        match self {
            Self::Declared(unit) => Ok(unit.id()),
            Self::Compound(unit) => unit.id_native(limits, funding),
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
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn converts_to(&self, target: &Self) -> bool {
        crate::native_funding::permitting(|funding| self.converts_to_native(target, funding))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    fn converts_to_native<E>(
        &self,
        target: &Self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<bool, crate::native_funding::FundingFailure<E>> {
        funding.work(1)?;
        match (self, target) {
            (Self::Declared(source), Self::Declared(target)) => Ok(funding
                .compare(source.dimension_node_ref(), target.dimension_node_ref())?
                .is_eq()
                || funding
                    .compare(source.conversion_class(), target.conversion_class())?
                    .is_eq()),
            _ => self
                .dimension()
                .same_with_funding(target.dimension(), funding),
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

    /// The compound unit of this unit's canonical root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn canonical_compound_native<E>(
        &self,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<CompoundUnit, crate::native_funding::FundingFailure<E>> {
        funding.work(1)?;
        match self {
            Self::Declared(unit) => CompoundUnit::of_root_native(unit, funding),
            Self::Compound(unit) => unit.copy_native(funding),
        }
    }
}

/// A [`QuantityUnit`] with its kernel [`UnitId`], computed once. A compound
/// unit's id is checked against the structural encoding bound once, then
/// passed along without repeating the check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentifiedUnit {
    id: UnitId,
    unit: QuantityUnit,
}

impl IdentifiedUnit {
    /// `unit` with its id.
    ///
    /// # Errors
    ///
    /// As [`QuantityUnit::id`].
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn new(unit: QuantityUnit) -> Result<Self, IdentityRefusal> {
        identity_permitting(|funding| Self::new_native(unit, IDENTITY_LIMITS, funding))
    }

    /// Carry one newly identified unit through the original native caller.
    /// The input unit is moved; its earlier formation is not charged again.
    /// # Errors
    /// The inner result preserves identity refusals; the outer error retains
    /// the first original caller or native storage failure.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn new_with_funding<E>(
        unit: QuantityUnit,
        limits: Limits,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Self, IdentityRefusal>, filament_exact::ValueFundingError<E>> {
        identity_result(Self::new_native(unit, limits, &NativeFunding::new(before)))
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn new_native<E>(
        unit: QuantityUnit,
        limits: Limits,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, IdentityFailure<E>> {
        Ok(Self {
            id: unit.id_native(limits, funding)?,
            unit,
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
#[derive(Clone, Default, Eq, PartialEq)]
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
    /// admitted dimension's and unit's nominal preimage.
    #[implements("FR-137-AC-6")]
    pub fn declared(graph: &UnitGraph) -> Self {
        let mut table = Self {
            units: graph
                .units()
                .map(|unit| (unit.id(), QuantityUnit::Declared(Box::new(unit.clone()))))
                .collect(),
            nominal: OrderedIndex::default(),
        };
        table.nominal = graph
            .nominal_nodes()
            .map(|node| (node.key.clone(), node.clone()))
            .collect();
        table
    }

    /// Record `unit` under its id and return the id.
    ///
    /// # Errors
    ///
    /// As [`QuantityUnit::id`]; the table is left unchanged.
    pub fn insert(&mut self, unit: QuantityUnit) -> Result<UnitId, IdentityRefusal> {
        Ok(self.insert_identified(IdentifiedUnit::new(unit)?))
    }

    /// Record `unit` under `id`, the id another table already holds it by.
    #[implements("FR-137-AC-6")]
    pub(crate) fn insert_held(&mut self, id: UnitId, unit: QuantityUnit) {
        crate::native_funding::permitting(|funding| {
            self.insert_held_with_funding(id, unit, funding)
        })
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_held_with_funding<E>(
        &mut self,
        id: UnitId,
        unit: QuantityUnit,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<(), crate::native_funding::FundingFailure<E>> {
        self.units.insert_controlled(
            id,
            unit,
            &mut |amount| funding.work(amount),
            &mut |left, right| funding.compare(left, right),
            (|entries| funding.reserve(entries, 1), &mut |bytes| {
                funding.initialize(filament_exact::ValueRetention::Kept, bytes)
            }),
            crate::declaration::ExistingEntry::Keep,
        )?;
        Ok(())
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_materialized<E, X>(
        &mut self,
        id: &UnitId,
        funding: &crate::native_funding::NativeFunding<'_, E>,
        map: &impl Fn(crate::native_funding::FundingFailure<E>) -> X,
        build: impl FnOnce() -> Result<QuantityUnit, X>,
    ) -> Result<(), X> {
        self.units.insert_candidate(
            id,
            &mut |amount| funding.work(amount).map_err(map),
            &mut |left, right| funding.compare(left, *right).map_err(map),
            (
                |entries| funding.reserve(entries, 1).map_err(map),
                &mut |bytes| {
                    funding
                        .initialize(filament_exact::ValueRetention::Kept, bytes)
                        .map_err(map)
                },
            ),
            |id| {
                let id = funding.unit_id(id).map_err(map)?;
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
    #[implements("FR-137-AC-6")]
    fn insert_identified(&mut self, unit: IdentifiedUnit) -> UnitId {
        crate::native_funding::permitting(|funding| self.insert_identified_native(unit, funding))
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn insert_identified_native<E>(
        &mut self,
        identified: IdentifiedUnit,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<UnitId, crate::native_funding::FundingFailure<E>> {
        let IdentifiedUnit { id, unit } = identified;
        let copied = funding.unit_id(&id)?;
        self.insert_held_with_funding(copied, unit, funding)?;
        Ok(id)
    }

    /// The unit with this id.
    pub fn get(&self, id: UnitId) -> Option<&QuantityUnit> {
        self.units.get(&id)
    }

    /// Borrow an original table entry through caller-funded native comparisons.
    /// # Errors
    /// Returns the first caller or native storage error, without copying the id.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub fn get_with_funding<E>(
        &self,
        id: &UnitId,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<&QuantityUnit>, filament_exact::ValueFundingError<E>> {
        self.get_native(id, &crate::native_funding::NativeFunding::new(before))
            .map_err(crate::native_funding::FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    fn get_native<E>(
        &self,
        id: &UnitId,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<Option<&QuantityUnit>, crate::native_funding::FundingFailure<E>> {
        funding.get(&self.units, id)
    }

    /// Resolve a borrowed quantity through the existing table's native lookup.
    /// # Errors
    /// Returns the first caller or native storage error, with no intermediate id.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub fn resolve_with_funding<'q, E>(
        &'q self,
        quantity: &'q Quantity,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<UnitQuantity<'q>>, filament_exact::ValueFundingError<E>> {
        self.get_with_funding(quantity.unit(), before)
            .map(|unit| unit.map(|unit| UnitQuantity { quantity, unit }))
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
#[derive(Clone, Debug)]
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
    /// Each row is copied by its native owner before the ordinary formation
    /// algorithm runs. The scope is returned only after every row succeeds;
    /// a refused seed cannot publish a partially seeded scope.
    ///
    /// # Errors
    /// Returns the first original caller error, capacity overflow or native
    /// allocator refusal. Borrowed rows and the package table remain unchanged.
    #[implements("FR-138-AC-1", "FR-138-AC-2")]
    pub fn seed_with_funding<'u, E>(
        mut self,
        units: impl IntoIterator<Item = &'u IdentifiedUnit>,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, filament_exact::ValueFundingError<E>> {
        let funding = NativeFunding::new(before);
        let result = (|| {
            funding.work(1)?;
            let mut units = units.into_iter();
            loop {
                funding.work(1)?;
                let Some(unit) = units.next() else { break };
                let copied = IdentifiedUnit {
                    id: funding.unit_id(&unit.id)?,
                    unit: unit.unit.copy_native(&funding)?,
                };
                self.form_native(copied, &funding)?;
            }
            Ok(self)
        })();
        result.map_err(FundingFailure::into_value)
    }

    /// The unit with this id: the package's, then a stage-formed one.
    pub fn get(&self, id: UnitId) -> Option<&QuantityUnit> {
        self.package.get(id.clone()).or_else(|| self.formed.get(id))
    }

    /// Borrow an original package or stage-formed unit using the shared native
    /// lookup owner, in the ordinary package-then-formed order.
    /// # Errors
    /// Returns the original caller or native storage failure.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub fn get_with_funding<E>(
        &self,
        id: &UnitId,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<&QuantityUnit>, filament_exact::ValueFundingError<E>> {
        self.get_native(id, &crate::native_funding::NativeFunding::new(before))
            .map_err(crate::native_funding::FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn get_native<E>(
        &self,
        id: &UnitId,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<Option<&QuantityUnit>, crate::native_funding::FundingFailure<E>> {
        match self.package.get_native(id, funding)? {
            Some(unit) => Ok(Some(unit)),
            None => self.formed.get_native(id, funding),
        }
    }

    /// Resolve through the same package-then-formed lookup without copying the
    /// quantity's original id.
    /// # Errors
    /// Returns the first caller or native storage failure.
    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub fn resolve_with_funding<'q, E>(
        &'q self,
        quantity: &'q Quantity,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<UnitQuantity<'q>>, filament_exact::ValueFundingError<E>> {
        self.resolve_native(quantity, &crate::native_funding::NativeFunding::new(before))
            .map_err(crate::native_funding::FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-5")]
    pub(crate) fn resolve_native<'q, E>(
        &'q self,
        quantity: &'q Quantity,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<Option<UnitQuantity<'q>>, crate::native_funding::FundingFailure<E>> {
        self.get_native(quantity.unit(), funding)
            .map(|unit| unit.map(|unit| UnitQuantity { quantity, unit }))
    }

    /// Record a unit this stage formed and return its id.
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn form(&mut self, unit: IdentifiedUnit) -> UnitId {
        crate::native_funding::permitting(|funding| self.form_native(unit, funding))
    }

    /// Move an already identified unit into this stage's original table,
    /// controlling lookup, the actual id copy and new native entry before
    /// mutation. The unit's earlier formation is not funded retrospectively.
    /// # Errors
    /// Returns the original caller or native storage error. No failed request
    /// publishes a table mutation; an existing package or formed entry wins.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    pub fn form_with_funding<E>(
        &mut self,
        unit: IdentifiedUnit,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<UnitId, filament_exact::ValueFundingError<E>> {
        self.form_native(unit, &crate::native_funding::NativeFunding::new(before))
            .map_err(crate::native_funding::FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
    fn form_native<E>(
        &mut self,
        unit: IdentifiedUnit,
        funding: &crate::native_funding::NativeFunding<'_, E>,
    ) -> Result<UnitId, crate::native_funding::FundingFailure<E>> {
        let id = funding.unit_id(&unit.id)?;
        if self.package.get_native(&id, funding)?.is_none() {
            self.formed.insert_identified_native(unit, funding)?;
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
    /// `a * k` for an exact factor `k`, in the operand's own unit.
    Scale(UnitQuantity<'a>, QuantityFactor<'a>),
    /// `a / k` for an exact factor `k`, in the operand's own unit; a zero
    /// `k` is `Undefined(DivisionByZero)`.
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
            Self::Integer(value) => *value == Integer::zero(),
            Self::Rational(value) => value.is_zero(),
        }
    }

    fn to_rational(self) -> Cow<'static, Rational> {
        match self {
            Self::Integer(value) => Cow::Owned(Rational::from_integer(value.clone())),
            Self::Rational(value) => Cow::Owned(value.clone()),
        }
    }
}

/// The value representation of an explicit conversion target.
#[derive(Clone, Debug, Eq, PartialEq)]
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
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConvertedValue {
    /// The exact converted rational.
    Exact(Rational),
    /// The QSpec FR-140 decimal result with any loss record.
    Decimal(DecimalResult),
    /// The admitted integer with any scale-zero loss record.
    Integer {
        /// The integer-domain member.
        value: BoundedInteger,
        /// The loss record when a rounding step occurred.
        loss: Option<DecimalLoss>,
    },
}

/// A completed explicit conversion with its provenance.
#[derive(Clone, Debug, Eq, PartialEq)]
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
    /// the target unit identified once, for a later operation that reads the
    /// quantity through [`UnitScope::resolve`] after [`UnitScope::form`]
    /// records the unit. The conversion has already charged its semantic
    /// work and result retention.
    ///
    /// # Errors
    ///
    /// [`HandoffRefusal::NotExact`] when the value is a decimal or an
    /// integer, which is a number in the target representation, not a
    /// quantity of the unit. [`HandoffRefusal::Identity`] when the target
    /// compound unit has no id, as [`QuantityUnit::id`].
    #[implements("FR-137-AC-2", "FR-137-AC-6")]
    pub fn identified_quantity(&self) -> Result<(Quantity, IdentifiedUnit), HandoffRefusal> {
        crate::native_funding::permitting(|funding| {
            self.identified_quantity_native(IDENTITY_LIMITS, funding, true)
        })
    }

    /// The same exact handoff, controlling unit copying, bounded identity
    /// formation and the actual outgoing quantity before publication.
    /// # Errors
    /// `NotExact` remains the first ordinary refusal. The outer error retains
    /// original caller denial/cancellation and native storage failure.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn identified_quantity_with_funding<E>(
        &self,
        limits: Limits,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<
        Result<(Quantity, IdentifiedUnit), HandoffRefusal>,
        filament_exact::ValueFundingError<E>,
    > {
        self.identified_quantity_native(limits, &NativeFunding::new(before), false)
            .map_err(FundingFailure::into_value)
    }

    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn identified_quantity_native<E>(
        &self,
        limits: Limits,
        funding: &NativeFunding<'_, E>,
        legacy_identity_errors: bool,
    ) -> Result<Result<(Quantity, IdentifiedUnit), HandoffRefusal>, FundingFailure<E>> {
        funding.work(1)?;
        let ConvertedValue::Exact(value) = &self.value else {
            return Ok(Err(HandoffRefusal::NotExact));
        };
        let unit = self.unit.copy_native(funding)?;
        let unit = match IdentifiedUnit::new_native(unit, limits, funding) {
            Ok(unit) => unit,
            Err(IdentityFailure::Identity(error)) => {
                return Ok(Err(HandoffRefusal::Identity(error)))
            }
            Err(IdentityFailure::Funding(FundingFailure::Storage(error)))
                if legacy_identity_errors =>
            {
                let requested = match error {
                    crate::declaration::StorageFailure::Allocation(request)
                    | crate::declaration::StorageFailure::Capacity(request) => request.amount(),
                };
                return Ok(Err(HandoffRefusal::Identity(IdentityRefusal::Allocation {
                    requested,
                })));
            }
            Err(IdentityFailure::Funding(error)) => return Err(error),
        };
        let value = funding.rational(value)?;
        let id = funding.unit_id(&unit.id)?;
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

/// Evaluate a quantity operation through the caller's v2 Cursor. The result
/// carries the id of its unit: the operand's unit for negation, the
/// operands' identical unit for `+` and `-`, otherwise the canonical compound
/// unit. Incompatible dimensions, affine-unit arithmetic and distinct units
/// are ill-typed and consume nothing.
///
/// # Errors
///
/// [`QuantityRefusal::IllTyped`] for an ill-typed operation, and
/// [`QuantityRefusal::Identity`] when the result's compound unit has no id
/// under the identity byte limit.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn evaluate_quantity(
    operation: QuantityOperation<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<Result<Outcome<Quantity>, QuantityRefusal>, CheckedValueError<core::convert::Infallible>>
{
    evaluate_quantity_unit(operation, cursor, describe)
        .map(|result| result.map(|(outcome, _)| outcome))
}

/// [`evaluate_quantity`] with the result's unit and its id, formed once at
/// type time and carried by the result quantity's id, for a caller that
/// records it ([`UnitScope::form`]).
///
/// # Errors
///
/// As [`evaluate_quantity`].
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn evaluate_quantity_unit(
    operation: QuantityOperation<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<QuantityUnitEvaluation, CheckedValueError<core::convert::Infallible>> {
    evaluate_quantity_unit_with_funding(operation, cursor, describe, &mut |_| Ok(()))
}

/// Evaluate a quantity operation with the caller's v2 Cursor and native
/// admission capability.
/// # Errors
/// Type/identity refusals remain inside the original result. The outer error
/// preserves caller denial/cancellation and native capacity/allocation failure.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn evaluate_quantity_unit_with_funding<E>(
    operation: QuantityOperation<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<QuantityUnitEvaluation, CheckedValueError<E>> {
    evaluate_quantity_accounted(operation, &CheckedAccounting::new(cursor, describe, before))
}

/// As the funded unit-returning evaluator, discarding only its completed unit.
/// # Errors
/// Preserves the same caller/native error and ordinary quantity refusal layers.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn evaluate_quantity_with_funding<E>(
    operation: QuantityOperation<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Quantity>, QuantityRefusal>, CheckedValueError<E>> {
    evaluate_quantity_unit_with_funding(operation, cursor, describe, before)
        .map(|result| result.map(|(outcome, _)| outcome))
}

/// The original evaluated quantity together with its once-identified unit,
/// or the operation's original type/identity refusal.
pub type QuantityUnitEvaluation = Result<(Outcome<Quantity>, IdentifiedUnit), QuantityRefusal>;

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

/// Explicitly convert `source` into `unit` with the `target` representation.
/// Incompatible dimensions are ill-typed and consume nothing.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn convert_quantity(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<Result<Outcome<Conversion>, IllTyped>, CheckedValueError<core::convert::Infallible>> {
    convert_quantity_with_funding(source, unit, target, cursor, describe, &mut |_| Ok(()))
}

/// Convert through the caller's Cursor and native stage owners.
/// # Errors
/// The outer error preserves the original accounting or native failure.
/// Ill-typing, semantic refusal and undefined values retain their layer.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn convert_quantity_with_funding<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Conversion>, IllTyped>, CheckedValueError<E>> {
    let accounting = CheckedAccounting::new(cursor, describe, before);
    if !accounting.native(|funding| source.unit.converts_to_native(unit, funding))? {
        return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
    }
    let target = match prepare_target_accounted(target, &accounting)? {
        Ok(target) => target,
        Err(error) => return Ok(Err(error)),
    };
    match convert_accounted(source, unit, &target, &accounting) {
        Ok(value) => Ok(Ok(Outcome::Completed(value))),
        Err(CheckedValueError::Semantic(stop)) => Ok(Ok(outcome_from_stop(Err(stop)))),
        Err(error) => Err(error),
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn prepare_target_accounted<'a, E>(
    target: &'a QuantityTarget,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Result<Target<'a>, IllTyped>, CheckedValueError<E>> {
    accounting.native(|funding| funding.work(1))?;
    let target = match target {
        QuantityTarget::Exact => Target::Exact,
        QuantityTarget::Decimal(decimal) => Target::Decimal {
            decimal,
            inexact_conversion: false,
        },
        QuantityTarget::Integer { domain, rounding } => {
            return integer_target_accounted(domain, *rounding, false, accounting)
        }
        QuantityTarget::Rational(domain) => Target::Rational(domain),
        QuantityTarget::Carried(carrier) => match carrier {
            QuantityCarrier::Decimal(decimal) => Target::Decimal {
                decimal,
                inexact_conversion: true,
            },
            QuantityCarrier::Integer { domain, rounding } => {
                return integer_target_accounted(domain, *rounding, true, accounting)
            }
            QuantityCarrier::Rational(domain) => Target::Rational(domain),
        },
    };
    Ok(Ok(target))
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn integer_target_accounted<'a, E>(
    domain: &'a IntegerInterval,
    rounding: RoundingMode,
    inexact_conversion: bool,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Result<Target<'a>, IllTyped>, CheckedValueError<E>> {
    let (lower, upper) = accounting.native(|funding| {
        Ok((
            funding.integer(domain.lower())?,
            funding.integer(domain.upper())?,
        ))
    })?;
    accounting
        .native(|funding| {
            DecimalType::new_with_funding(lower, upper, 0, 0, rounding, &mut |request| {
                funding.request(request)
            })
            .map_err(NativeFunding::native_failure)
        })
        .map(|result| {
            result.map(|placement| Target::Integer {
                placement,
                domain,
                inexact_conversion,
            })
        })
}

/// Compare two quantities of the identical unit on the caller's Cursor by
/// their exact values mapped to the canonical
/// root, so affine units and negative composed scales compare by root value.
/// Operands of different dimensions or units are ill-typed and consume
/// nothing.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
pub fn compare_quantity(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<core::convert::Infallible>> {
    compare_quantity_with_funding(operator, left, right, cursor, describe, &mut |_| Ok(()))
}

/// Compare resolved quantities on the caller's Cursor, with the caller's
/// native work, initialization and storage control.
/// # Errors
/// The outer error retains the first caller/native failure. Eligibility,
/// scalar resource exhaustion and semantic outcomes keep their original layer.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
pub fn compare_quantity_with_funding<E>(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    cursor: &mut Cursor<'_>,
    describe: &dyn Fn(u64) -> EventDescriptor,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<E>> {
    let accounting = CheckedAccounting::new(cursor, describe, before);
    match compare_quantity_accounted(operator, left, right, &accounting) {
        Err(CheckedValueError::Semantic(stop)) => Ok(Ok(outcome_from_stop(Err(stop)))),
        result => result,
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
pub(crate) fn compare_quantity_accounted<E>(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, CheckedValueError<E>> {
    if let Err(error) =
        accounting.native(|funding| check_comparable_native(left.unit, right.unit, funding))?
    {
        return Ok(Err(error));
    }
    read_identities_accounted([left, right], accounting)?;
    let (left_edges, right_edges) = (to_root(left.unit), to_root(right.unit));
    visit_edges_accounted(left.unit.path().iter().chain(right.unit.path()), accounting)?;
    let left = events_accounted(left.value(), left_edges, accounting)?;
    let right = events_accounted(right.value(), right_edges, accounting)?;
    let ordering = accounting.order_rationals(&left, &right)?;
    retain_quantity_accounted(accounting)?;
    Ok(Ok(Outcome::Completed(operator.holds(ordering))))
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
pub(crate) fn evaluate_quantity_accounted<E>(
    operation: QuantityOperation<'_>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<QuantityUnitEvaluation, CheckedValueError<E>> {
    let unit = match accounting.native(|funding| type_check_native(operation, funding))? {
        Ok(unit) => unit,
        Err(error) => return Ok(Err(QuantityRefusal::IllTyped(error))),
    };
    let identified = match accounting.native(|funding| {
        identity_result(IdentifiedUnit::new_native(unit, IDENTITY_LIMITS, funding))
    })? {
        Ok(identified) => identified,
        Err(error) => return Ok(Err(QuantityRefusal::Identity(error))),
    };
    let id = accounting.native(|funding| funding.unit_id(&identified.id))?;
    let result = evaluate_quantity_value_accounted(operation, id, accounting);
    match result {
        Ok(value) => Ok(Ok((Outcome::Completed(value), identified))),
        Err(CheckedValueError::Semantic(stop)) => {
            Ok(Ok((outcome_from_stop(Err(stop)), identified)))
        }
        Err(error) => Err(error),
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn evaluate_quantity_value_accounted<E>(
    operation: QuantityOperation<'_>,
    unit: UnitId,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Quantity, CheckedValueError<E>> {
    let (first, second) = match operation {
        QuantityOperation::Negate(a)
        | QuantityOperation::Power(a, _)
        | QuantityOperation::Scale(a, _)
        | QuantityOperation::ScaleDiv(a, _) => (a, None),
        QuantityOperation::Add(a, b)
        | QuantityOperation::Subtract(a, b)
        | QuantityOperation::Multiply(a, b)
        | QuantityOperation::Divide(a, b) => (a, Some(b)),
    };
    read_identities_accounted(core::iter::once(first).chain(second), accounting)?;
    accounting.native(|funding| funding.work(1))?;
    check_undefined(operation)?;
    let value = match operation {
        QuantityOperation::Negate(a) => {
            rational_event_accounted(RationalArithmetic::Negate(a.value()), accounting)?
        }
        QuantityOperation::Add(a, b) => {
            rational_event_accounted(RationalArithmetic::Add(a.value(), b.value()), accounting)?
        }
        QuantityOperation::Subtract(a, b) => rational_event_accounted(
            RationalArithmetic::Subtract(a.value(), b.value()),
            accounting,
        )?,
        QuantityOperation::Multiply(a, b) | QuantityOperation::Divide(a, b) => {
            let (left_edges, right_edges) = (to_root(a.unit), to_root(b.unit));
            visit_edges_accounted(a.unit.path().iter().chain(b.unit.path()), accounting)?;
            let left = events_accounted(a.value(), left_edges, accounting)?;
            let right = events_accounted(b.value(), right_edges, accounting)?;
            let left = in_compound_accounted(left, a.unit, accounting)?;
            let right = in_compound_accounted(right, b.unit, accounting)?;
            let operation = if matches!(operation, QuantityOperation::Multiply(..)) {
                RationalArithmetic::Multiply(&left, &right)
            } else {
                RationalArithmetic::Divide(&left, &right)
            };
            rational_event_accounted(operation, accounting)?
        }
        QuantityOperation::Scale(a, factor) | QuantityOperation::ScaleDiv(a, factor) => {
            let factor = factor.to_rational();
            let operation = if matches!(operation, QuantityOperation::Scale(..)) {
                RationalArithmetic::Multiply(a.value(), factor.as_ref())
            } else {
                RationalArithmetic::Divide(a.value(), factor.as_ref())
            };
            rational_event_accounted(operation, accounting)?
        }
        QuantityOperation::Power(a, exponent) => {
            visit_edges_accounted(a.unit.path(), accounting)?;
            let base = events_accounted(a.value(), to_root(a.unit), accounting)?;
            let base = in_compound_accounted(base, a.unit, accounting)?;
            accounting.power_rational(&base, exponent)?
        }
    };
    retain_quantity_accounted(accounting)?;
    Ok(Quantity::new(value, unit))
}

fn in_compound_accounted<'value, E>(
    value: Cow<'value, Rational>,
    unit: &QuantityUnit,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Cow<'value, Rational>, CheckedValueError<E>> {
    accounting.native(|funding| funding.work(1))?;
    match unit {
        QuantityUnit::Declared(unit) => rational_event_accounted(
            RationalArithmetic::Multiply(value.as_ref(), unit.coherence()),
            accounting,
        )
        .map(Cow::Owned),
        QuantityUnit::Compound(_) => Ok(value),
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn read_identities_accounted<'a, E>(
    operands: impl IntoIterator<Item = UnitQuantity<'a>>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<(), CheckedValueError<E>> {
    let mut bits = 0;
    for (read, operand) in (1_u64..).zip(operands) {
        accounting.native(|funding| funding.work(1))?;
        bits = operand.value().max_part_bits().max(bits);
        accounting.grant(
            EventKind::ScalarSize,
            0,
            0,
            alloc::vec![
                SizeIncrement {
                    kind: LimitKind::ValueOccurrences,
                    amount: read
                },
                SizeIncrement {
                    kind: LimitKind::IntegerBits,
                    amount: bits
                },
            ],
        )?;
    }
    Ok(())
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn visit_edges_accounted<'a, E>(
    edges: impl IntoIterator<Item = &'a UnitEdge>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<(), CheckedValueError<E>> {
    for (ordinal, _) in (1_u64..).zip(edges) {
        accounting.native(|funding| funding.work(1))?;
        accounting.grant(
            EventKind::UnitPathEdge,
            1,
            0,
            alloc::vec![SizeIncrement {
                kind: LimitKind::UnitEdges,
                amount: ordinal
            },],
        )?;
    }
    Ok(())
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn retain_quantity_accounted<E>(
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<(), CheckedValueError<E>> {
    accounting.grant(
        EventKind::ResultRetention,
        0,
        1,
        alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 1,
        }],
    )
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
pub(crate) fn rational_event_accounted<E>(
    operation: RationalArithmetic<'_>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Rational, CheckedValueError<E>> {
    accounting.poll()?;
    let grants = filament_exact::rational_arithmetic_unretained_v2_grants(operation)
        .map_err(|error| accounting.exact_error(CheckedExactError::RationalOrder(error)))?;
    let pending = accounting.continuation(grants)?;
    let outcome = accounting.provider(
        |cursor, before| {
            filament_exact::evaluate_rational_arithmetic_unretained_v2_with_funding(
                operation,
                None,
                cursor,
                pending,
                &mut |request| before(request),
            )
        },
        CheckedExactError::RationalArithmetic,
    )?;
    crate::stop::outcome_into_stop(outcome).map_err(Into::into)
}

#[implements(
    "FR-137-AC-2",
    "FR-137-AC-4",
    "FR-137-AC-5",
    "FR-137-AC-6",
    "FR-137-AC-7"
)]
pub(crate) fn convert_quantity_exact_accounted<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Result<Rational, IllTyped>, CheckedValueError<E>> {
    if !accounting.native(|funding| source.unit.converts_to_native(unit, funding))? {
        return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
    }
    let canonical = conversion_root_accounted(source, unit, accounting)?;
    let exact = events_accounted(
        &canonical,
        unit.path()
            .iter()
            .rev()
            .map(|edge| (edge, Direction::Reverse)),
        accounting,
    )?;
    let exact = match exact {
        Cow::Owned(exact) => exact,
        Cow::Borrowed(_) => match canonical {
            Cow::Owned(canonical) => canonical,
            Cow::Borrowed(value) => accounting.copy_rational(value)?,
        },
    };
    Ok(Ok(exact))
}

/// Walk both paths in source-to-root-to-target order. The public conversion
/// also preserves the root value as provenance.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn conversion_root_accounted<'value, E>(
    source: UnitQuantity<'value>,
    unit: &QuantityUnit,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Cow<'value, Rational>, CheckedValueError<E>> {
    read_identities_accounted([source], accounting)?;
    visit_edges_accounted(
        source.unit.path().iter().chain(unit.path().iter().rev()),
        accounting,
    )?;
    let canonical = events_accounted(source.value(), to_root(source.unit), accounting)?;
    accounting.native(|funding| funding.work(1))?;
    let canonical = match (source.unit, unit) {
        (QuantityUnit::Declared(source), QuantityUnit::Compound(_)) => {
            Cow::Owned(rational_event_accounted(
                RationalArithmetic::Multiply(&canonical, source.coherence()),
                accounting,
            )?)
        }
        (QuantityUnit::Compound(_), QuantityUnit::Declared(target)) => {
            Cow::Owned(rational_event_accounted(
                RationalArithmetic::Divide(&canonical, target.coherence()),
                accounting,
            )?)
        }
        _ => canonical,
    };
    Ok(canonical)
}

fn ill_typed(cause: IllTypedCause) -> IllTyped {
    IllTyped { cause }
}

/// The direction an edge is traversed.
#[derive(Clone, Copy)]
enum Direction {
    /// `scale × v + offset`: multiply then add.
    Forward,
    /// `(v - offset) / scale`: subtract then divide.
    Reverse,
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
/// unit.
#[implements("FR-137-AC-2", "FR-137-AC-5")]
fn type_check_native<E>(
    operation: QuantityOperation<'_>,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Result<QuantityUnit, IllTyped>, crate::native_funding::FundingFailure<E>> {
    let (unit_operation, a, b) = match operation {
        QuantityOperation::Scale(operand, _) | QuantityOperation::ScaleDiv(operand, _) => {
            funding.work(1)?;
            return operand.unit.copy_native(funding).map(Ok);
        }
        QuantityOperation::Negate(operand) => {
            funding.work(1)?;
            if operand.unit.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            return operand.unit.copy_native(funding).map(Ok);
        }
        QuantityOperation::Add(a, b) => (UnitOperation::Add, a, b),
        QuantityOperation::Subtract(a, b) => (UnitOperation::Subtract, a, b),
        QuantityOperation::Multiply(a, b) => (UnitOperation::Multiply, a, b),
        QuantityOperation::Divide(a, b) => (UnitOperation::Divide, a, b),
        QuantityOperation::Power(a, exponent) => {
            funding.work(1)?;
            if a.unit.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            return a
                .unit
                .canonical_compound_native(funding)?
                .power_native(exponent, funding)
                .map(QuantityUnit::Compound)
                .map(Ok);
        }
    };
    result_unit_native(unit_operation, a.unit, b.unit, funding)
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
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn result_unit(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
) -> Result<QuantityUnit, IllTyped> {
    crate::native_funding::permitting(|funding| result_unit_native(operation, left, right, funding))
}

/// Form the ordinary normalized result unit through its original native
/// maps, Integer arithmetic, identity comparisons and copy owners.
/// # Errors
/// The outer error retains original caller/native storage failures. The
/// inner error preserves the type-time cause order before evaluation.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
pub fn result_unit_with_funding<E>(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<QuantityUnit, IllTyped>, filament_exact::ValueFundingError<E>> {
    result_unit_native(
        operation,
        left,
        right,
        &crate::native_funding::NativeFunding::new(before),
    )
    .map_err(crate::native_funding::FundingFailure::into_value)
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5")]
fn result_unit_native<E>(
    operation: UnitOperation,
    left: &QuantityUnit,
    right: &QuantityUnit,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Result<QuantityUnit, IllTyped>, crate::native_funding::FundingFailure<E>> {
    match operation {
        UnitOperation::Add | UnitOperation::Subtract => {
            if !left
                .dimension()
                .same_with_funding(right.dimension(), funding)?
            {
                return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
            }
            funding.work(1)?;
            if left.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            funding.work(1)?;
            if right.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            if !left.same_with_funding(right, funding)? {
                return Ok(Err(ill_typed(IllTypedCause::DistinctUnits)));
            }
            left.copy_native(funding).map(Ok)
        }
        UnitOperation::Multiply | UnitOperation::Divide => {
            funding.work(1)?;
            if left.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            funding.work(1)?;
            if right.is_affine() {
                return Ok(Err(ill_typed(IllTypedCause::AffineUnitArithmetic)));
            }
            let left = left.canonical_compound_native(funding)?;
            let right = right.canonical_compound_native(funding)?;
            let result = if operation == UnitOperation::Multiply {
                left.multiply_native(&right, funding)?
            } else {
                left.divide_native(&right, funding)?
            };
            Ok(Ok(QuantityUnit::Compound(result)))
        }
    }
}

/// Whether quantities in `left` and `right` may be compared: equal dimensions,
/// then the identical unit.
#[implements("FR-137-AC-2", "FR-137-AC-6")]
pub fn check_comparable(left: &QuantityUnit, right: &QuantityUnit) -> Result<(), IllTyped> {
    crate::native_funding::permitting(|funding| check_comparable_native(left, right, funding))
}

#[implements("FR-137-AC-2", "FR-137-AC-5")]
fn check_comparable_native<E>(
    left: &QuantityUnit,
    right: &QuantityUnit,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Result<(), IllTyped>, crate::native_funding::FundingFailure<E>> {
    if !left
        .dimension()
        .same_with_funding(right.dimension(), funding)?
    {
        return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
    }
    if !left.same_with_funding(right, funding)? {
        return Ok(Err(ill_typed(IllTypedCause::DistinctUnits)));
    }
    Ok(Ok(()))
}

/// The uncharged runtime conditions after the identity reads, first match
/// wins: a zero divisor, then a zero base under a negative exponent.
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
        return Err(Stop::Undefined(Undefined::DivisionByZero));
    }
    Ok(())
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-7")]
fn events_accounted<'value, 'a, E>(
    value: &'value Rational,
    edges: impl IntoIterator<Item = (&'a UnitEdge, Direction)>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Cow<'value, Rational>, CheckedValueError<E>> {
    let mut current = Cow::Borrowed(value);
    accounting.native(|funding| funding.work(1))?;
    let mut edges = edges.into_iter();
    loop {
        accounting.native(|funding| funding.work(1))?;
        let Some((edge, direction)) = edges.next() else {
            return Ok(current);
        };
        current = Cow::Owned(match direction {
            Direction::Forward => {
                let scaled = rational_event_accounted(
                    RationalArithmetic::Multiply(&current, edge.scale()),
                    accounting,
                )?;
                rational_event_accounted(
                    RationalArithmetic::Add(&scaled, edge.offset()),
                    accounting,
                )?
            }
            Direction::Reverse => {
                let shifted = rational_event_accounted(
                    RationalArithmetic::Subtract(&current, edge.offset()),
                    accounting,
                )?;
                rational_event_accounted(
                    RationalArithmetic::Divide(&shifted, edge.scale()),
                    accounting,
                )?
            }
        });
    }
}

/// A conversion target resolved at type-check time.
enum Target<'a> {
    Exact,
    Decimal {
        decimal: &'a DecimalType,
        inexact_conversion: bool,
    },
    Integer {
        placement: DecimalType,
        domain: &'a IntegerInterval,
        inexact_conversion: bool,
    },
    Rational(&'a RationalDomain),
}

/// Evaluate the target after the source-to-root-to-target walk. The source
/// and canonical root are retained as conversion provenance, and the target
/// is admitted and published once.
#[implements(
    "FR-137-AC-2",
    "FR-137-AC-4",
    "FR-137-AC-5",
    "FR-137-AC-6",
    "FR-137-AC-7"
)]
fn convert_accounted<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &Target<'_>,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<Conversion, CheckedValueError<E>> {
    let canonical = conversion_root_accounted(source, unit, accounting)?;
    let exact = events_accounted(
        &canonical,
        unit.path()
            .iter()
            .rev()
            .map(|edge| (edge, Direction::Reverse)),
        accounting,
    )?;
    let exact = match exact {
        Cow::Owned(exact) => exact,
        Cow::Borrowed(value) => accounting.copy_rational(value)?,
    };
    let value = match target {
        Target::Exact => ConvertedValue::Exact(exact),
        Target::Rational(domain) => {
            if !accounting.contains_rational(domain, &exact)? {
                let target = accounting.native(|funding| {
                    domain
                        .refusal_target_with_funding(&mut |request| funding.request(request))
                        .map_err(NativeFunding::native_failure)
                })?;
                return Err(Stop::Refused(Refusal::RationalOutOfDomain { target }).into());
            }
            ConvertedValue::Exact(exact)
        }
        Target::Decimal {
            decimal,
            inexact_conversion,
        } => ConvertedValue::Decimal(place_decimal_accounted(
            &exact,
            decimal,
            *inexact_conversion,
            accounting,
        )?),
        Target::Integer {
            placement,
            domain,
            inexact_conversion,
        } => {
            let (coefficient, loss) = place_integer_accounted(
                &exact,
                placement,
                domain,
                *inexact_conversion,
                accounting,
            )?
            .into_parts();
            // The placement already admitted the same coefficient bounds.
            // Construct the bounded value through its native storage owner.
            let value = accounting.native(|funding| {
                domain
                    .admit_with_funding(coefficient, &mut |request| funding.request(request))
                    .map_err(NativeFunding::native_failure)
            })?;
            let value = match value {
                Ok(value) => value,
                Err(_) => return Err(integer_domain_refusal(domain, accounting)?),
            };
            ConvertedValue::Integer { value, loss }
        }
    };
    let canonical = match canonical {
        Cow::Owned(value) => value,
        Cow::Borrowed(value) => accounting.copy_rational(value)?,
    };
    let source = Quantity::new(
        accounting.copy_rational(source.value())?,
        accounting.native(|funding| funding.unit_id(source.quantity.unit()))?,
    );
    let unit = accounting.native(|funding| unit.copy_native(funding))?;
    retain_quantity_accounted(accounting)?;
    Ok(Conversion {
        source,
        canonical,
        value,
        unit,
    })
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn integer_domain_refusal<E>(
    domain: &IntegerInterval,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<CheckedValueError<E>, CheckedValueError<E>> {
    let target = accounting.native(|funding| {
        domain
            .refusal_target_with_funding(&mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)
    })?;
    Ok(Stop::Refused(Refusal::IntegerOutOfDomain { target }).into())
}

/// Distinguish the integer and decimal refusal target forms.
#[derive(Clone, Copy)]
enum Retained<'a> {
    Decimal,
    Integer(&'a IntegerInterval),
}

/// Place the exact value at the decimal target's scale on the caller's cursor,
/// leaving result retention to the conversion owner.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn place_decimal_accounted<E>(
    exact: &Rational,
    decimal: &DecimalType,
    inexact_conversion: bool,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<DecimalResult, CheckedValueError<E>> {
    let outcome = accounting.provider(
        |cursor, before| {
            filament_exact::rational_to_decimal_unretained_v2_with_funding(
                decimal,
                exact,
                cursor,
                |ordinal| accounting.descriptor(ordinal),
                &mut |request| before(request),
            )
        },
        CheckedExactError::Decimal,
    )?;
    placement_outcome_accounted(outcome, Retained::Decimal, inexact_conversion, accounting)
}

/// Place the exact value at the scale-zero placement type of an integer
/// domain on the caller's cursor, leaving result retention to the conversion
/// owner.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn place_integer_accounted<E>(
    exact: &Rational,
    placement: &DecimalType,
    domain: &IntegerInterval,
    inexact_conversion: bool,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<IntegerPlacement, CheckedValueError<E>> {
    let outcome = accounting.provider(
        |cursor, before| {
            filament_exact::rational_to_integer_v2_with_funding(
                placement,
                exact,
                cursor,
                |ordinal| accounting.descriptor(ordinal),
                &mut |request| before(request),
            )
        },
        CheckedExactError::Decimal,
    )?;
    placement_outcome_accounted(
        outcome,
        Retained::Integer(domain),
        inexact_conversion,
        accounting,
    )
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn placement_outcome_accounted<T, E>(
    outcome: Outcome<T>,
    retained: Retained<'_>,
    inexact_conversion: bool,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<T, CheckedValueError<E>> {
    match outcome {
        Outcome::Completed(placed) => Ok(placed),
        Outcome::Refused(refusal) => Err(placement_refusal_accounted(
            refusal,
            retained,
            inexact_conversion,
            accounting,
        )?),
        Outcome::Undefined(reason) => Err(Stop::Undefined(reason).into()),
        Outcome::Incomplete(record) => Err(Stop::Incomplete(record).into()),
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn placement_refusal_accounted<E>(
    refusal: Refusal,
    retained: Retained<'_>,
    inexact_conversion: bool,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<CheckedValueError<E>, CheckedValueError<E>> {
    let refusal = match refusal {
        Refusal::InexactDecimal { target } => {
            let target = match retained {
                Retained::Decimal => target,
                Retained::Integer(domain) => {
                    InexactTarget::Integer(accounting.native(|funding| {
                        domain
                            .refusal_target_with_funding(&mut |request| funding.request(request))
                            .map_err(NativeFunding::native_failure)
                    })?)
                }
            };
            if inexact_conversion {
                Refusal::InexactConversion { target }
            } else {
                Refusal::InexactDecimal { target }
            }
        }
        Refusal::DecimalOutOfDomain { .. } => {
            if let Retained::Integer(domain) = retained {
                return integer_domain_refusal(domain, accounting);
            }
            refusal
        }
        refusal => refusal,
    };
    Ok(Stop::Refused(refusal).into())
}

#[cfg(test)]
mod checked_invariant_tests {
    use super::*;
    use crate::test_identity::{construction_account, construction_event};
    use crate::unit::{DimensionNode, NominalDeclaration, UnitNode};
    use filament_exact::CheckedInvariantCause;
    use ix_trace_rs::trace;

    #[trace("FR-137-AC-2", "FR-137-AC-6")]
    #[test]
    fn native_unit_tables_keep_first_insert_order_and_exact_iterator_hints_without_output_allocation(
    ) {
        fn unit(key: filament_exact::NodeKey, dimension: Dimension) -> QuantityUnit {
            QuantityUnit::Declared(Box::new(Unit::from_admitted(
                key.clone(),
                key.clone(),
                dimension,
                key,
                Vec::new(),
                UnitEdge::identity(),
            )))
        }
        let first = crate::test_identity::node(1);
        let second = crate::test_identity::node(2);
        let third = crate::test_identity::node(3);
        let dimension = Dimension::from_admitted(vec![(first.clone(), Integer::one())]);
        let mut table = UnitTable::default();
        for key in [third.clone(), first.clone(), second.clone()] {
            table.insert(unit(key, dimension.clone())).unwrap();
        }
        table
            .insert(unit(first.clone(), Dimension::dimensionless()))
            .unwrap();
        assert_eq!(
            table
                .get(UnitId::declared(first.clone()))
                .unwrap()
                .dimension(),
            &dimension
        );
        let mut incoming = UnitTable::default();
        incoming
            .insert(unit(first.clone(), Dimension::dimensionless()))
            .unwrap();
        table.append(incoming);
        assert_eq!(
            table
                .get(UnitId::declared(first.clone()))
                .unwrap()
                .dimension(),
            &dimension
        );
        let expected = [first, second, third].map(UnitId::declared);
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
        let measured = allocation_counter::measure(|| {
            let mut units = table.into_iter();
            for (position, expected) in expected.iter().enumerate() {
                let remaining = 3 - position;
                assert_eq!(units.size_hint(), (remaining, Some(remaining)));
                assert_eq!(units.next().unwrap().id().as_ref(), Ok(expected));
            }
            assert!(units.next().is_none());
        });
        assert_eq!(
            measured.count_total, 0,
            "consuming the real table creates no replacement output vector"
        );
    }

    /// QSL-1731 AC1 / FR-142: negating a unit-less quantity returns the exact
    /// opposite magnitude and preserves its dimensionless unit id.
    #[trace("QSL-1731-AC-1", "FR-142")]
    #[test]
    fn negate_preserves_dimensionless_unit_id() {
        let unit = QuantityUnit::Compound(UnitGraph::default().compound_unit(&[]).unwrap());
        let unit_id = unit.id().unwrap();
        let quantity = Quantity::new(
            Rational::new(Integer::from(7_i64), Integer::from(9_i64)).unwrap(),
            unit_id.clone(),
        );
        let operand = UnitQuantity {
            quantity: &quantity,
            unit: &unit,
        };
        let mut account = construction_account(10_000, 10_000);
        let outcome = evaluate_quantity(
            QuantityOperation::Negate(operand),
            &mut account.cursor(),
            &construction_event,
        )
        .unwrap()
        .unwrap();
        let Outcome::Completed(result) = outcome else {
            panic!("dimensionless negation must complete exactly, got {outcome:?}");
        };
        assert_eq!(
            result.magnitude(),
            &Rational::new(Integer::from(-7_i64), Integer::from(9_i64)).unwrap()
        );
        assert_eq!(result.unit(), &unit_id);
        assert!(unit.dimension().is_dimensionless());
    }

    /// FR-142 and FR-146-AC-9: negation preserves an exact rational value's
    /// unit, including a composed unit, and negates positive, negative and
    /// zero magnitudes without a definedness or range refusal.
    #[trace("FR-142", "FR-146-AC-9")]
    #[test]
    fn negate_preserves_composed_unit_and_exactly_negates_each_sign() {
        let dimensions = alloc::collections::BTreeMap::from([
            (
                crate::test_identity::node(1),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
            (
                crate::test_identity::node(2),
                DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
            ),
        ]);
        let units = alloc::collections::BTreeMap::from([
            (
                crate::test_identity::node(3),
                UnitNode::checked(
                    crate::test_identity::node(1),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                crate::test_identity::node(4),
                UnitNode::checked(
                    crate::test_identity::node(2),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        let graph = UnitGraph::from_checked_nodes(&dimensions, &units).unwrap();
        let compound = QuantityUnit::Compound(
            graph
                .compound_unit(&[
                    (crate::test_identity::node(3), Integer::one()),
                    (crate::test_identity::node(4), Integer::from(-2_i64)),
                ])
                .unwrap(),
        );
        let unit_id = compound.id().unwrap();
        let values = [
            (
                Rational::new(Integer::from(3_i64), Integer::from(7_i64)).unwrap(),
                Rational::new(Integer::from(-3_i64), Integer::from(7_i64)).unwrap(),
            ),
            (
                Rational::new(Integer::from(-5_i64), Integer::from(11_i64)).unwrap(),
                Rational::new(Integer::from(5_i64), Integer::from(11_i64)).unwrap(),
            ),
            (
                Rational::from_integer(Integer::zero()),
                Rational::from_integer(Integer::zero()),
            ),
        ];

        for (magnitude, expected) in values {
            let quantity = Quantity::new(magnitude, unit_id.clone());
            let operand = UnitQuantity {
                quantity: &quantity,
                unit: &compound,
            };
            let mut account = construction_account(10_000, 10_000);
            let outcome = evaluate_quantity(
                QuantityOperation::Negate(operand),
                &mut account.cursor(),
                &construction_event,
            )
            .unwrap()
            .unwrap();
            let Outcome::Completed(result) = outcome else {
                panic!("negation must complete exactly, got {outcome:?}");
            };
            assert_eq!(result.magnitude(), &expected);
            assert_eq!(result.unit(), &unit_id);
        }
    }

    /// FR-142 and FR-146-AC-9: negating an affine point is a type-time
    /// refusal and consumes no accounting budget.
    #[trace("FR-142", "FR-146-AC-9")]
    #[test]
    fn negate_refuses_affine_unit_without_consuming_budget() {
        let dimensions = alloc::collections::BTreeMap::from([(
            crate::test_identity::node(1),
            DimensionNode::checked(vec![], NominalDeclaration::default()).unwrap(),
        )]);
        let units = alloc::collections::BTreeMap::from([
            (
                crate::test_identity::node(2),
                UnitNode::checked(
                    crate::test_identity::node(1),
                    None,
                    Rational::from_integer(Integer::one()),
                    Rational::from_integer(Integer::zero()),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
            (
                crate::test_identity::node(3),
                UnitNode::checked(
                    crate::test_identity::node(1),
                    Some(crate::test_identity::node(2)),
                    Rational::from_integer(Integer::from(2_i64)),
                    Rational::from_integer(Integer::from(5_i64)),
                    NominalDeclaration::default(),
                )
                .unwrap(),
            ),
        ]);
        let graph = UnitGraph::from_checked_nodes(&dimensions, &units).unwrap();
        let affine = QuantityUnit::Declared(Box::new(
            graph.unit(crate::test_identity::node(3)).unwrap().clone(),
        ));
        let quantity = Quantity::new(
            Rational::from_integer(Integer::from(12_i64)),
            affine.id().unwrap(),
        );
        let operand = UnitQuantity {
            quantity: &quantity,
            unit: &affine,
        };
        let mut account = construction_account(10_000, 10_000);
        let mut cursor = account.cursor();
        let before = cursor.snapshot();
        assert_eq!(
            evaluate_quantity(
                QuantityOperation::Negate(operand),
                &mut cursor,
                &construction_event,
            )
            .unwrap(),
            Err(QuantityRefusal::IllTyped(ill_typed(
                IllTypedCause::AffineUnitArithmetic
            )))
        );
        assert_eq!(cursor.snapshot(), before);
    }

    /// FR-497-AC-8: rational carried quantity conversion is exact and enforces
    /// both reduced numerator and denominator bounds.
    #[trace("FR-497-AC-8", "TC-1287")]
    #[test]
    fn rational_carried_quantity_conversion_preserves_exact_value_and_bounds() {
        let unit = QuantityUnit::Compound(UnitGraph::default().compound_unit(&[]).unwrap());
        let mut table = UnitTable::default();
        let unit_id = table.insert(unit.clone()).unwrap();
        let domain = RationalDomain::new(
            IntegerInterval::spanning(Integer::from(-3_i64), Integer::from(7_i64)),
            IntegerInterval::spanning(Integer::one(), Integer::from(12_i64)),
        )
        .unwrap();
        let value = Quantity::new(
            Rational::new(Integer::one(), Integer::from(4_i64)).unwrap(),
            unit_id,
        );
        let mut account = construction_account(10_000, 10_000);
        let converted = convert_quantity(
            table.resolve(&value).unwrap(),
            &unit,
            &QuantityTarget::Rational(domain.clone()),
            &mut account.cursor(),
            &construction_event,
        )
        .unwrap()
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(
            converted.value,
            ConvertedValue::Exact(value.magnitude().clone())
        );

        let out_of_range = Quantity::new(
            Rational::from_integer(Integer::from(8_i64)),
            value.unit().clone(),
        );
        let mut account = construction_account(10_000, 10_000);
        assert!(matches!(
            convert_quantity(
                table.resolve(&out_of_range).unwrap(),
                &unit,
                &QuantityTarget::Rational(domain),
                &mut account.cursor(),
                &construction_event,
            )
            .unwrap()
            .unwrap(),
            Outcome::Refused(Refusal::RationalOutOfDomain { .. })
        ));
    }

    #[trace("TC-906", "FR-122-AC-1")]
    #[test]
    fn integer_conversion_rejects_an_admitted_noninteger_placement() {
        let unit = QuantityUnit::Compound(UnitGraph::default().compound_unit(&[]).unwrap());
        let mut table = UnitTable::default();
        let unit_id = table.insert(unit.clone()).unwrap();
        let quantity = Quantity::new(Rational::from_integer(Integer::one()), unit_id);
        let domain = IntegerInterval::spanning(Integer::zero(), Integer::from(10_i64));
        let placement = DecimalType::new(
            Integer::zero(),
            Integer::from(10_i64),
            0,
            1,
            RoundingMode::Exact,
        )
        .unwrap();
        let target = Target::Integer {
            placement,
            domain: &domain,
            inexact_conversion: false,
        };
        let mut account = construction_account(10_000, 10_000);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), core::convert::Infallible>(());
        let accounting = CheckedAccounting::new(&mut cursor, &construction_event, &mut before);
        assert!(matches!(
            convert_accounted(
                table.resolve(&quantity).unwrap(),
                &unit,
                &target,
                &accounting,
            ),
            Err(CheckedValueError::Semantic(Stop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::ExpectedIntegerPlacement
                }
            )))
        ));
    }
}
