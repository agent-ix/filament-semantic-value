// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-142 quantities: exact arithmetic under normalized dimensions, explicit
//! affine conversion through the canonical root and the named `unit.*`
//! charges of `filament.value.accounting/v1`.

use crate::declaration::OrderedIndex;
use alloc::boxed::Box;
#[cfg(test)]
use alloc::vec;
#[cfg(test)]
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use crate::native_funding::{FundedStop, FundingFailure, NativeFunding};
use crate::semantic_node::{IdentityRefusal, IDENTITY_LIMITS};
use crate::stop::{outcome_from_stop, Stop};
use crate::unit::{identity_permitting, identity_result, IdentityFailure};
use crate::unit::{CompoundUnit, Dimension, NominalUnitNode, Unit, UnitEdge, UnitGraph};
use filament_canonical::Limits;
use filament_exact::{rational_arithmetic_bits_with_funding, Rational, RationalArithmetic};
use filament_exact::{
    sbits_with_funding, sdigits_with_funding, DecimalLoss, DecimalResult, DecimalType, Placed,
    RoundingMode,
};
use filament_exact::{
    BoundedInteger, Charge, ChargePoint, Integer, IntegerInterval, LimitKind, Meter, Quantity,
    RationalDomain, UnitId,
};
use filament_exact::{
    CheckedInvariantCause, InexactTarget, Outcome, QuantityCarrier, Refusal, Undefined,
};
use filament_exact::{ComparisonOperator, IllTyped, IllTypedCause};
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

    /// A declared operand's canonical-root value in the compound of its
    /// base-class roots (FR-134 behavior 3): uncharged, one without a
    /// derived class root.
    #[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn in_compound_native<E>(
        &self,
        value: Rational,
        funding: &NativeFunding<'_, E>,
    ) -> Result<Rational, FundingFailure<E>> {
        funding.work(1)?;
        match self {
            Self::Declared(unit) => value
                .mul_with_funding(unit.coherence(), &mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure),
            Self::Compound(_) => Ok(value),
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
    /// records the unit. It charges no meter: the conversion has charged its
    /// work.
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

/// Evaluate a quantity operation under `filament.value.accounting/v1`. The
/// result carries the id of its unit: the operand's unit for negation, the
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
    meter: &mut Meter,
) -> Result<Outcome<Quantity>, QuantityRefusal> {
    evaluate_quantity_unit(operation, meter).map(|(outcome, _)| outcome)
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
    meter: &mut Meter,
) -> QuantityUnitEvaluation {
    crate::native_funding::permitting(|funding| {
        evaluate_quantity_unit_native(operation, IDENTITY_LIMITS, meter, funding, true)
    })
}

/// Evaluate the ordinary quantity operation with the caller's original
/// identity bound, semantic Meter and native admission capability.
/// # Errors
/// Type/identity refusals remain inside the original result. The outer error
/// preserves caller denial/cancellation and native capacity/allocation failure.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn evaluate_quantity_unit_with_funding<E>(
    operation: QuantityOperation<'_>,
    limits: Limits,
    meter: &mut Meter,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<QuantityUnitEvaluation, filament_exact::ValueFundingError<E>> {
    evaluate_quantity_unit_native(operation, limits, meter, &NativeFunding::new(before), false)
        .map_err(FundingFailure::into_value)
}

/// As the funded unit-returning evaluator, discarding only its completed unit.
/// # Errors
/// Preserves the same caller/native error and ordinary quantity refusal layers.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn evaluate_quantity_with_funding<E>(
    operation: QuantityOperation<'_>,
    limits: Limits,
    meter: &mut Meter,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Quantity>, QuantityRefusal>, filament_exact::ValueFundingError<E>> {
    evaluate_quantity_unit_with_funding(operation, limits, meter, before)
        .map(|result| result.map(|(outcome, _)| outcome))
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn evaluate_quantity_unit_native<E>(
    operation: QuantityOperation<'_>,
    limits: Limits,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
    legacy_identity_errors: bool,
) -> Result<QuantityUnitEvaluation, FundingFailure<E>> {
    let unit = match type_check_native(operation, funding)? {
        Ok(unit) => unit,
        Err(error) => return Ok(Err(QuantityRefusal::IllTyped(error))),
    };
    let unit = match IdentifiedUnit::new_native(unit, limits, funding) {
        Ok(unit) => unit,
        Err(IdentityFailure::Identity(error)) => return Ok(Err(QuantityRefusal::Identity(error))),
        Err(IdentityFailure::Funding(FundingFailure::Storage(error))) if legacy_identity_errors => {
            let requested = match error {
                crate::declaration::StorageFailure::Allocation(request)
                | crate::declaration::StorageFailure::Capacity(request) => request.amount(),
            };
            return Ok(Err(QuantityRefusal::Identity(
                IdentityRefusal::Allocation { requested },
            )));
        }
        Err(IdentityFailure::Funding(error)) => return Err(error),
    };
    let id = funding.unit_id(&unit.id)?;
    FundedStop::split(evaluate_native(operation, id, meter, funding))
        .map(|result| Ok((outcome_from_stop(result), unit)))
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
    meter: &mut Meter,
) -> Result<Outcome<Conversion>, IllTyped> {
    crate::native_funding::permitting(|funding| {
        convert_quantity_native(source, unit, target, meter, funding)
    })
}

/// Convert through the original Unit.* schedule and native stage owners.
/// # Errors
/// The outer error preserves the original caller/native failure. Ill-typing,
/// semantic refusal, undefined values and scalar limits retain their layer.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub fn convert_quantity_with_funding<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    meter: &mut Meter,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Conversion>, IllTyped>, filament_exact::ValueFundingError<E>> {
    convert_quantity_native(source, unit, target, meter, &NativeFunding::new(before))
        .map_err(FundingFailure::into_value)
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
pub(crate) fn convert_quantity_native<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &QuantityTarget,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Result<Outcome<Conversion>, IllTyped>, FundingFailure<E>> {
    if !source.unit.converts_to_native(unit, funding)? {
        return Ok(Err(ill_typed(IllTypedCause::IncompatibleDimensions)));
    }
    let target = match prepare_target_native(target, funding)? {
        Ok(target) => target,
        Err(error) => return Ok(Err(error)),
    };
    FundedStop::split(convert_native(source, unit, &target, meter, funding))
        .map(|result| Ok(outcome_from_stop(result)))
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn prepare_target_native<'a, E>(
    target: &'a QuantityTarget,
    funding: &NativeFunding<'_, E>,
) -> Result<Result<Target<'a>, IllTyped>, FundingFailure<E>> {
    funding.work(1)?;
    let target = match target {
        QuantityTarget::Exact => Target::Exact,
        QuantityTarget::Decimal(decimal) => Target::Decimal {
            decimal,
            inexact_conversion: false,
        },
        QuantityTarget::Integer { domain, rounding } => {
            return integer_target_native(domain, *rounding, false, funding)
        }
        QuantityTarget::Rational(domain) => Target::Rational(domain),
        QuantityTarget::Carried(carrier) => match carrier {
            QuantityCarrier::Decimal(decimal) => Target::Decimal {
                decimal,
                inexact_conversion: true,
            },
            QuantityCarrier::Integer { domain, rounding } => {
                return integer_target_native(domain, *rounding, true, funding)
            }
            QuantityCarrier::Rational(domain) => Target::Rational(domain),
        },
    };
    Ok(Ok(target))
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn integer_target_native<'a, E>(
    domain: &'a IntegerInterval,
    rounding: RoundingMode,
    inexact_conversion: bool,
    funding: &NativeFunding<'_, E>,
) -> Result<Result<Target<'a>, IllTyped>, FundingFailure<E>> {
    let lower = funding.integer(domain.lower())?;
    let upper = funding.integer(domain.upper())?;
    DecimalType::new_with_funding(lower, upper, 0, 0, rounding, &mut |request| {
        funding.request(request)
    })
    .map(|result| {
        result.map(|placement| Target::Integer {
            placement,
            domain,
            inexact_conversion,
        })
    })
    .map_err(NativeFunding::native_failure)
}

/// Compare two quantities of the identical unit under
/// `filament.value.accounting/v1` by their exact values mapped to the canonical
/// root, so affine units and negative composed scales compare by root value.
/// Operands of different dimensions or units are ill-typed and consume
/// nothing.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
pub fn compare_quantity(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    meter: &mut Meter,
) -> Result<Outcome<bool>, IllTyped> {
    crate::native_funding::permitting(|funding| {
        compare_quantity_native(operator, left, right, meter, funding)
    })
}

/// Compare resolved quantities through their original Unit.* schedule and the
/// original caller's native work, initialization and storage control.
/// # Errors
/// The outer error retains the first caller/native failure. Eligibility,
/// scalar resource exhaustion and semantic outcomes keep their original layer.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
pub fn compare_quantity_with_funding<E>(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    meter: &mut Meter,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, filament_exact::ValueFundingError<E>> {
    compare_quantity_native(
        operator,
        left,
        right,
        meter,
        &crate::native_funding::NativeFunding::new(before),
    )
    .map_err(crate::native_funding::FundingFailure::into_value)
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
pub(crate) fn compare_quantity_native<E>(
    operator: ComparisonOperator,
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::native_funding::FundingFailure<E>> {
    if let Err(error) = check_comparable_native(left.unit, right.unit, funding)? {
        return Ok(Err(error));
    }
    crate::native_funding::FundedStop::split(compare(left, right, meter, funding)).map(|result| {
        Ok(outcome_from_stop(
            result.map(|ordering| operator.holds(ordering)),
        ))
    })
}

fn ill_typed(cause: IllTypedCause) -> IllTyped {
    IllTyped { cause }
}

/// A kernel decimal-placement refusal as this evaluator's stop.
fn refused(refusal: Refusal) -> Stop {
    Stop::Refused(refusal)
}

/// One `unit.identity-read` per operand, each sized over the operands read so
/// far.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn read_identities_native<'a, E>(
    operands: impl IntoIterator<Item = UnitQuantity<'a>>,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<(), crate::native_funding::FundedStop<E>> {
    let mut bits = 0;
    funding.work(1)?;
    let mut operands = (1_u64..).zip(operands);
    loop {
        funding.work(1)?;
        let Some((read, operand)) = operands.next() else {
            return Ok(());
        };
        bits = operand.value().max_part_bits().max(bits);
        funding.charge(
            meter,
            Charge::new(ChargePoint::UnitIdentityRead)
                .size(LimitKind::ValueOccurrences, read)
                .size(LimitKind::IntegerBits, bits),
        )?;
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
pub(crate) fn rational_event_with_funding<E>(
    operation: RationalArithmetic<'_>,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Rational, crate::native_funding::FundedStop<E>> {
    use crate::native_funding::{FundedStop, NativeFunding};
    let bits =
        rational_arithmetic_bits_with_funding(operation, &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?;
    let charge = Charge::new(ChargePoint::UnitRationalArithmetic)
        .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    let result = match operation {
        RationalArithmetic::Add(left, right) => {
            left.add_with_funding(right, &mut |request| funding.request(request))
        }
        RationalArithmetic::Subtract(left, right) => {
            left.sub_with_funding(right, &mut |request| funding.request(request))
        }
        RationalArithmetic::Multiply(left, right) => {
            left.mul_with_funding(right, &mut |request| funding.request(request))
        }
        RationalArithmetic::Divide(left, right) => {
            return left
                .div_with_funding(right, &mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?
                .ok_or_else(|| FundedStop::Semantic(Stop::Undefined(Undefined::DivisionByZero)))
        }
        RationalArithmetic::Negate(value) => {
            value.neg_with_funding(&mut |request| funding.request(request))
        }
    };
    result
        .map_err(NativeFunding::native_failure)
        .map_err(FundedStop::Funding)
}

/// The direction an edge is traversed.
#[derive(Clone, Copy)]
enum Direction {
    /// `scale × v + offset`: multiply then add.
    Forward,
    /// `(v - offset) / scale`: subtract then divide.
    Reverse,
}

/// Charge one `unit.edge` per traversed edge, numbered across every root path
/// of the operation; every edge is charged before any rational event.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn charge_edges_native<E>(
    count: usize,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<(), crate::native_funding::FundedStop<E>> {
    funding.work(1)?;
    let mut edges = (1_u64..).take(count);
    loop {
        funding.work(1)?;
        let Some(edge) = edges.next() else { break };
        funding.charge(
            meter,
            Charge::new(ChargePoint::UnitEdge).size(LimitKind::UnitEdges, edge),
        )?;
    }
    Ok(())
}

/// Forward edges from a unit to its canonical root.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
fn to_root(
    unit: &QuantityUnit,
) -> impl ExactSizeIterator<Item = (&UnitEdge, Direction)> + DoubleEndedIterator {
    unit.path().iter().map(|edge| (edge, Direction::Forward))
}

/// `unit.target-domain` with no size amount for an unbounded exact rational
/// result, whose size its last rational event or identity read already
/// charged.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn charge_rational_target_native<E>(
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<(), FundedStop<E>> {
    funding.charge(meter, Charge::new(ChargePoint::UnitTargetDomain))
}

/// `unit.result-retain` of one result: `occ(result) = 1`. Integer conversion
/// has already paid for its retained scalar at `unit.target-domain`.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn charge_retain_native<E>(
    meter: &mut Meter,
    work_units: u64,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<(), crate::native_funding::FundedStop<E>> {
    let work = funding.constant_integer(i128::from(work_units))?;
    funding.charge(
        meter,
        Charge::new(ChargePoint::UnitResultRetain)
            .size(LimitKind::ValueOccurrences, 1)
            .work(work)
            .results(1),
    )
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
/// inner error preserves the original type-time cause order with no Meter.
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
        QuantityOperation::Power(base, exponent) => {
            base.value().is_zero() && exponent.is_negative()
        }
        QuantityOperation::Add(..)
        | QuantityOperation::Subtract(..)
        | QuantityOperation::Multiply(..) => false,
    };
    if undefined {
        return Err(Stop::Undefined(Undefined::DivisionByZero));
    }
    Ok(())
}

/// Evaluate a type-checked operation whose result unit has id `unit`.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn evaluate_native<E>(
    operation: QuantityOperation<'_>,
    unit: UnitId,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Quantity, FundedStop<E>> {
    funding.work(1)?;
    let (first, second) = match operation {
        QuantityOperation::Negate(a) | QuantityOperation::Power(a, _) => (a, None),
        QuantityOperation::Add(a, b)
        | QuantityOperation::Subtract(a, b)
        | QuantityOperation::Multiply(a, b)
        | QuantityOperation::Divide(a, b) => (a, Some(b)),
    };
    read_identities_native(core::iter::once(first).chain(second), meter, funding)?;
    funding.work(1)?;
    check_undefined(operation)?;
    let result = match operation {
        QuantityOperation::Negate(a) => Quantity::new(
            rational_event_with_funding(RationalArithmetic::Negate(a.value()), meter, funding)?,
            unit,
        ),
        QuantityOperation::Add(a, b) => Quantity::new(
            rational_event_with_funding(
                RationalArithmetic::Add(a.value(), b.value()),
                meter,
                funding,
            )?,
            unit,
        ),
        QuantityOperation::Subtract(a, b) => Quantity::new(
            rational_event_with_funding(
                RationalArithmetic::Subtract(a.value(), b.value()),
                meter,
                funding,
            )?,
            unit,
        ),
        QuantityOperation::Multiply(a, b) | QuantityOperation::Divide(a, b) => {
            let (left_edges, right_edges) = (to_root(a.unit), to_root(b.unit));
            let count = left_edges
                .len()
                .checked_add(right_edges.len())
                .ok_or(crate::declaration::StorageFailure::Capacity(
                    crate::declaration::StorageRequest::new(
                        usize::MAX,
                        crate::declaration::StorageUnit::Bytes,
                    ),
                ))
                .map_err(FundingFailure::from)?;
            charge_edges_native(count, meter, funding)?;
            let left = events_native(a.value(), left_edges, meter, funding)?;
            let right = events_native(b.value(), right_edges, meter, funding)?;
            let left = a.unit.in_compound_native(left, funding)?;
            let right = b.unit.in_compound_native(right, funding)?;
            let value = if matches!(operation, QuantityOperation::Multiply(..)) {
                rational_event_with_funding(
                    RationalArithmetic::Multiply(&left, &right),
                    meter,
                    funding,
                )?
            } else {
                rational_event_with_funding(
                    RationalArithmetic::Divide(&left, &right),
                    meter,
                    funding,
                )?
            };
            Quantity::new(value, unit)
        }
        QuantityOperation::Power(a, exponent) => {
            let edges = to_root(a.unit);
            charge_edges_native(edges.len(), meter, funding)?;
            let base = events_native(a.value(), edges, meter, funding)?;
            let base = a.unit.in_compound_native(base, funding)?;
            Quantity::new(
                power_native(&base, exponent, meter, funding)?
                    .ok_or(Stop::Undefined(Undefined::DivisionByZero))?,
                unit,
            )
        }
    };
    charge_rational_target_native(meter, funding)?;
    charge_retain_native(meter, 1, funding)?;
    Ok(result)
}

/// The two rational events of each edge, in traversal order.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-5")]
fn events_native<'a, E>(
    value: &Rational,
    edges: impl IntoIterator<Item = (&'a UnitEdge, Direction)>,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Rational, crate::native_funding::FundedStop<E>> {
    let mut current = funding.rational(value)?;
    funding.work(1)?;
    let mut edges = edges.into_iter();
    loop {
        funding.work(1)?;
        let Some((edge, direction)) = edges.next() else {
            return Ok(current);
        };
        current = match direction {
            Direction::Forward => {
                let scaled = rational_event_with_funding(
                    RationalArithmetic::Multiply(&current, edge.scale()),
                    meter,
                    funding,
                )?;
                rational_event_with_funding(
                    RationalArithmetic::Add(&scaled, edge.offset()),
                    meter,
                    funding,
                )?
            }
            Direction::Reverse => {
                let shifted = rational_event_with_funding(
                    RationalArithmetic::Subtract(&current, edge.offset()),
                    meter,
                    funding,
                )?;
                rational_event_with_funding(
                    RationalArithmetic::Divide(&shifted, edge.scale()),
                    meter,
                    funding,
                )?
            }
        };
    }
}

/// Charge the powered result's exact size before computing it. `0^0` is one;
/// `None` is a zero base under a negative exponent, which `check_undefined`
/// has already refused.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn power_native<E>(
    base: &Rational,
    exponent: &Integer,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Option<Rational>, FundedStop<E>> {
    let absolute = funding.numeric(|reservation| exponent.abs_reserved(reservation))?;
    let max_parts = funding.constant_integer(i128::from(base.max_part_bits()))?;
    let bits = funding.numeric(|reservation| absolute.mul_reserved(&max_parts, reservation))?;
    let one = funding.constant_integer(1)?;
    let bits = if bits
        .compare_with_funding(&one, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
        .is_lt()
    {
        one
    } else {
        bits
    };
    let charge = Charge::new(ChargePoint::UnitRationalArithmetic)
        .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
            funding.request(request)
        })
        .map_err(NativeFunding::native_failure)?;
    funding.charge(meter, charge)?;
    base.pow_with_funding(exponent, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)
        .map_err(FundedStop::Funding)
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

/// `source → root → target` in full, with no shortcut and no operation event.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
#[cfg(test)]
fn convert(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &Target<'_>,
    meter: &mut Meter,
) -> Result<Conversion, Stop> {
    crate::native_funding::semantic_permitting(|funding| {
        convert_native(source, unit, target, meter, funding)
    })
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn convert_native<E>(
    source: UnitQuantity<'_>,
    unit: &QuantityUnit,
    target: &Target<'_>,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Conversion, FundedStop<E>> {
    read_identities_native([source], meter, funding)?;
    funding.work(1)?;
    let source_edges = to_root(source.unit);
    let target_edges = unit
        .path()
        .iter()
        .rev()
        .map(|edge| (edge, Direction::Reverse));
    let count = source_edges
        .len()
        .checked_add(target_edges.len())
        .ok_or(crate::declaration::StorageFailure::Capacity(
            crate::declaration::StorageRequest::new(
                usize::MAX,
                crate::declaration::StorageUnit::Bytes,
            ),
        ))
        .map_err(FundingFailure::from)?;
    charge_edges_native(count, meter, funding)?;
    let canonical = events_native(source.value(), source_edges, meter, funding)?;
    funding.work(1)?;
    let canonical = match (source.unit, unit) {
        (QuantityUnit::Declared(_), QuantityUnit::Compound(_)) => {
            source.unit.in_compound_native(canonical, funding)?
        }
        (QuantityUnit::Compound(_), QuantityUnit::Declared(target)) => canonical
            .div_with_funding(target.coherence(), &mut |request| funding.request(request))
            .map_err(NativeFunding::native_failure)?
            .ok_or_else(|| FundedStop::Semantic(Stop::Undefined(Undefined::DivisionByZero)))?,
        _ => canonical,
    };
    let exact = events_native(&canonical, target_edges, meter, funding)?;
    let value = match target {
        Target::Exact => {
            charge_rational_target_native(meter, funding)?;
            charge_retain_native(meter, 1, funding)?;
            ConvertedValue::Exact(exact)
        }
        Target::Rational(domain) => {
            let bits = funding.constant_integer(i128::from(exact.max_part_bits()))?;
            let charge = Charge::new(ChargePoint::UnitTargetDomain)
                .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
                    funding.request(request)
                })
                .map_err(NativeFunding::native_failure)?;
            funding.charge(meter, charge)?;
            if !domain
                .contains_with_funding(&exact, &mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?
            {
                let target = domain
                    .refusal_target_with_funding(&mut |request| funding.request(request))
                    .map_err(NativeFunding::native_failure)?;
                return Err(FundedStop::Semantic(Stop::Refused(
                    Refusal::RationalOutOfDomain { target },
                )));
            }
            charge_retain_native(meter, 1, funding)?;
            ConvertedValue::Exact(exact)
        }
        Target::Decimal {
            decimal,
            inexact_conversion,
        } => {
            let placed = place_native(
                &exact,
                decimal,
                Retained::Decimal,
                *inexact_conversion,
                meter,
                funding,
            )?;
            let admitted = placed
                .admit_with_funding(&mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?
                .map_err(|refusal| FundedStop::Semantic(refused(refusal)))?;
            charge_retain_native(meter, 1, funding)?;
            let retained = admitted
                .retain_with_funding(&mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?;
            ConvertedValue::Decimal(retained)
        }
        Target::Integer {
            placement,
            domain,
            inexact_conversion,
        } => {
            let placed = place_native(
                &exact,
                placement,
                Retained::Integer(domain),
                *inexact_conversion,
                meter,
                funding,
            )?;
            let admitted = match placed
                .admit_with_funding(&mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?
            {
                Ok(admitted) => admitted,
                Err(_) => return Err(integer_domain_refusal(domain, funding)?),
            };
            funding.work(1)?;
            let (coefficient, loss) = admitted.into_integer().ok_or_else(|| {
                FundedStop::Semantic(Stop::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::ExpectedIntegerPlacement,
                }))
            })?;
            let value = match domain
                .admit_with_funding(coefficient, &mut |request| funding.request(request))
                .map_err(NativeFunding::native_failure)?
            {
                Ok(value) => value,
                Err(_) => return Err(integer_domain_refusal(domain, funding)?),
            };
            charge_retain_native(meter, 0, funding)?;
            ConvertedValue::Integer { value, loss }
        }
    };
    let source = funding.numeric(|budget| source.quantity.try_clone_with_budget(budget))?;
    let unit = unit.copy_native(funding)?;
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
    funding: &NativeFunding<'_, E>,
) -> Result<FundedStop<E>, FundingFailure<E>> {
    let target = domain
        .refusal_target_with_funding(&mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?;
    Ok(FundedStop::Semantic(Stop::Refused(
        Refusal::IntegerOutOfDomain { target },
    )))
}

/// The representation a placed coefficient is retained as, which selects the
/// size amounts of its `unit.target-domain` charge.
#[derive(Clone, Copy)]
enum Retained<'a> {
    /// A decimal: `integer_bits` and `decimal_digits` of the coefficient.
    Decimal,
    /// An integer of the declared domain: `integer_bits` of the rounded
    /// integer only.
    Integer(&'a IntegerInterval),
}

/// Place `exact` at the decimal target's scale and charge
/// `unit.target-domain` with the analytically sized retained coefficient
/// before materializing it. Strict `exact` refuses before the charge.
#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn place_native<E>(
    exact: &Rational,
    decimal: &DecimalType,
    retained: Retained<'_>,
    inexact_conversion: bool,
    meter: &mut Meter,
    funding: &NativeFunding<'_, E>,
) -> Result<Placed, FundedStop<E>> {
    let placement = match decimal
        .placement_with_funding(exact, &mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
    {
        Ok(placement) => placement,
        Err(refusal) => {
            return Err(placement_refusal_native(
                refusal,
                retained,
                inexact_conversion,
                funding,
            )?)
        }
    };
    let numerator = exact.numerator();
    let charge = Charge::new(ChargePoint::UnitTargetDomain);
    let charge = match retained {
        Retained::Decimal => {
            let scale = u64::from(decimal.max_scale());
            let bits =
                sbits_with_funding(numerator, scale, &mut |request| funding.request(request))
                    .map_err(NativeFunding::native_failure)?;
            let charge = charge
                .exact_size_with_funding(LimitKind::IntegerBits, bits, &mut |request| {
                    funding.request(request)
                })
                .map_err(NativeFunding::native_failure)?;
            let digits =
                sdigits_with_funding(numerator, scale, &mut |request| funding.request(request))
                    .map_err(NativeFunding::native_failure)?;
            charge
                .exact_size_with_funding(LimitKind::DecimalDigits, digits, &mut |request| {
                    funding.request(request)
                })
                .map_err(NativeFunding::native_failure)?
        }
        Retained::Integer(_) => charge.size(LimitKind::IntegerBits, numerator.magnitude_bits()),
    };
    funding.charge(meter, charge)?;
    match placement
        .materialize_with_funding(&mut |request| funding.request(request))
        .map_err(NativeFunding::native_failure)?
    {
        Ok(placed) => Ok(placed),
        Err(refusal) => Err(placement_refusal_native(
            refusal,
            retained,
            inexact_conversion,
            funding,
        )?),
    }
}

#[implements("FR-137-AC-2", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn placement_refusal_native<E>(
    refusal: Refusal,
    retained: Retained<'_>,
    inexact_conversion: bool,
    funding: &NativeFunding<'_, E>,
) -> Result<FundedStop<E>, FundingFailure<E>> {
    let refusal = match refusal {
        Refusal::InexactDecimal { target } => {
            let target = match retained {
                Retained::Decimal => target,
                Retained::Integer(domain) => InexactTarget::Integer(
                    domain
                        .refusal_target_with_funding(&mut |request| funding.request(request))
                        .map_err(NativeFunding::native_failure)?,
                ),
            };
            if inexact_conversion {
                Refusal::InexactConversion { target }
            } else {
                Refusal::InexactDecimal { target }
            }
        }
        refusal => refusal,
    };
    Ok(FundedStop::Semantic(refused(refusal)))
}

/// The top-level equality and ordering schedule: both root paths, left then
/// right, with no operation event and no `unit.target-domain`.
#[implements("FR-137-AC-1", "FR-137-AC-2", "FR-137-AC-6")]
fn compare<E>(
    left: UnitQuantity<'_>,
    right: UnitQuantity<'_>,
    meter: &mut Meter,
    funding: &crate::native_funding::NativeFunding<'_, E>,
) -> Result<Ordering, crate::native_funding::FundedStop<E>> {
    read_identities_native([left, right], meter, funding)?;
    funding.work(1)?;
    let (left_edges, right_edges) = (to_root(left.unit), to_root(right.unit));
    let count = left_edges
        .len()
        .checked_add(right_edges.len())
        .ok_or(crate::declaration::StorageFailure::Capacity(
            crate::declaration::StorageRequest::new(
                usize::MAX,
                crate::declaration::StorageUnit::Bytes,
            ),
        ))
        .map_err(crate::native_funding::FundingFailure::from)?;
    charge_edges_native(count, meter, funding)?;
    let left = events_native(left.value(), left_edges, meter, funding)?;
    let right = events_native(right.value(), right_edges, meter, funding)?;
    charge_retain_native(meter, 1, funding)?;
    left.compare_with_funding(&right, &mut |request| funding.request(request))
        .map_err(crate::native_funding::NativeFunding::native_failure)
        .map_err(crate::native_funding::FundedStop::from)
}

#[cfg(test)]
mod checked_invariant_tests {
    use super::*;
    use crate::unit::{DimensionNode, NominalDeclaration, UnitNode};
    use filament_exact::ScalarLimits;
    use ix_trace_rs::trace;

    fn test_meter() -> Meter {
        Meter::new(ScalarLimits {
            integer_bits: 1024,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 1024,
            text_scalars: 1024,
            normalized_scalars: 1024,
            unit_edges: 1024,
            value_occurrences: 1024,
            work_units: 1024,
            result_units: 1024,
            projection_bytes: 0,
        })
    }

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
        let mut meter = test_meter();

        let outcome = evaluate_quantity(QuantityOperation::Negate(operand), &mut meter).unwrap();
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
            let mut meter = test_meter();
            let outcome =
                evaluate_quantity(QuantityOperation::Negate(operand), &mut meter).unwrap();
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
        let mut meter = test_meter();

        assert_eq!(
            evaluate_quantity(QuantityOperation::Negate(operand), &mut meter),
            Err(QuantityRefusal::IllTyped(ill_typed(
                IllTypedCause::AffineUnitArithmetic
            )))
        );
        assert_eq!(meter, test_meter());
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
        let mut meter = test_meter();
        let converted = convert(
            table.resolve(&value).unwrap(),
            &unit,
            &Target::Rational(&domain),
            &mut meter,
        )
        .unwrap();
        assert_eq!(
            converted.value,
            ConvertedValue::Exact(value.magnitude().clone())
        );

        let out_of_range = Quantity::new(
            Rational::from_integer(Integer::from(8_i64)),
            value.unit().clone(),
        );
        let mut meter = test_meter();
        assert!(matches!(
            convert(
                table.resolve(&out_of_range).unwrap(),
                &unit,
                &Target::Rational(&domain),
                &mut meter,
            ),
            Err(Stop::Refused(Refusal::RationalOutOfDomain { .. }))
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
        let mut meter = Meter::new(ScalarLimits {
            integer_bits: 1024,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 1024,
            text_scalars: 1024,
            normalized_scalars: 1024,
            unit_edges: 1024,
            value_occurrences: 1024,
            work_units: 1024,
            result_units: 1024,
            projection_bytes: 0,
        });
        assert!(matches!(
            convert(
                table.resolve(&quantity).unwrap(),
                &unit,
                &target,
                &mut meter
            ),
            Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ExpectedIntegerPlacement
            }))
        ));
    }
}
