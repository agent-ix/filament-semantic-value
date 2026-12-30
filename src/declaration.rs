// SPDX-License-Identifier: AGPL-3.0-or-later
//! The QSpec FR-143 declared record, tuple, union and model object-type registry, and
//! the QSpec FR-149 checked equality layer over it.
//!
//! It owns the registry (`TypeEnvironment`, `ObjectTypeDeclaration`,
//! `CompositeDeclaration`, `CompositeShape`, `InvalidDeclaration`,
//! `RecursionEdges`, `DeclarationCause`) and the check-level equality layer
//! (`EqualityOperator`, `EqualityOperand`, `EqualitySchedule`,
//! `CheckedEquality`, `TypeEnvironment::check_equality`,
//! `admits_equality_conversion`, `operand_value`). The environment also
//! carries the package's quantity [`UnitTable`], since a `ValueType::Quantity`
//! names its unit only by id. None of these are kernel types, so they live here,
//! over `filament_exact`'s own `Value`/`ValueType`, where a compiler and a backend
//! share them. An object type's operations carry the domain package's effect
//! frame, a caller's model type, so they stay with the caller beside the
//! environment, and a reached [`TypeEnvironmentLimits`] ceiling is this
//! module's own [`EnvironmentLimit`], which a compiler stage maps to its
//! stage limit.
//!
//! The equality layer lives here because it is parameterized over a
//! `TypeEnvironment` and a checked `ValueType`. The occurrence-pair walk it
//! schedules is [`filament_exact::planned_equality`], called directly by
//! `CheckedEquality::run`, which takes the verdict from its evaluation. The
//! kernel's own `plan_pairs` is `pub(crate)` there, and this layer never needs
//! the lower-level pair count that an evaluator gets straight from
//! `filament_exact::member_equal`.
//!
//! [`FieldDeclaration`], [`Component`], [`ConstructionCause`] and
//! [`ConstructionRefusal`] are not kernel types: a field is identified here by
//! its declared *name* (a `str`-keyed lookup, `match_names`/`fill_slots`), not by
//! the kernel's opaque `MemberId` (`filament_exact::FieldDeclaration`'s own key).
//! `ConstructionCause` also carries `UnknownDeclaration`, which the kernel's own
//! `ConstructionCause` has no need of: the kernel's `record`/`tuple` take their
//! declared shape directly, with no registry lookup to fail, while this module's
//! `TypeEnvironment::record`/`tuple`/`evaluate_record`/`evaluate_tuple` look a
//! `NodeKey` up in the registry first and must report that lookup's own failure.
//! Because of this, `TypeEnvironment` cannot call the kernel's checked
//! `record`/`tuple` constructors either (they need the kernel's `MemberId`-keyed
//! `FieldDeclaration`); it does its own name-keyed checking through
//! `fill_slots`/`match_names`, and then calls the kernel's trusted, unchecked
//! [`from_admitted_slots`] to materialize the result -- mirroring
//! `filament_exact::OptionValue::from_admitted`'s identical bypass role.
//!
//! FSL FR-089-AC-6: kernel `ValueType::admits` refuses every
//! `(ValueType::Population, Value::Population)` pair outright -- the
//! declared-maximum comparison (FSL FR-089-AC-5) is the caller layer's own check.
//! `Population` is QSpec FR-153's own restriction: it is never nested inside a
//! record field, tuple position, option payload or collection element (every
//! such context is refused earlier, at declaration admission, by
//! `TypeEnvironment::walk_type_refusal`), so none of this module's `admits()`
//! calls (`fill_slots`'s field check) ever receive a `Population` pair; only an
//! evaluator's top-level parameter-admission loop needs the FSL FR-089-AC-5
//! compensation, since `Population<T>[N]` is reachable there directly as a bare
//! parameter type.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use filament_exact::{
    compare_shifted, Bounds, CheckedInvariantCause, ComparisonOperator, Decimal, DecimalOperation,
    DecimalType, IllTyped, IllTypedCause, Integer, Outcome, Presence, Quantity, Rational, Refusal,
    Stop, StorageBudget, UnitId,
};
use filament_exact::{from_admitted_slots, Deferred, FieldValue, Value, ValueType};

use crate::enumeration::EnumMemberIndex;
use crate::quantity::{ConvertedValue, QuantityTarget, UnitScope, UnitTable};
use crate::scratch::Scratch;
use core::alloc::Layout;
use core::fmt;
use filament_exact::CollectionKind;
use filament_exact::EffectiveId;
use filament_exact::EnumShape;
use filament_exact::NodeKey;
use filament_exact::{Identifier, UnionMember, VariantId};
use ix_trace_rs::implements;

use crate::supplied_membership::{
    InvalidMembershipCause, MembershipLocus, MembershipPart, MembershipPathArena,
    SuppliedAdmissionError, SuppliedMembershipBudget,
};

mod admitted;
pub(crate) use admitted::materialize_admitted;
pub use admitted::{
    AdmittedEqualityDecision, EqualityDecisionDescriptor, EqualityEnumDeclarationDescriptor,
    EqualityEnumMemberDescriptor, EqualityUnitDescriptor, EqualityUnitEdgeDescriptor,
    EqualityUnitForm,
};

mod membership;

/// One object-type field's identity: the object type that declares it and
/// its declared name (QSpec FR-151 field redefinition names its target this way).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FieldRef {
    /// The declaring object type's effective identity.
    pub owner: EffectiveId,
    /// The field's declared name.
    pub name: String,
}

impl FieldRef {
    /// The field `name` declared by the object type `owner`.
    pub fn new(owner: EffectiveId, name: impl Into<String>) -> Self {
        Self {
            owner,
            name: name.into(),
        }
    }
}

/// A declaration-owned named field; its identity is (declaration key, name).
#[derive(Debug, Eq, PartialEq)]
pub struct FieldDeclaration {
    name: String,
    value_type: ValueType,
    presence: Presence,
    /// The inherited field this one redefines (QSpec FR-151
    /// `filament.model.normalize.redefine/v1`), if any. Only an object-type
    /// field may carry one.
    redefines: Option<FieldRef>,
}

impl AsRef<FieldDeclaration> for FieldDeclaration {
    fn as_ref(&self) -> &FieldDeclaration {
        self
    }
}

impl FieldDeclaration {
    /// The field `name: value_type` or `name: value_type?`.
    pub fn new(name: impl Into<String>, value_type: ValueType, presence: Presence) -> Self {
        Self {
            name: name.into(),
            value_type,
            presence,
            redefines: None,
        }
    }

    /// This field, redefining the inherited field `target` (QSpec FR-151): the
    /// producer copies the domain package's own `redefines` link, which
    /// phase-4 normalization has already checked. In every object type that
    /// inherits both, `target` is hidden and this field takes its one slot.
    #[must_use]
    pub fn with_redefines(mut self, target: FieldRef) -> Self {
        self.redefines = Some(target);
        self
    }

    /// The inherited field this one redefines, if any.
    pub fn redefines(&self) -> Option<&FieldRef> {
        self.redefines.as_ref()
    }

    /// Copy this declaration under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            name: scratch.text(&self.name)?,
            value_type: self
                .value_type
                .checked_copy(scratch.bounds(), scratch.storage())?,
            presence: self.presence,
            redefines: self
                .redefines
                .as_ref()
                .map(|target| try_clone_field_ref(target, scratch))
                .transpose()?,
        })
    }

    /// The field identifier.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared value type.
    pub fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// Whether the field was declared with `?`.
    pub fn presence(&self) -> Presence {
        self.presence
    }
}

/// A record field in a record value expression. Omitting a `?` field
/// constructs `absent`.
pub enum FieldExpression<'a> {
    /// `f: e`.
    Evaluate(Deferred<'a>),
    /// `f: null`.
    Null,
}

impl fmt::Debug for FieldExpression<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evaluate(_) => formatter.write_str("Evaluate(..)"),
            Self::Null => formatter.write_str("Null"),
        }
    }
}

/// Where a construction refusal originates.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Component {
    /// The composite value as a whole (its declaration or arity).
    Value,
    /// A named record field or object attribute.
    Field(String),
    /// A zero-based tuple position.
    Position(usize),
    /// A zero-based collection occurrence in source order.
    Element(usize),
    /// An option payload.
    Payload,
}

/// Why a construction is `refused { code: ill_typed }`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConstructionCause {
    /// The declaration is not a record or tuple of the environment, or has
    /// the other shape.
    UnknownDeclaration,
    /// A required field is omitted.
    MissingField,
    /// A supplied field is not declared.
    UndeclaredField,
    /// A field is supplied twice.
    DuplicateField,
    /// `null` is supplied for a required field.
    NullForRequiredField,
    /// A tuple call has another argument count than its declared arity.
    WrongArity {
        /// Declared arity.
        declared: usize,
        /// Supplied arguments.
        supplied: usize,
    },
    /// A value that is not a member of the declared type.
    TypeMismatch,
}

/// A typed construction refusal at its originating component.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("construction refused at {component:?}: {cause:?}")]
pub struct ConstructionRefusal {
    /// The originating component.
    pub component: Component,
    /// The typed cause.
    pub cause: ConstructionCause,
}

impl ConstructionRefusal {
    /// The `refused { code }` spelling.
    pub const CODE: &'static str = IllTyped::CODE;
}

/// Why a construction produced no value: a refusal naming its component, or
/// the kernel stop (cancellation, a bound or an allocator denial) unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConstructionError {
    /// The construction is refused.
    Refused(ConstructionRefusal),
    /// The construction stopped.
    Stopped(Stop),
}

impl From<ConstructionRefusal> for ConstructionError {
    fn from(refusal: ConstructionRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<Stop> for ConstructionError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<StorageFailure> for ConstructionError {
    fn from(failure: StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

/// Why filling a slot stopped, inside the crate: a refusal of one component,
/// or a kernel stop.
pub(crate) enum SlotRefusal {
    Invalid(ConstructionRefusal),
    Stopped(Stop),
}

impl From<Stop> for SlotRefusal {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<StorageFailure> for SlotRefusal {
    fn from(failure: StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

impl From<SlotRefusal> for ConstructionError {
    fn from(refusal: SlotRefusal) -> Self {
        match refusal {
            SlotRefusal::Invalid(refusal) => Self::Refused(refusal),
            SlotRefusal::Stopped(stop) => Self::Stopped(stop),
        }
    }
}

/// Refuse construction of `component` with `cause`.
fn refuse<T>(component: Component, cause: ConstructionCause) -> Result<T, ConstructionRefusal> {
    Err(ConstructionRefusal { component, cause })
}

/// Index supplied entries by declared name, refusing an undeclared or
/// repeated name. This module's own `TypeEnvironment::evaluate_record` uses
/// it to match supplied `FieldExpression`s to declared fields the same way
/// [`fill_slots`] matches supplied `FieldValue`s.
#[implements("FR-106-AC-16", "FR-106-AC-17")]
pub(crate) fn match_names<'n, F: AsRef<FieldDeclaration>, T>(
    declared: &[F],
    supplied: Vec<(&'n str, T)>,
    scratch: &Scratch<'_>,
) -> Result<OrderedIndex<&'n str, T>, SlotRefusal> {
    let mut by_name = OrderedIndex::default();
    let mut supplied = supplied.into_iter();
    loop {
        scratch.poll()?;
        let Some((name, entry)) = supplied.next() else {
            break;
        };
        let mut known = false;
        for field in declared {
            scratch.poll()?;
            if scratch.compare(field.as_ref().name.as_str(), name)?.is_eq() {
                known = true;
                break;
            }
        }
        if !known {
            return Err(field_refusal(
                name,
                ConstructionCause::UndeclaredField,
                scratch,
            ));
        }
        if scratch.insert(&mut by_name, name, entry)?.is_some() {
            return Err(field_refusal(
                name,
                ConstructionCause::DuplicateField,
                scratch,
            ));
        }
    }
    Ok(by_name)
}

/// The refusal of the field `field`, its name copied within the storage bound.
#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn field_refusal(field: &str, cause: ConstructionCause, scratch: &Scratch<'_>) -> SlotRefusal {
    match scratch.text(field) {
        Ok(name) => SlotRefusal::Invalid(ConstructionRefusal {
            component: Component::Field(name),
            cause,
        }),
        Err(stop) => SlotRefusal::Stopped(stop),
    }
}

/// Declaration-ordered slots of a record or object from supplied fields. An
/// object's `declared` is its type's effective attribute set
/// ([`TypeEnvironment::attributes`]), so an inherited field has a slot. A
/// present value must be admitted by its field's type under `types`'
/// conformance ([`TypeEnvironment::admits`]).
#[implements("FR-106-AC-16", "FR-106-AC-17")]
pub fn fill_slots<F: AsRef<FieldDeclaration>, D: IntoIterator<Item = F>>(
    types: &TypeEnvironment,
    declared: D,
    supplied: Vec<(&str, FieldValue)>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Box<[FieldValue]>, ConstructionError> {
    let scratch = Scratch::new(bounds, storage);
    let mut fields = Vec::new();
    for field in declared {
        scratch.push(&mut fields, field)?;
    }
    fill_slots_in(types, &fields, supplied, &scratch)
        .map(Vec::into_boxed_slice)
        .map_err(ConstructionError::from)
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
pub(crate) fn fill_slots_in<F: AsRef<FieldDeclaration>>(
    types: &TypeEnvironment,
    declared: &[F],
    supplied: Vec<(&str, FieldValue)>,
    scratch: &Scratch<'_>,
) -> Result<Vec<FieldValue>, SlotRefusal> {
    let mut by_name = match_names(declared, supplied, scratch)?;
    let mut slots = scratch.vector(declared.len())?;
    for field in declared {
        scratch.poll()?;
        let field = field.as_ref();
        let slot = by_name
            .remove_with_comparison(
                &field.name.as_str(),
                &mut |_| scratch.poll(),
                &mut |left, right| scratch.compare(left, right),
            )?
            .unwrap_or(FieldValue::Absent);
        match (&slot, field.presence) {
            (FieldValue::Absent, Presence::Required) => {
                return Err(field_refusal(
                    &field.name,
                    ConstructionCause::MissingField,
                    scratch,
                ))
            }
            (FieldValue::Null, Presence::Required) => {
                return Err(field_refusal(
                    &field.name,
                    ConstructionCause::NullForRequiredField,
                    scratch,
                ))
            }
            (FieldValue::Present(value), _) => {
                match types.admits_for_closure(&field.value_type, value, scratch) {
                    Ok(()) => {}
                    Err(SlotRefusal::Invalid(refusal)) => {
                        return Err(field_refusal(&field.name, refusal.cause, scratch));
                    }
                    Err(stopped @ SlotRefusal::Stopped(_)) => return Err(stopped),
                }
            }
            (FieldValue::Absent | FieldValue::Null, _) => {}
        }
        scratch.push(&mut slots, slot)?;
    }
    Ok(slots)
}

/// Build a composite value of `declaration` from already name-checked
/// slots, through the kernel's trusted
/// [`from_admitted_slots`](filament_exact::from_admitted_slots) bypass: this
/// module's `TypeEnvironment` construction methods have already checked
/// every slot against its own declared shape, so no second, kernel-side
/// check is needed (and the kernel's own checked `record`/`tuple` are not
/// reachable here, since they take `MemberId`-keyed declarations this
/// module does not have -- see the module doc comment).
fn composite(
    declaration: NodeKey,
    slots: Box<[FieldValue]>,
    scratch: &Scratch<'_>,
) -> Result<Value, Stop> {
    match from_admitted_slots(declaration, slots, scratch.bounds(), scratch.storage()) {
        Outcome::Completed(value) => Ok(value),
        Outcome::Stopped(stop) => Err(stop),
    }
}

/// One resolved union member's topology, optionally sealed to a verified identity.
/// Names and position types are available before canonical declaration lowering.
#[derive(Debug, Eq, PartialEq)]
pub struct UnionMemberDeclaration {
    identity: UnionMemberIdentity,
    positions: Vec<ValueType>,
}

#[derive(Debug, Eq, PartialEq)]
enum UnionMemberIdentity {
    Resolved(Identifier),
    Verified(UnionMember),
}

impl UnionMemberDeclaration {
    /// Resolve an authored member without granting runtime value admission.
    pub fn resolved(identifier: Identifier, positions: Vec<ValueType>) -> Self {
        Self {
            identity: UnionMemberIdentity::Resolved(identifier),
            positions,
        }
    }

    /// Retain an already verified declaration/key/identifier triple and its
    /// declared payload types for a final-keyed checked-package declaration.
    /// Environment admission checks ownership, completeness and duplicates.
    pub fn from_verified(member: UnionMember, positions: Vec<ValueType>) -> Self {
        Self {
            identity: UnionMemberIdentity::Verified(member),
            positions,
        }
    }

    /// The exact authored identifier, available before member-key verification.
    pub fn identifier(&self) -> &str {
        match &self.identity {
            UnionMemberIdentity::Resolved(identifier) => identifier.as_str(),
            UnionMemberIdentity::Verified(member) => member.identifier(),
        }
    }

    /// The authoritative binding, absent until the entire union is sealed.
    pub fn member(&self) -> Option<&UnionMember> {
        match &self.identity {
            UnionMemberIdentity::Resolved(_) => None,
            UnionMemberIdentity::Verified(member) => Some(member),
        }
    }

    /// Payload types in declared position order, empty for a nullary member.
    pub fn positions(&self) -> &[ValueType] {
        &self.positions
    }

    /// Copy this member under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        scratch.poll()?;
        let identity = match &self.identity {
            UnionMemberIdentity::Resolved(identifier) => {
                UnionMemberIdentity::Resolved(identifier.clone())
            }
            UnionMemberIdentity::Verified(member) => UnionMemberIdentity::Verified(member.clone()),
        };
        Ok(Self {
            identity,
            positions: copy_types(&self.positions, scratch)?,
        })
    }
}

/// The shape of a composite declaration.
#[derive(Debug, Eq, PartialEq)]
pub enum CompositeShape {
    /// A record with fields in declaration order.
    Record(Vec<FieldDeclaration>),
    /// A tuple of exactly these position types.
    Tuple(Vec<ValueType>),
    /// Resolved union members in declaration order, with optional verified bindings.
    Union(Vec<UnionMemberDeclaration>),
}

/// A record, tuple or union declaration with its producer-assigned node key and
/// optional direct composite supertypes.
#[derive(Debug, Eq, PartialEq)]
pub struct CompositeDeclaration {
    key: NodeKey,
    name: String,
    shape: CompositeShape,
    /// Direct composite supertypes, kept in producer order.
    supertypes: Vec<NodeKey>,
}

impl CompositeDeclaration {
    /// The declaration `name` with node key `key`.
    pub fn new(key: NodeKey, name: impl Into<String>, shape: CompositeShape) -> Self {
        Self {
            key,
            name: name.into(),
            shape,
            supertypes: Vec::new(),
        }
    }

    /// Declares the direct composite supertypes of this record or tuple.
    /// Each key must identify another admitted composite declaration.
    pub fn with_supertypes(mut self, supertypes: Vec<NodeKey>) -> Self {
        self.supertypes = supertypes;
        self
    }

    /// The declaration node key.
    pub fn key(&self) -> NodeKey {
        self.key.clone()
    }

    /// The declaration node key by reference.
    #[implements("FR-113-AC-18")]
    fn key_ref(&self) -> &NodeKey {
        &self.key
    }

    /// The declared name, used only to name refusals.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared shape.
    pub fn shape(&self) -> &CompositeShape {
        &self.shape
    }

    /// The directly declared composite supertypes, in declaration order.
    pub fn supertypes(&self) -> &[NodeKey] {
        &self.supertypes
    }

    /// Copy this declaration under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        let shape = match &self.shape {
            CompositeShape::Record(fields) => {
                let mut copied = scratch.vector(fields.len())?;
                for field in fields {
                    let field = field.copy_in(scratch)?;
                    scratch.push(&mut copied, field)?;
                }
                CompositeShape::Record(copied)
            }
            CompositeShape::Tuple(positions) => {
                CompositeShape::Tuple(copy_types(positions, scratch)?)
            }
            CompositeShape::Union(members) => {
                let mut copied = scratch.vector(members.len())?;
                for member in members {
                    let member = member.copy_in(scratch)?;
                    scratch.push(&mut copied, member)?;
                }
                CompositeShape::Union(copied)
            }
        };
        let mut supertypes = scratch.vector(self.supertypes.len())?;
        for supertype in &self.supertypes {
            let supertype = scratch.node(supertype)?;
            scratch.push(&mut supertypes, supertype)?;
        }
        Ok(Self {
            key: scratch.node(&self.key)?,
            name: scratch.text(&self.name)?,
            shape,
            supertypes,
        })
    }
}

/// A model object type exported by a bound model, with its attributes. It is
/// keyed by its effective-declaration identity, the identity a
/// `Reference<T>` value's type component carries (QSpec FR-143), which `model`
/// computes over the domain package's effective view -- never a checked
/// node id.
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectTypeDeclaration {
    key: EffectiveId,
    name: String,
    attributes: Vec<FieldDeclaration>,
    /// Every directly declared supertype (QSpec FR-151/FR-152/FR-153
    /// generalization), empty unless [`Self::with_supertypes`] sets it.
    supertypes: Vec<EffectiveId>,
}

impl ObjectTypeDeclaration {
    /// The object type `name` with declaration identity `key`, declaring no
    /// supertype. See [`Self::with_supertypes`] to declare them.
    pub fn new(
        key: EffectiveId,
        name: impl Into<String>,
        attributes: Vec<FieldDeclaration>,
    ) -> Self {
        Self {
            key,
            name: name.into(),
            attributes,
            supertypes: Vec::new(),
        }
    }

    /// Declares this object type's own direct supertypes: every key supplied
    /// here must itself name a declared object type, and the whole supertypes
    /// graph must be acyclic when [`TypeEnvironment::bounded`] admits them.
    /// Consumes and returns `self` so every existing [`Self::new`] call site is
    /// unaffected.
    #[must_use]
    pub fn with_supertypes(mut self, supertypes: Vec<EffectiveId>) -> Self {
        self.supertypes = supertypes;
        self
    }

    /// The object type's effective-declaration identity.
    pub fn key(&self) -> EffectiveId {
        self.key.clone()
    }

    /// Borrow this object's effective-declaration identity without cloning it.
    #[implements("FR-113-AC-17")]
    pub fn key_ref(&self) -> &EffectiveId {
        &self.key
    }

    /// The declared name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The attributes this type itself declares, in declaration order. The
    /// type's full attribute set, inherited fields included, is
    /// [`TypeEnvironment::attributes`].
    pub fn attributes(&self) -> &[FieldDeclaration] {
        &self.attributes
    }

    /// Every directly declared supertype, in declaration order.
    pub fn supertypes(&self) -> &[EffectiveId] {
        &self.supertypes
    }

    /// Copy this declaration under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds; no copied byte stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        self.copy_in(&Scratch::new(bounds, storage))
    }

    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        let mut attributes = scratch.vector(self.attributes.len())?;
        for field in &self.attributes {
            let field = field.copy_in(scratch)?;
            scratch.push(&mut attributes, field)?;
        }
        let mut supertypes = scratch.vector(self.supertypes.len())?;
        for supertype in &self.supertypes {
            let supertype = scratch.effective(supertype)?;
            scratch.push(&mut supertypes, supertype)?;
        }
        Ok(Self {
            key: scratch.effective(&self.key)?,
            name: scratch.text(&self.name)?,
            attributes,
            supertypes,
        })
    }
}

fn copy_types(types: &[ValueType], scratch: &Scratch<'_>) -> Result<Vec<ValueType>, Stop> {
    let mut copied = scratch.vector(types.len())?;
    for ty in types {
        let ty = ty.checked_copy(scratch.bounds(), scratch.storage())?;
        scratch.push(&mut copied, ty)?;
    }
    Ok(copied)
}

/// One attribute of an object type's effective attribute set: a field the
/// type declares or inherits and that no other field of the set redefines.
/// It is one storage slot of every object of that type.
///
/// A borrowed view of a stored attribute. The declaration is owned once by
/// the environment and is never cloned while admission flattens inheritance.
#[derive(Clone, Copy, Debug)]
pub struct EffectiveAttribute<'a> {
    environment: &'a TypeEnvironment,
    slot: &'a AttributeSlot,
    field: &'a FieldDeclaration,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AttributeSlot {
    owner: EffectiveId,
    /// Position in the owner's declared attributes.
    field_index: usize,
    /// Every field this slot stands for, as positions in [`FieldTable`].
    members: Vec<usize>,
    /// This field's own position in the admission's [`FieldTable`].
    identity: usize,
}

struct EffectiveStorage {
    index: OrderedIndex<EffectiveId, Vec<usize>>,
    slots: Vec<AttributeSlot>,
}

/// Model-assembly admission awaiting the caller's completed conformance verdict.
/// Dropping this value abandons admission. Only [`Self::complete`] can produce
/// a public environment; its declaration and attribute storage stays private.
/// The pending interval keeps the caller's bounds and storage budget: every
/// read and the completion observe the same cancellation handle.
pub struct PendingTypeEnvironment<'a> {
    environment: TypeEnvironment,
    storage: EffectiveStorage,
    scratch: Scratch<'a>,
    needs_widening_check: bool,
}

/// One field declared directly by an object type while model admission is pending.
pub struct PendingDeclaredField<'a> {
    /// The actual declaration identity.
    pub field: FieldRef,
    /// Its declared value type.
    pub value_type: &'a ValueType,
    /// Its declared presence.
    pub presence: Presence,
}

/// A source-backed projection through one immediate parent while admission is pending.
pub struct PendingParentField<'a, S, O> {
    /// The field selected from the immediate parent's effective view.
    pub field: FieldRef,
    /// That parent's declared value type.
    pub value_type: &'a ValueType,
    /// That parent's declared presence.
    pub presence: Presence,
    /// The caller's original child source occurrence.
    pub source: S,
    /// The caller's original observation identity.
    pub observation: O,
}

/// Why a pending immediate-parent field projection cannot be used.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PendingFieldFailure {
    /// The child names no admitted model object type.
    UnknownChild(EffectiveId),
    /// The declaration owner names no admitted model object type.
    UnknownObjectType(EffectiveId),
    /// The selected parent is not an immediate parent of the child.
    NotImmediateParent {
        /// The child whose direct supertype was requested.
        child: EffectiveId,
        /// The requested parent.
        parent: EffectiveId,
    },
    /// The parent has no field with that name.
    UnknownField,
    /// The selected immediate parent's private lineage contains no such target.
    UnknownTarget(FieldRef),
    /// More than one parent slot stands for the target.
    AmbiguousTarget(FieldRef),
    /// The read stopped: cancellation, a bound or an allocator denial.
    Stopped(Stop),
}

impl From<Stop> for PendingFieldFailure {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl PendingTypeEnvironment<'_> {
    /// The admitted composite declaration, without effective attributes.
    pub fn composite(
        &mut self,
        key: NodeKey,
    ) -> Result<Option<&CompositeDeclaration>, PendingFieldFailure> {
        self.scratch.poll()?;
        Ok(self.environment.composites.get(&key))
    }

    /// Admitted composite declarations in key order.
    pub fn composites(
        &mut self,
    ) -> Result<impl Iterator<Item = &CompositeDeclaration>, PendingFieldFailure> {
        self.scratch.poll()?;
        Ok(self.environment.composites.values())
    }

    /// The admitted object declaration, without a completed attribute view.
    pub fn object_type(
        &mut self,
        key: EffectiveId,
    ) -> Result<Option<&ObjectTypeDeclaration>, PendingFieldFailure> {
        self.scratch.poll()?;
        Ok(self.environment.object_types.get(&key))
    }

    /// Admitted object declarations in key order.
    pub fn object_types(
        &mut self,
    ) -> Result<impl Iterator<Item = &ObjectTypeDeclaration>, PendingFieldFailure> {
        self.scratch.poll()?;
        Ok(self.environment.object_types.values())
    }

    /// Whether the admitted ancestry makes `sub` a subtype of `sup`.
    pub fn conforms(
        &mut self,
        sub: EffectiveId,
        sup: EffectiveId,
    ) -> Result<bool, PendingFieldFailure> {
        self.scratch.poll()?;
        Ok(self.environment.conforms_in(&sub, &sup, &self.scratch)?)
    }

    /// Read only a field declared directly by `owner`. Inherited and
    /// effective attribute lookup remains unavailable while pending.
    pub fn declared_field(
        &mut self,
        owner: EffectiveId,
        name: &str,
    ) -> Result<PendingDeclaredField<'_>, PendingFieldFailure> {
        self.scratch.poll()?;
        let declaration = self
            .environment
            .object_types
            .get(&owner)
            .ok_or(PendingFieldFailure::UnknownObjectType(owner.clone()))?;
        let mut found = None;
        for field in &declaration.attributes {
            self.scratch.poll()?;
            if field.name() == name {
                found = Some(field);
                break;
            }
        }
        let field = found.ok_or(PendingFieldFailure::UnknownField)?;
        Ok(PendingDeclaredField {
            field: FieldRef {
                owner,
                name: self.scratch.text(field.name())?,
            },
            value_type: field.value_type(),
            presence: field.presence(),
        })
    }

    /// Read one source-backed redefined field through an immediate parent. The source
    /// occurrence and observation are returned unchanged to the caller's
    /// checked-fact graph; no completed environment or fact is created here.
    pub fn parent_field<S, O>(
        &mut self,
        child: EffectiveId,
        parent: EffectiveId,
        target: &FieldRef,
        source: S,
        observation: O,
    ) -> Result<PendingParentField<'_, S, O>, PendingFieldFailure> {
        self.scratch.poll()?;
        let child_type = self
            .environment
            .object_types
            .get(&child)
            .ok_or(PendingFieldFailure::UnknownChild(child.clone()))?;
        let mut direct_parent = false;
        for supertype in &child_type.supertypes {
            self.scratch.poll()?;
            if *supertype == parent {
                direct_parent = true;
                break;
            }
        }
        if !direct_parent {
            return Err(PendingFieldFailure::NotImmediateParent { child, parent });
        }
        let scratch = &self.scratch;
        let unknown = || {
            try_clone_field_ref(target, scratch)
                .map(PendingFieldFailure::UnknownTarget)
                .map_err(PendingFieldFailure::Stopped)
        };
        let mut target_position = None;
        for (position, (owner, field_index)) in self.environment.field_keys.iter().enumerate() {
            self.scratch.poll()?;
            if *owner == target.owner
                && self
                    .environment
                    .object_types
                    .get(owner)
                    .and_then(|declaration| declaration.attributes.get(*field_index))
                    .is_some_and(|field| field.name() == target.name)
            {
                target_position = Some(position);
                break;
            }
        }
        let Some(target_position) = target_position else {
            return Err(unknown()?);
        };
        let slots = self
            .storage
            .index
            .get(&parent)
            .ok_or(PendingFieldFailure::NotImmediateParent { child, parent })?;
        let mut selected = None;
        for &index in slots {
            self.scratch.poll()?;
            let Some(slot) = self.storage.slots.get(index) else {
                continue;
            };
            if slot.members.binary_search(&target_position).is_err() {
                continue;
            }
            if selected.is_some() {
                return Err(PendingFieldFailure::AmbiguousTarget(try_clone_field_ref(
                    target, scratch,
                )?));
            }
            let Some(declaration) = self.environment.object_types.get(&slot.owner) else {
                continue;
            };
            let Some(field) = declaration.attributes.get(slot.field_index) else {
                continue;
            };
            selected = Some((slot.owner.clone(), field));
        }
        let Some((owner, field)) = selected else {
            return Err(unknown()?);
        };
        let identity = FieldRef {
            owner,
            name: scratch.text(field.name())?,
        };
        Ok(PendingParentField {
            field: identity,
            value_type: field.value_type(),
            presence: field.presence(),
            source,
            observation,
        })
    }

    /// Complete FSV's value-type safety and storage checks after the caller's
    /// conformance verdict. An error consumes the pending admission, so no
    /// partially admitted environment can escape.
    pub fn complete(mut self) -> Admission<TypeEnvironment> {
        let scratch = self.scratch;
        // The same cancel handle remains live across the pending interval.
        scratch.poll()?;
        let table = FieldTable::new(&self.environment.object_types, &scratch)?;
        if self.needs_widening_check {
            for (owner, indices) in &self.storage.index {
                scratch.poll()?;
                let Some(declaration) = self.environment.object_types.get(owner) else {
                    continue;
                };
                for &index in indices {
                    if let Some(widened) =
                        self.environment
                            .widened(index, &self.storage.slots, &table, &scratch)?
                    {
                        return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                            declaration: scratch.text(declaration.name())?,
                            cause: DeclarationCause::RedefinitionWidens(widened),
                        })
                        .into());
                    }
                }
            }
        }
        self.environment.effective = self.storage.index;
        self.environment.attribute_slots = self.storage.slots;
        Ok(self.environment)
    }
}

impl<'a> EffectiveAttribute<'a> {
    /// The object type that declares this field.
    pub fn owner(&self) -> EffectiveId {
        self.slot.owner.clone()
    }

    /// The field's declaration.
    pub fn field(&self) -> &'a FieldDeclaration {
        self.field
    }

    /// This field's own identity.
    pub fn identity(&self) -> FieldRef {
        FieldRef::new(self.slot.owner.clone(), self.field.name())
    }

    /// Whether this slot holds `field`: `field` is this attribute, or a field
    /// it redefines or hides.
    pub fn stands_for(&self, field: &FieldRef) -> bool {
        self.environment
            .field_position(field)
            .is_some_and(|position| self.slot.members.binary_search(&position).is_ok())
    }
}

impl AsRef<FieldDeclaration> for EffectiveAttribute<'_> {
    fn as_ref(&self) -> &FieldDeclaration {
        self.field
    }
}

/// One object type's effective attributes in slot order.
#[derive(Clone, Copy)]
pub struct AttributeSet<'a> {
    environment: &'a TypeEnvironment,
    slots: &'a [usize],
}

impl<'a> AttributeSet<'a> {
    /// The number of storage slots.
    pub fn len(self) -> usize {
        self.slots.len()
    }

    /// Whether the object type has no attributes.
    pub fn is_empty(self) -> bool {
        self.slots.is_empty()
    }

    /// Iterate attributes in their declared slot order.
    pub fn iter(self) -> AttributeIter<'a> {
        AttributeIter {
            environment: self.environment,
            slots: self.slots.iter(),
        }
    }
}

/// Iterator over one effective attribute set.
#[derive(Clone)]
pub struct AttributeIter<'a> {
    environment: &'a TypeEnvironment,
    slots: core::slice::Iter<'a, usize>,
}

impl<'a> Iterator for AttributeIter<'a> {
    type Item = EffectiveAttribute<'a>;

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn next(&mut self) -> Option<Self::Item> {
        match self.next_with_work(&mut || Ok::<_, core::convert::Infallible>(())) {
            Ok(attribute) => attribute,
            Err(never) => match never {},
        }
    }
}

impl<'a> AttributeIter<'a> {
    #[implements("FR-106-AC-17")]
    pub(crate) fn next_with_work<E>(
        &mut self,
        before: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<EffectiveAttribute<'a>>, E> {
        self.next_with_comparison(before, &mut |left, right| Ok(left.cmp(right)))
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn next_with_comparison<E>(
        &mut self,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<EffectiveAttribute<'a>>, E> {
        loop {
            before()?;
            let Some(index) = self.slots.next() else {
                return Ok(None);
            };
            if let Some(attribute) = self
                .environment
                .attribute_view_with_comparison(*index, before, compare)?
            {
                return Ok(Some(attribute));
            }
        }
    }

    /// The next attribute, polling cancellation once per slot.
    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn next_in(
        &mut self,
        scratch: &Scratch<'_>,
    ) -> Result<Option<EffectiveAttribute<'a>>, Stop> {
        self.next_with_comparison(&mut || scratch.poll(), &mut |left, right| {
            scratch.compare(left, right)
        })
    }
}

impl<'a> IntoIterator for AttributeSet<'a> {
    type Item = EffectiveAttribute<'a>;
    type IntoIter = AttributeIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The FSL NFR-012 default `ancestor_steps` ceiling, in `supertypes` edges,
/// supplied by [`TypeEnvironmentLimits::default`] to
/// [`TypeEnvironment::bounded`]. It equals the model's own
/// `ModelNormalizationLimits` and `PopulationAdmissionLimits` defaults.
pub const DEFAULT_ANCESTOR_STEPS: u64 = 16_777_216;
/// The ceilings [`TypeEnvironment::bounded`] admits object types and
/// composites under.
/// Every member is a real limit; zero is never "unlimited".
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TypeEnvironmentLimits {
    /// FSL FR-082's `ancestor_steps`: the most distinct `supertypes` edges one
    /// object-type or composite conformance walk may follow, an edge count
    /// over the walk's closure and never a chain depth.
    pub ancestor_steps: u64,
}

impl Default for TypeEnvironmentLimits {
    fn default() -> Self {
        Self {
            ancestor_steps: DEFAULT_ANCESTOR_STEPS,
        }
    }
}

/// Why admitting one declaration stopped: a refusal of the input, a
/// reached ceiling that names no declaration, or a kernel stop.
enum Stopped {
    Refused(DeclarationCause),
    Limit(EnvironmentLimit),
    Stop(Stop),
}

impl From<DeclarationCause> for Stopped {
    fn from(cause: DeclarationCause) -> Self {
        Self::Refused(cause)
    }
}

impl From<EnvironmentLimit> for Stopped {
    fn from(limit: EnvironmentLimit) -> Self {
        Self::Limit(limit)
    }
}

impl From<Stop> for Stopped {
    fn from(stop: Stop) -> Self {
        Self::Stop(stop)
    }
}

impl From<StorageFailure> for Stopped {
    fn from(failure: StorageFailure) -> Self {
        Self::Stop(failure.into())
    }
}

impl From<EnvironmentError> for Stopped {
    fn from(error: EnvironmentError) -> Self {
        match error {
            EnvironmentError::Failure(EnvironmentFailure::Limit(limit)) => Self::Limit(limit),
            EnvironmentError::Failure(EnvironmentFailure::Refused(invalid)) => {
                Self::Refused(invalid.cause)
            }
            EnvironmentError::Stopped(stop) => Self::Stop(stop),
        }
    }
}

impl Stopped {
    /// This stop as the admission's stage error, a refusal naming
    /// `declaration`.
    fn at(self, declaration: &str, scratch: &Scratch<'_>) -> EnvironmentError {
        match self {
            Self::Refused(cause) => match scratch.text(declaration) {
                Ok(declaration) => {
                    EnvironmentFailure::Refused(InvalidDeclaration { declaration, cause }).into()
                }
                Err(stop) => stop.into(),
            },
            Self::Limit(limit) => EnvironmentFailure::Limit(limit).into(),
            Self::Stop(stop) => stop.into(),
        }
    }
}

/// Which [`TypeEnvironmentLimits`] ceiling admission reached.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EnvironmentLimitKind {
    /// `ancestor_steps`: one object type's or composite's conformance walk
    /// would follow more distinct `supertypes` edges than the ceiling (FSL FR-082).
    AncestorSteps,
}
/// A [`TypeEnvironmentLimits`] ceiling reached during admission: which one,
/// its configured bound, and the counter the refused step would have
/// reached. It is wider than the bound because a cumulative total of two
/// `u64` counters can exceed `u64::MAX`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct EnvironmentLimit {
    kind: EnvironmentLimitKind,
    configured_bound: u64,
    actual: u128,
}

impl EnvironmentLimit {
    /// The `kind` ceiling, configured at `configured_bound`, where the
    /// admission's counter reached `actual`.
    pub const fn new(kind: EnvironmentLimitKind, configured_bound: u64, actual: u128) -> Self {
        Self {
            kind,
            configured_bound,
            actual,
        }
    }

    /// The ceiling that was reached.
    pub const fn kind(&self) -> EnvironmentLimitKind {
        self.kind
    }

    /// The ceiling's configured bound.
    pub const fn configured_bound(&self) -> u64 {
        self.configured_bound
    }

    /// The value the refused step would have taken the counter to.
    pub const fn actual(&self) -> u128 {
        self.actual
    }
}

/// Failure of an external type check, without retained traversal state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypeCheckError {
    /// The type is semantically ineligible.
    Refused(IllTyped),
    /// The check stopped: cancellation, a bound or an allocator denial.
    Stopped(Stop),
}

impl From<Stop> for TypeCheckError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<StorageFailure> for TypeCheckError {
    fn from(failure: StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

// Borrow the unknown key until the caller chooses its diagnostic representation.
enum TypeRefusal<'a> {
    UnknownDeclaration(&'a NodeKey),
    Type(IllTypedCause),
}

impl TypeRefusal<'_> {
    fn cause(&self) -> IllTypedCause {
        match self {
            Self::UnknownDeclaration(_) => IllTypedCause::TypeMismatch,
            Self::Type(cause) => *cause,
        }
    }

    fn into_declaration(self, scratch: &Scratch<'_>) -> Result<DeclarationCause, Stop> {
        match self {
            Self::UnknownDeclaration(key) => {
                Ok(DeclarationCause::UnknownDeclaration(scratch.node(key)?))
            }
            Self::Type(cause) => Ok(DeclarationCause::Type(cause)),
        }
    }
}

// Only storage behavior varies between the established infallible equality
// checker and fallible external checking/admission. Semantic decisions do not.
trait TypeWalkStorage<E> {
    fn reserve<T>(&self, values: &mut Vec<T>, additional: usize) -> Result<(), E>;

    fn push<T>(&self, values: &mut Vec<T>, value: T) -> Result<(), E> {
        self.reserve(values, 1)?;
        values.push(value);
        Ok(())
    }
}

struct FallibleTypeStorage<'a, 's>(&'a Scratch<'s>);

impl<E: From<Stop>> TypeWalkStorage<E> for FallibleTypeStorage<'_, '_> {
    fn reserve<T>(&self, values: &mut Vec<T>, additional: usize) -> Result<(), E> {
        self.0.reserve(values, additional).map_err(E::from)
    }
}

/// Why type-environment admission produced no environment (FSL FR-082,
/// FR-108): a refusal of the declarations or a reached structural ceiling.
/// Cancellation, value limits and storage are a [`Stop`], see
/// [`EnvironmentError`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvironmentFailure {
    /// A ceiling was reached first.
    Limit(EnvironmentLimit),
    /// The declarations are refused.
    Refused(InvalidDeclaration),
}

/// Why an environment operation produced no result: an environment failure
/// that is not a stop, or the kernel stop (cancellation, a value limit, a
/// storage bound or an allocator denial) unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvironmentError {
    /// A refusal or structural ceiling.
    Failure(EnvironmentFailure),
    /// The operation stopped.
    Stopped(Stop),
}

impl From<EnvironmentFailure> for EnvironmentError {
    fn from(failure: EnvironmentFailure) -> Self {
        Self::Failure(failure)
    }
}

impl From<Stop> for EnvironmentError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<StorageFailure> for EnvironmentError {
    fn from(failure: StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

impl EnvironmentFailure {
    /// The refusal, or the unchanged non-refusal failure.
    pub fn into_refused(self) -> Result<InvalidDeclaration, Self> {
        match self {
            Self::Refused(invalid) => Ok(invalid),
            other @ Self::Limit(_) => Err(other),
        }
    }
}

impl EnvironmentError {
    /// The refusal, or the unchanged other error.
    pub fn into_refused(self) -> Result<InvalidDeclaration, Self> {
        match self {
            Self::Failure(failure) => failure.into_refused().map_err(Self::Failure),
            other @ Self::Stopped(_) => Err(other),
        }
    }
}

/// A reservation that produced no storage: the two classifications every
/// checked reservation distinguishes. The size is in bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StorageFailure {
    /// A representable reservation of this many bytes was denied.
    Allocation(usize),
    /// Reservation size arithmetic or representation overflowed.
    Capacity,
}

#[implements("FR-137-AC-4", "FR-137-AC-6")]
pub(crate) fn native_growth<T>(
    length: usize,
    capacity: usize,
    additional: usize,
) -> Result<Option<(usize, usize)>, StorageFailure> {
    let required = length
        .checked_add(additional)
        .ok_or(StorageFailure::Capacity)?;
    Layout::array::<T>(required).map_err(|_| StorageFailure::Capacity)?;
    if required <= capacity {
        return Ok(None);
    }
    let preferred = capacity.checked_mul(2).unwrap_or(required).max(required);
    let target = match Layout::array::<T>(preferred) {
        Ok(_) => preferred,
        Err(_) => required,
    };
    let bytes = Layout::array::<T>(target)
        .map_err(|_| StorageFailure::Capacity)?
        .size();
    Ok(Some((target - length, bytes)))
}

fn try_extend_clone<T: Clone>(
    values: &mut Vec<T>,
    source: &[T],
    scratch: &Scratch<'_>,
) -> Result<(), Stop> {
    scratch.reserve(values, source.len())?;
    values.extend_from_slice(source);
    Ok(())
}

/// Copy `source` element by element, each growth reserved under `scratch`.
fn copy_vec<T, U>(
    source: &[T],
    scratch: &Scratch<'_>,
    mut copy: impl FnMut(&T) -> Result<U, Stop>,
) -> Result<Vec<U>, Stop> {
    let mut copied = scratch.vector(source.len())?;
    for item in source {
        let item = copy(item)?;
        scratch.push(&mut copied, item)?;
    }
    Ok(copied)
}

/// Copy an ordered index entry by entry in its own key order.
fn copy_index<K: Ord, V, K2: Ord, V2>(
    source: &OrderedIndex<K, V>,
    scratch: &Scratch<'_>,
    mut key: impl FnMut(&K) -> Result<K2, Stop>,
    mut value: impl FnMut(&V) -> Result<V2, Stop>,
) -> Result<OrderedIndex<K2, V2>, Stop> {
    let mut entries = scratch.vector(source.entries.len())?;
    for (k, v) in &source.entries {
        let entry = (key(k)?, value(v)?);
        scratch.push(&mut entries, entry)?;
    }
    Ok(OrderedIndex { entries })
}

fn try_clone_field_ref(value: &FieldRef, scratch: &Scratch<'_>) -> Result<FieldRef, Stop> {
    Ok(FieldRef {
        owner: scratch.effective(&value.owner)?,
        name: scratch.text(&value.name)?,
    })
}

/// Ordered index whose growth is reserved before it changes. It has the
/// same ascending iteration and binary-search lookup as the old tree index.
#[derive(Clone, Debug)]
pub(crate) struct OrderedIndex<K, V> {
    entries: Vec<(K, V)>,
}

impl<K: PartialEq, V: PartialEq> PartialEq for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        match self.same_with_comparison(
            other,
            &mut || Ok::<_, core::convert::Infallible>(()),
            &mut |a, b| Ok(a == b),
            &mut |a, b| Ok(a == b),
        ) {
            Ok(same) => same,
            Err(never) => match never {},
        }
    }
}
impl<K: Eq, V: Eq> Eq for OrderedIndex<K, V> {}

impl<K, V> OrderedIndex<K, V> {
    #[implements("FR-137-AC-2", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn same_with_comparison<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut() -> Result<(), E>,
        same_key: &mut impl FnMut(&K, &K) -> Result<bool, E>,
        same_value: &mut impl FnMut(&V, &V) -> Result<bool, E>,
    ) -> Result<bool, E> {
        before()?;
        if self.entries.len() != other.entries.len() {
            return Ok(false);
        }
        for index in 0..self.entries.len() {
            before()?;
            let ((left_key, left_value), (right_key, right_value)) =
                (&self.entries[index], &other.entries[index]);
            if !same_key(left_key, right_key)? || !same_value(left_value, right_value)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl<K, V> Default for OrderedIndex<K, V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K: Ord, V> OrderedIndex<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.get_with_work(key, &mut no_work) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub(crate) fn get_with_work<Error>(
        &self,
        key: &K,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&V>, Error> {
        self.get_with_comparison(key, before_comparison, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-106-AC-17", "FR-106-AC-18")]
    pub(crate) fn get_with_comparison<E>(
        &self,
        key: &K,
        before_comparison: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&V>, E> {
        let at = ordered_position(&self.entries, |(item, _)| {
            before_comparison()?;
            compare(item, key)
        })?;
        Ok(at
            .ok()
            .and_then(|at| self.entries.get(at))
            .map(|(_, value)| value))
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.entries
            .binary_search_by(|(item, _)| item.cmp(key))
            .ok()
            .and_then(|at| self.entries.get_mut(at))
            .map(|(_, value)| value)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn remove(&mut self, key: &K) -> Option<V> {
        match self.remove_with_work(key, &mut |_| Ok::<_, core::convert::Infallible>(())) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn remove_with_work<E>(
        &mut self,
        key: &K,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.remove_with_comparison(key, before_work, &mut |left, right| Ok(left.cmp(right)))
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn remove_with_comparison<E>(
        &mut self,
        key: &K,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<V>, E> {
        let at = ordered_position(&self.entries, |(item, _)| {
            before_work(1)?;
            compare(item, key)
        })?;
        match at {
            Ok(at) => {
                before_work(self.entries.len() - at)?;
                Ok(Some(self.entries.remove(at).1))
            }
            Err(_) => Ok(None),
        }
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    fn value_at(&self, position: usize) -> Option<&V> {
        self.entries.get(position).map(|(_, value)| value)
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(key, _)| key)
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub(crate) fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = (&K, &V)> + ExactSizeIterator + core::iter::FusedIterator + Clone
    {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.insert_ordinary(key, value, ExistingEntry::Replace)
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn insert_if_absent(&mut self, key: K, value: V) {
        self.insert_ordinary(key, value, ExistingEntry::Keep);
    }

    #[implements("FR-137-AC-6")]
    fn insert_ordinary(&mut self, key: K, value: V, occupied: ExistingEntry) -> Option<V> {
        match self.entries.binary_search_by(|(item, _)| item.cmp(&key)) {
            Ok(at) => match occupied {
                ExistingEntry::Replace => Some(core::mem::replace(&mut self.entries[at].1, value)),
                ExistingEntry::Keep => None,
            },
            Err(at) => {
                self.entries.insert(at, (key, value));
                None
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn try_copy_with<E>(
        &self,
        before_visit: &mut impl FnMut() -> Result<(), E>,
        copy: &mut impl FnMut(&K, &V) -> Result<(K, V), E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>, usize) -> Result<(), E>,
    ) -> Result<Self, E> {
        before_visit()?;
        let mut entries = Vec::new();
        reserve(&mut entries, self.entries.len())?;
        let mut source = self.entries.iter();
        loop {
            before_visit()?;
            let Some((key, value)) = source.next() else {
                break;
            };
            let entry = copy(key, value)?;
            entries.push(entry);
        }
        Ok(Self { entries })
    }

    #[implements("FR-137-AC-6")]
    pub(crate) fn debug_as_map(&self) -> impl fmt::Debug + '_
    where
        K: fmt::Debug,
        V: fmt::Debug,
    {
        struct Map<'a, K, V>(&'a OrderedIndex<K, V>);
        impl<K: Ord + fmt::Debug, V: fmt::Debug> fmt::Debug for Map<'_, K, V> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.debug_map().entries(self.0.iter()).finish()
            }
        }
        Map(self)
    }

    pub(crate) fn try_insert(
        &mut self,
        key: K,
        value: V,
        scratch: &Scratch<'_>,
    ) -> Result<Option<V>, Stop> {
        scratch.poll()?;
        self.insert_with(key, value, |entries| scratch.reserve(entries, 1))
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn insert_with<E>(
        &mut self,
        key: K,
        value: V,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_work(key, value, &mut |_| Ok(()), reserve)
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert_with_work<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_comparison(
            key,
            value,
            before_work,
            &mut |left, right| Ok(left.cmp(right)),
            reserve,
        )
    }

    #[implements("FR-106-AC-17")]
    pub(crate) fn insert_with_comparison<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
    ) -> Result<Option<V>, E> {
        self.insert_with_policy(
            key,
            value,
            before_work,
            compare,
            reserve,
            ExistingEntry::Replace,
        )
    }

    #[implements("FR-137-AC-6")]
    fn insert_with_policy<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        self.insert_controlled(key, value, before_work, compare, reserve, occupied)
    }

    #[implements("FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub(crate) fn insert_controlled<E>(
        &mut self,
        key: K,
        value: V,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &K) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        self.insert_candidate(
            (key, value),
            before_work,
            &mut |left, candidate| compare(left, &candidate.0),
            reserve,
            |entry| Ok(entry),
            occupied,
        )
    }

    #[implements("FR-137-AC-3", "FR-137-AC-4", "FR-137-AC-5")]
    pub(crate) fn insert_candidate<C, E>(
        &mut self,
        candidate: C,
        before_work: &mut impl FnMut(usize) -> Result<(), E>,
        compare: &mut impl FnMut(&K, &C) -> Result<core::cmp::Ordering, E>,
        reserve: impl FnOnce(&mut Vec<(K, V)>) -> Result<(), E>,
        build: impl FnOnce(C) -> Result<(K, V), E>,
        occupied: ExistingEntry,
    ) -> Result<Option<V>, E> {
        let append = match self.entries.last() {
            None => true,
            Some((last, _)) => {
                before_work(1)?;
                compare(last, &candidate)?.is_lt()
            }
        };
        if append {
            let entry = build(candidate)?;
            reserve(&mut self.entries)?;
            self.entries.push(entry);
            return Ok(None);
        }
        let position = ordered_position(&self.entries, |(item, _)| {
            before_work(1)?;
            compare(item, &candidate)
        })?;
        let start = match position {
            Ok(at) => {
                if matches!(occupied, ExistingEntry::Replace) {
                    before_work(1)?;
                }
                let (_, value) = build(candidate)?;
                return Ok(match occupied {
                    ExistingEntry::Replace => {
                        Some(core::mem::replace(&mut self.entries[at].1, value))
                    }
                    ExistingEntry::Keep => None,
                });
            }
            Err(at) => at,
        };
        let entry = build(candidate)?;
        reserve(&mut self.entries)?;
        before_work(self.entries.len() - start)?;
        self.entries.insert(start, entry);
        Ok(None)
    }
}

/// Search the same ascending, unique keys used by `OrderedIndex`, requesting
/// caller work immediately before each comparison.
#[implements("FR-106-AC-17", "FR-113-AC-16", "FR-113-AC-17")]
fn binary_search_with_work<T, Error>(
    items: &[T],
    mut compare: impl FnMut(&T) -> core::cmp::Ordering,
    before_comparison: &mut impl FnMut() -> Result<(), Error>,
) -> Result<Option<usize>, Error> {
    ordered_position(items, |item| {
        before_comparison()?;
        Ok(compare(item))
    })
    .map(Result::ok)
}

// Both lookup and insertion use this one native index search. The original
// comparison owner can decline inside a variable-sized key before returning
// its ordering, without a second lookup or an owned key wrapper.
#[implements("FR-106-AC-17")]
#[implements("FR-138-AC-6")]
#[implements("FR-106-AC-18")]
pub(crate) fn ordered_position<T, E>(
    items: &[T],
    mut compare: impl FnMut(&T) -> Result<core::cmp::Ordering, E>,
) -> Result<Result<usize, usize>, E> {
    let mut start = 0;
    let mut end = items.len();
    while start < end {
        let middle = start + (end - start) / 2;
        let Some(item) = items.get(middle) else {
            break;
        };
        match compare(item)? {
            core::cmp::Ordering::Less => start = middle + 1,
            core::cmp::Ordering::Greater => end = middle,
            core::cmp::Ordering::Equal => return Ok(Ok(middle)),
        }
    }
    Ok(Err(start))
}

#[derive(Clone, Copy)]
pub(crate) enum ExistingEntry {
    Replace,
    Keep,
}

impl<K: Ord, V> FromIterator<(K, V)> for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut index = Self::default();
        for (key, value) in iter {
            index.insert(key, value);
        }
        index
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K, V> IntoIterator for OrderedIndex<K, V> {
    type Item = (K, V);
    type IntoIter = alloc::vec::IntoIter<(K, V)>;
    #[implements("FR-137-AC-6")]
    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl<K: core::hash::Hash, V: core::hash::Hash> core::hash::Hash for OrderedIndex<K, V> {
    #[implements("FR-137-AC-6")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.entries.hash(state);
    }
}

impl<'a, K: Ord, V> IntoIterator for &'a OrderedIndex<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = core::iter::Map<core::slice::Iter<'a, (K, V)>, fn(&(K, V)) -> (&K, &V)>;

    #[implements("FR-137-AC-6")]
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter().map(|(key, value)| (key, value))
    }
}

/// Type-environment admission's outcome (FSL FR-082).
pub type Admission<T> = Result<T, EnvironmentError>;

/// Why a declaration set is not admitted.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("declaration {declaration} refused: {cause:?}")]
pub struct InvalidDeclaration {
    /// The name of the declaration where the refusal originates.
    pub declaration: String,
    /// The typed cause.
    pub cause: DeclarationCause,
}

impl InvalidDeclaration {
    /// The `refused { code }` spelling.
    pub fn code(&self) -> &'static str {
        match self.cause {
            DeclarationCause::DuplicateKey
            | DeclarationCause::DuplicateMember(_)
            | DeclarationCause::UnknownDeclaration(_)
            | DeclarationCause::UnknownObjectType(_)
            | DeclarationCause::RedefinitionTarget(_)
            | DeclarationCause::RedefinitionConflict(_) => "invalid_semantic_graph",
            DeclarationCause::Type(_)
            | DeclarationCause::Recursion { .. }
            | DeclarationCause::GeneralizationCycle { .. }
            | DeclarationCause::CompositeGeneralizationCycle { .. }
            | DeclarationCause::RedefinitionWidens(_) => IllTyped::CODE,
        }
    }
}

/// Which recursion-rule subgraph has a cycle.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RecursionEdges {
    /// A cycle of edges that start at tuple positions.
    Unnamed,
    /// A cycle of edges that pass no `?`, `Option` or minimum-zero collection.
    NonEscaping,
}

/// The typed cause of an [`InvalidDeclaration`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum DeclarationCause {
    /// Two declarations share one node key.
    DuplicateKey,
    /// Two fields of one record, or two attributes of one object type's
    /// effective attribute set, share this name. An inherited field and a
    /// field of the same name that does not redefine it are two attributes.
    DuplicateMember(String),
    /// A field's `redefines` names no field of a proper ancestor of its
    /// owning object type, or a record field declares a `redefines`.
    RedefinitionTarget(FieldRef),
    /// Two attributes of one object type's effective set both stand for
    /// this field, and neither owner is a proper descendant of the other:
    /// QSpec FR-151's conflicting redefinitions of one member reaching a type.
    RedefinitionConflict(FieldRef),
    /// A field that redefines this one widens it: an optional redefiner of
    /// a required field, or a value type admitting a value the redefined
    /// field's type does not.
    RedefinitionWidens(FieldRef),
    /// A type names a key that is no declaration of the package.
    UnknownDeclaration(NodeKey),
    /// A declared supertype names an effective identity that is no admitted
    /// object type of the package.
    UnknownObjectType(EffectiveId),
    /// A member type is ill-typed: a `Reference<T>` target that is not an
    /// admitted model object type (`type-mismatch`).
    Type(IllTypedCause),
    /// The recursion rule refuses this cycle of declaration names, whose first
    /// and last entries are the same declaration.
    Recursion {
        /// The offending subgraph.
        edges: RecursionEdges,
        /// The declaration names along the cycle.
        cycle: Vec<String>,
    },
    /// An object type's own declared `supertypes` form a
    /// cycle: a separate graph from [`Self::Recursion`]'s field-containment
    /// one -- generalization, not containment -- so it earns its own
    /// variant rather than reusing [`RecursionEdges`].
    GeneralizationCycle {
        /// The object-type names along the cycle, first and last equal.
        cycle: Vec<String>,
    },
    /// A record or tuple's declared composite supertypes form a cycle.
    CompositeGeneralizationCycle {
        /// The composite declaration names along the cycle, first and last equal.
        cycle: Vec<String>,
    },
}

/// One checked package's closed, admitted record, tuple and object-type
/// declarations.
#[derive(Debug, Default)]
pub struct TypeEnvironment {
    composites: OrderedIndex<NodeKey, CompositeDeclaration>,
    /// Each composite declaration's proper ancestors, computed once after
    /// the composite-generalization graph is known acyclic.
    composite_ancestry: OrderedIndex<NodeKey, Vec<NodeKey>>,
    object_types: OrderedIndex<EffectiveId, ObjectTypeDeclaration>,
    /// Every object type's own proper ancestor set:
    /// transitive, not just direct, `supertypes`. Precomputed once in
    /// [`TypeEnvironment::new`], after the supertypes graph is known
    /// acyclic, so [`Self::conforms`] is a plain set lookup.
    ancestry: Ancestry,
    /// Every object type's effective attribute set: its own fields
    /// plus every ancestor's, less each field another field of the set
    /// redefines. Computed once in [`TypeEnvironment::bounded`]; an object's
    /// storage slots are exactly this set, so an attribute lookup never
    /// walks ancestors.
    effective: OrderedIndex<EffectiveId, Vec<usize>>,
    attribute_slots: Vec<AttributeSlot>,
    field_keys: Vec<(EffectiveId, usize)>,
    /// The units a `ValueType::Quantity` of this package names by id.
    units: UnitTable,
    union_members: OrderedIndex<(NodeKey, VariantId), usize>,
    /// Explicit internal declaration handle to settled canonical union key join.
    union_keys: OrderedIndex<NodeKey, NodeKey>,
    /// The inverse join, used only for sealed unions; Record/Tuple keys stay intact.
    union_handles: OrderedIndex<NodeKey, NodeKey>,
}

impl PartialEq for TypeEnvironment {
    fn eq(&self, other: &Self) -> bool {
        self.composites == other.composites
            && self.composite_ancestry == other.composite_ancestry
            && self.object_types == other.object_types
            && self.ancestry == other.ancestry
            && self.effective == other.effective
            && self.attribute_slots == other.attribute_slots
            && self.field_keys == other.field_keys
            && self.units == other.units
            && self.union_keys == other.union_keys
            && self.union_handles == other.union_handles
    }
}

impl Eq for TypeEnvironment {}

/// One containment edge of the recursion rule.
#[derive(Clone)]
struct Edge<'a> {
    target: &'a NodeKey,
    named: bool,
    escapes: bool,
}

impl TypeEnvironment {
    /// Admit `composites` and `object_types` as one closed environment.
    ///
    /// `limits.ancestor_steps` is the FSL FR-082 ceiling the model walks this
    /// package's conformance under at evaluation (the population binding's
    /// own `ancestor_steps`). An object type or composite whose walk would
    /// follow more distinct `supertypes` edges than that stops admission with an
    /// [`EnvironmentLimitKind::AncestorSteps`] limit (FSL FR-082). Check time is the stricter
    /// side: every conformance question the checker answers from this
    /// environment is one evaluation completes with the same verdict.
    ///
    /// Cancellation, a storage bound and an allocator denial stop admission as
    /// the kernel [`Stop`] of `bounds` and `storage`, unchanged.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn bounded(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Admission<Self> {
        Self::prepare(
            composites,
            object_types,
            limits,
            Scratch::new(bounds, storage),
            true,
        )?
        .complete()
    }

    /// Admit this environment's declarations and units together with more
    /// composites, object types and units as one closed environment, as if
    /// [`Self::bounded`] had admitted the union. This environment is left
    /// unchanged; its declarations are copied under the same bounds.
    ///
    /// A key both this environment and the additions declare is a
    /// duplicate declaration. A unit id both tables hold keeps one entry
    /// when the two units are equal and is refused as a duplicate
    /// declaration of the `unit table` when they differ.
    ///
    /// # Errors
    ///
    /// As [`Self::bounded`], including the kernel stop of a cancelled or
    /// storage-denied copy; nothing stays reserved.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn extended(
        &self,
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        units: UnitTable,
        limits: TypeEnvironmentLimits,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Admission<Self> {
        let scratch = Scratch::new(bounds, storage);
        let mut all_composites = scratch.vector(self.composites.len())?;
        for declaration in self.composites.values() {
            let copied = declaration.copy_in(&scratch)?;
            scratch.push(&mut all_composites, copied)?;
        }
        let mut all_objects = scratch.vector(self.object_types.len())?;
        for declaration in self.object_types.values() {
            let copied = declaration.copy_in(&scratch)?;
            scratch.push(&mut all_objects, copied)?;
        }
        let mut table = self.units.copy_in(&scratch)?;
        if table.merge_in(units, &scratch)?.is_err() {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: scratch.text("unit table")?,
                cause: DeclarationCause::DuplicateKey,
            })
            .into());
        }
        for declaration in composites {
            scratch.push(&mut all_composites, declaration)?;
        }
        for declaration in object_types {
            scratch.push(&mut all_objects, declaration)?;
        }
        Ok(Self::bounded(all_composites, all_objects, limits, bounds, storage)?.with_units(table))
    }

    /// Copy this environment, its declarations, derived indexes and units,
    /// under the caller's bounds and storage budget.
    ///
    /// The copy reproduces the admitted state as held; it re-runs no
    /// admission, so it refuses nothing a copy of an admitted environment
    /// could not.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds or storage budget; no copied
    /// byte stays reserved after a failure.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        let scratch = Scratch::new(bounds, storage);
        Ok(Self {
            composites: copy_index(
                &self.composites,
                &scratch,
                |k| scratch.node(k),
                |v| v.copy_in(&scratch),
            )?,
            composite_ancestry: copy_index(
                &self.composite_ancestry,
                &scratch,
                |k| scratch.node(k),
                |v| copy_vec(v, &scratch, |n| scratch.node(n)),
            )?,
            object_types: copy_index(
                &self.object_types,
                &scratch,
                |k| scratch.effective(k),
                |v| v.copy_in(&scratch),
            )?,
            ancestry: Ancestry {
                positions: copy_index(
                    &self.ancestry.positions,
                    &scratch,
                    |k| scratch.effective(k),
                    |v| Ok(*v),
                )?,
                ancestors: copy_vec(&self.ancestry.ancestors, &scratch, |row| {
                    copy_vec(row, &scratch, |p| Ok(*p))
                })?,
            },
            effective: copy_index(
                &self.effective,
                &scratch,
                |k| scratch.effective(k),
                |v| copy_vec(v, &scratch, |p| Ok(*p)),
            )?,
            attribute_slots: copy_vec(&self.attribute_slots, &scratch, |slot| {
                Ok(AttributeSlot {
                    owner: scratch.effective(&slot.owner)?,
                    field_index: slot.field_index,
                    members: copy_vec(&slot.members, &scratch, |p| Ok(*p))?,
                    identity: slot.identity,
                })
            })?,
            field_keys: copy_vec(&self.field_keys, &scratch, |(owner, index)| {
                Ok((scratch.effective(owner)?, *index))
            })?,
            units: self.units.copy_in(&scratch)?,
            union_members: copy_index(
                &self.union_members,
                &scratch,
                |(node, variant)| Ok((scratch.node(node)?, scratch.variant(variant)?)),
                |v| Ok(*v),
            )?,
            union_keys: copy_index(
                &self.union_keys,
                &scratch,
                |k| scratch.node(k),
                |v| scratch.node(v),
            )?,
            union_handles: copy_index(
                &self.union_handles,
                &scratch,
                |k| scratch.node(k),
                |v| scratch.node(v),
            )?,
        })
    }

    /// Begin admission for FSL's model assembly under the same limits and
    /// bounds as direct admission. The caller must finish its complete
    /// conformance verdict before calling [`PendingTypeEnvironment::complete`].
    pub fn stage_model<'a>(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        bounds: &'a Bounds,
        storage: &'a StorageBudget,
    ) -> Admission<PendingTypeEnvironment<'a>> {
        Self::prepare(
            composites,
            object_types,
            limits,
            Scratch::new(bounds, storage),
            false,
        )
    }

    fn prepare<'a>(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        object_types: impl IntoIterator<Item = ObjectTypeDeclaration>,
        limits: TypeEnvironmentLimits,
        pending: Scratch<'a>,
        check_widening: bool,
    ) -> Admission<PendingTypeEnvironment<'a>> {
        let scratch = &pending;
        let mut environment = Self::default();
        for declaration in composites {
            let refuse = |cause| -> EnvironmentError {
                match scratch.text(&declaration.name) {
                    Ok(name) => EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: name,
                        cause,
                    })
                    .into(),
                    Err(stop) => stop.into(),
                }
            };
            if let CompositeShape::Record(fields) = &declaration.shape {
                if let Some(name) = duplicate_name(fields, scratch)? {
                    return Err(refuse(DeclarationCause::DuplicateMember(
                        scratch.text(name)?,
                    )));
                }
                if let Some(target) = fields.iter().find_map(FieldDeclaration::redefines) {
                    return Err(refuse(DeclarationCause::RedefinitionTarget(
                        try_clone_field_ref(target, scratch)?,
                    )));
                }
            }
            if let CompositeShape::Union(members) = &declaration.shape {
                // This declaration's existing unit precedes registry growth;
                // member/type validation does not debit it again.
                scratch.poll()?;
                let mut names: OrderedIndex<&str, ()> = OrderedIndex::default();
                let sealed = members
                    .first()
                    .is_some_and(|member| member.member().is_some());
                for (position, member) in members.iter().enumerate() {
                    scratch.poll()?;
                    if member.member().is_some() != sealed {
                        return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch)));
                    }
                    if names
                        .try_insert(member.identifier(), (), scratch)?
                        .is_some()
                    {
                        return Err(refuse(DeclarationCause::DuplicateMember(
                            scratch.text(member.identifier())?,
                        )));
                    }
                    if sealed {
                        let Some(binding) = member.member() else {
                            return Err(refuse(DeclarationCause::Type(
                                IllTypedCause::TypeMismatch,
                            )));
                        };
                        if binding.declaration() != &declaration.key
                            || binding.identifier() != member.identifier()
                        {
                            return Err(refuse(DeclarationCause::Type(
                                IllTypedCause::TypeMismatch,
                            )));
                        }
                        if environment
                            .union_members
                            .try_insert(
                                (
                                    scratch.node(&declaration.key)?,
                                    scratch.variant(binding.variant())?,
                                ),
                                position,
                                scratch,
                            )?
                            .is_some()
                        {
                            return Err(refuse(DeclarationCause::DuplicateKey));
                        }
                    }
                    for ty in &member.positions {
                        let mut link = ty;
                        loop {
                            scratch.poll()?;
                            match link {
                                ValueType::Option(child) => link = child,
                                ValueType::Collection(child) => link = child.element(),
                                ValueType::Map(child) => link = child.values(),
                                ValueType::Boolean
                                | ValueType::Integer
                                | ValueType::Int(_)
                                | ValueType::Rational(_)
                                | ValueType::Decimal(_)
                                | ValueType::Float(_)
                                | ValueType::Quantity(_)
                                | ValueType::BoundedQuantity(_)
                                | ValueType::CarriedQuantity(_)
                                | ValueType::Text(_)
                                | ValueType::Bytes
                                | ValueType::JsonObject
                                | ValueType::Uuid
                                | ValueType::Timestamp
                                | ValueType::String
                                | ValueType::Enum(_)
                                | ValueType::Composite(_)
                                | ValueType::Reference(_)
                                | ValueType::ClockReference
                                | ValueType::Population(_) => break,
                            }
                        }
                    }
                }
                if sealed {
                    environment.union_keys.try_insert(
                        scratch.node(&declaration.key)?,
                        scratch.node(&declaration.key)?,
                        scratch,
                    )?;
                    environment.union_handles.try_insert(
                        scratch.node(&declaration.key)?,
                        scratch.node(&declaration.key)?,
                        scratch,
                    )?;
                }
            }
            if environment.composites.contains_key(&declaration.key) {
                return Err(refuse(DeclarationCause::DuplicateKey));
            }
            environment.composites.try_insert(
                scratch.node(&declaration.key)?,
                declaration,
                scratch,
            )?;
        }
        for declaration in object_types {
            let refuse = |cause| -> EnvironmentError {
                match scratch.text(&declaration.name) {
                    Ok(name) => EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: name,
                        cause,
                    })
                    .into(),
                    Err(stop) => stop.into(),
                }
            };
            if let Some(name) = duplicate_name(&declaration.attributes, scratch)? {
                return Err(refuse(DeclarationCause::DuplicateMember(
                    scratch.text(name)?,
                )));
            }
            if environment.object_types.contains_key(&declaration.key) {
                return Err(refuse(DeclarationCause::DuplicateKey));
            }
            environment.object_types.try_insert(
                scratch.effective(&declaration.key)?,
                declaration,
                scratch,
            )?;
        }
        environment.check_member_types(scratch)?;
        environment.check_recursion(RecursionEdges::Unnamed, scratch)?;
        environment.check_recursion(RecursionEdges::NonEscaping, scratch)?;
        environment.check_composite_supertypes(scratch)?;
        environment.composite_ancestry = environment.compute_composite_ancestors(scratch)?;
        environment.check_supertypes(scratch)?;
        environment.ancestry = environment.compute_ancestors(scratch)?;
        environment
            .check_ancestor_steps(limits.ancestor_steps)
            .map_err(EnvironmentFailure::Limit)?;
        environment
            .check_composite_ancestor_steps(limits.ancestor_steps)
            .map_err(EnvironmentFailure::Limit)?;
        let table = FieldTable::new(&environment.object_types, scratch)?;
        environment.check_redefinitions(&table, scratch)?;
        let storage = environment.compute_effective(&table, scratch, check_widening)?;
        scratch.reserve(&mut environment.field_keys, table.fields.len())?;
        for (owner, _, _, index) in &table.fields {
            environment
                .field_keys
                .push((scratch.effective(owner)?, *index));
        }
        Ok(PendingTypeEnvironment {
            environment,
            storage,
            scratch: pending,
            needs_widening_check: !check_widening,
        })
    }

    /// The object type's effective attribute set, in slot order: its own
    /// fields in declaration order, then each direct supertype's slots in
    /// its own order, the supertypes in declaration order. Each attribute
    /// appears once; a field a more derived attribute of the set stands for
    /// is left out, and that attribute keeps its own place. `None` for a key
    /// that is no admitted object type.
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub fn attributes(&self, object_type: EffectiveId) -> Option<AttributeSet<'_>> {
        match self.attributes_with_comparison(
            &object_type,
            &mut || Ok::<_, core::convert::Infallible>(()),
            &mut |left, right| Ok(left.cmp(right)),
        ) {
            Ok(attributes) => attributes,
            Err(never) => match never {},
        }
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn attributes_with_comparison<E>(
        &self,
        object_type: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<AttributeSet<'_>>, E> {
        Ok(self
            .effective
            .get_with_comparison(object_type, before, compare)?
            .map(|slots| AttributeSet {
                environment: self,
                slots,
            }))
    }

    /// The effective attribute set, polling cancellation at each comparison.
    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub(crate) fn attributes_in(
        &self,
        object_type: &EffectiveId,
        scratch: &Scratch<'_>,
    ) -> Result<Option<AttributeSet<'_>>, Stop> {
        scratch.poll()?;
        self.attributes_with_comparison(object_type, &mut || scratch.poll(), &mut |left, right| {
            scratch.compare(left, right)
        })
    }

    /// The attribute `name` resolves to in the object type's effective set.
    pub fn attribute(
        &self,
        object_type: EffectiveId,
        name: &str,
    ) -> Option<EffectiveAttribute<'_>> {
        self.attributes(object_type)?
            .iter()
            .find(|attribute| attribute.field().name() == name)
    }

    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    fn attribute_view_with_comparison<E>(
        &self,
        index: usize,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<EffectiveAttribute<'_>>, E> {
        let Some(slot) = self.attribute_slots.get(index) else {
            return Ok(None);
        };
        let Some(declaration) =
            self.object_types
                .get_with_comparison(&slot.owner, before, compare)?
        else {
            return Ok(None);
        };
        let Some(field) = declaration.attributes.get(slot.field_index) else {
            return Ok(None);
        };
        Ok(Some(EffectiveAttribute {
            environment: self,
            slot,
            field,
        }))
    }

    fn field_position(&self, target: &FieldRef) -> Option<usize> {
        self.field_keys.iter().position(|(owner, field_index)| {
            *owner == target.owner
                && self
                    .object_types
                    .get(owner)
                    .and_then(|declaration| declaration.attributes.get(*field_index))
                    .is_some_and(|field| field.name() == target.name)
        })
    }

    /// This environment with `units` as its quantity unit table.
    pub fn with_units(mut self, units: UnitTable) -> Self {
        self.units = units;
        self
    }

    /// The quantity units this package's types name by id.
    pub fn units(&self) -> &UnitTable {
        &self.units
    }
    /// The admitted record or tuple declaration with this key, polling the
    /// caller's cancellation handle before each key comparison.
    /// # Errors
    /// The kernel stop of a cancelled operation.
    #[implements("FR-113-AC-9", "FR-113-AC-14")]
    pub fn composite(
        &self,
        key: &NodeKey,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<&CompositeDeclaration>, Stop> {
        self.composite_in(key, &Scratch::new(bounds, storage))
    }

    #[implements("FR-113-AC-9", "FR-113-AC-14")]
    pub(crate) fn composite_in(
        &self,
        key: &NodeKey,
        scratch: &Scratch<'_>,
    ) -> Result<Option<&CompositeDeclaration>, Stop> {
        self.composite_with_comparison(key, &mut || scratch.poll(), &mut |a, b| {
            scratch.compare(a, b)
        })
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn composite_with_comparison<E>(
        &self,
        key: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&CompositeDeclaration>, E> {
        let handle = self
            .union_handles
            .get_with_comparison(key, before, compare)?
            .unwrap_or(key);
        self.composites.get_with_comparison(handle, before, compare)
    }

    /// Every admitted record and tuple declaration in key order.
    pub fn composites(&self) -> impl Iterator<Item = &CompositeDeclaration> {
        self.composites.values()
    }

    /// The admitted object type with this effective identity.
    #[implements("FR-113-AC-17")]
    pub fn object_type(&self, key: EffectiveId) -> Option<&ObjectTypeDeclaration> {
        self.object_type_ref(&key)
    }

    /// The admitted object type with this borrowed effective identity.
    #[implements("FR-113-AC-17")]
    pub fn object_type_ref(&self, key: &EffectiveId) -> Option<&ObjectTypeDeclaration> {
        self.object_types.get(key)
    }

    /// Whether an effective object type belongs to this admitted environment.
    pub(crate) fn contains_object_type(&self, key: &EffectiveId) -> bool {
        self.object_types.contains_key(key)
    }

    /// Every admitted object type in key order, for resolving a type name
    /// to `ValueType::Reference` alongside [`Self::composites`].
    pub fn object_types(&self) -> impl Iterator<Item = &ObjectTypeDeclaration> {
        self.object_types.values()
    }

    /// Whether `sub` conforms to `sup`: reflexive
    /// (`sub == sup` always conforms), or `sup` is a proper ancestor of
    /// `sub` in the admitted supertypes graph. `false` for either key
    /// outside this environment's own admitted object types, never a panic.
    /// The caller's cancellation handle is polled before each key comparison.
    /// # Errors
    /// The kernel stop of a cancelled operation.
    #[implements("FR-113-AC-10", "FR-113-AC-14", "FR-113-AC-17")]
    pub fn conforms(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        self.conforms_in(sub, sup, &Scratch::new(bounds, storage))
    }

    /// Whether `sub` conforms to `sup` using bounded, storage-free key checks.
    /// Reflexive keys conform; otherwise `sup` must be a proper admitted
    /// ancestor of `sub`. Keys outside this environment do not conform.
    ///
    /// # Errors
    /// Returns the stop produced by the caller's bounds, including cancellation.
    #[implements("FR-113-AC-10", "FR-113-AC-14", "FR-113-AC-17")]
    pub fn conforms_bounded(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        bounds: &Bounds,
    ) -> Result<bool, Stop> {
        let mut before = || bounds.poll();
        let mut compare = |left: &EffectiveId, right: &EffectiveId| {
            bounds.poll()?;
            Ok(left.cmp(right))
        };
        if self
            .object_types
            .get_with_comparison(sub, &mut before, &mut compare)?
            .is_none()
            || self
                .object_types
                .get_with_comparison(sup, &mut before, &mut compare)?
                .is_none()
        {
            return Ok(false);
        }
        self.conforms_ref_with_comparison(sub, sup, &mut || bounds.poll(), &mut |left, right| {
            bounds.poll()?;
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-113-AC-10")]
    pub(crate) fn conforms_in(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        scratch: &Scratch<'_>,
    ) -> Result<bool, Stop> {
        self.conforms_ref_with_comparison(sub, sup, &mut || scratch.poll(), &mut |left, right| {
            scratch.compare(left, right)
        })
    }

    #[implements("FR-106-AC-17", "FR-113-AC-10", "FR-137-AC-1", "FR-137-AC-5")]
    pub(crate) fn conforms_ref_with_comparison<E>(
        &self,
        sub: &EffectiveId,
        sup: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        before()?;
        if compare(sub, sup)?.is_eq() {
            return Ok(true);
        }
        self.ancestry
            .is_ancestor_with_comparison(sub, sup, before, compare)
    }

    /// Whether composite declaration `sub` conforms to `sup`: reflexive, or
    /// `sup` is in `sub`'s admitted transitive composite-supertype closure.
    /// Unknown unequal keys never conform, and a union declaration never conforms
    /// to or from anything. The caller's cancellation handle is polled before
    /// each key comparison.
    /// # Errors
    /// The kernel stop of a cancelled operation.
    #[implements("FR-106-AC-17")]
    pub fn composite_conforms(
        &self,
        sub: &NodeKey,
        sup: &NodeKey,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        let scratch = Scratch::new(bounds, storage);
        self.composite_conforms_ref_with_comparison(
            sub,
            sup,
            &mut || scratch.poll(),
            &mut |left, right| scratch.compare(left, right),
        )
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn composite_conforms_ref_with_comparison<E>(
        &self,
        sub: &NodeKey,
        sup: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        // A union takes no part in composite generalization: no Record or Tuple
        // carrier conforms to a union type, by either its handle or its final key.
        let sub_handle = self
            .union_handles
            .get_with_comparison(sub, before, compare)?
            .unwrap_or(sub);
        let sup_handle = self
            .union_handles
            .get_with_comparison(sup, before, compare)?
            .unwrap_or(sup);
        if matches!(
            self.composites
                .get_with_comparison(sub_handle, before, compare)?
                .map(|d| &d.shape),
            Some(CompositeShape::Union(_))
        ) || matches!(
            self.composites
                .get_with_comparison(sup_handle, before, compare)?
                .map(|d| &d.shape),
            Some(CompositeShape::Union(_))
        ) {
            return Ok(false);
        }
        before()?;
        if compare(sub, sup)?.is_eq() {
            return Ok(true);
        }
        let Some(ancestors) = self
            .composite_ancestry
            .get_with_comparison(sub, before, compare)?
        else {
            return Ok(false);
        };
        Ok(ordered_position(ancestors, |ancestor| {
            before()?;
            compare(ancestor, sup)
        })?
        .is_ok())
    }

    /// The settled canonical key explicitly attached to this internal union handle.
    /// Returns `None` before sealing; no temporary handle is promoted implicitly.
    pub fn union_key(&self, handle: NodeKey) -> Option<NodeKey> {
        self.union_keys.get(&handle).cloned()
    }

    /// The original declaration handle for a verified final union key.
    pub fn union_handle(&self, final_key: NodeKey) -> Option<NodeKey> {
        self.union_handles.get(&final_key).cloned()
    }

    /// Attach a settled canonical key and producer-verified FR-441 bindings to an
    /// already resolved union. The caller must verify the final key against its
    /// settled canonical type node, and each binding against that node and the
    /// exact declared identifier. This method hashes nothing.
    /// Failed validation or reservation leaves the resolved registry unchanged.
    /// Bindings must cover every member once, in declaration order; resealing
    /// is refused.
    pub fn seal_union_verified(
        &mut self,
        handle: NodeKey,
        final_key: NodeKey,
        bindings: Vec<UnionMember>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Admission<()> {
        let scratch = Scratch::new(bounds, storage);
        let Some(declaration) = self.composites.get(&handle) else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: String::new(),
                cause: DeclarationCause::UnknownDeclaration(handle),
            })
            .into());
        };
        let refuse = |cause| -> EnvironmentError {
            match scratch.text(&declaration.name) {
                Ok(declaration) => {
                    EnvironmentFailure::Refused(InvalidDeclaration { declaration, cause }).into()
                }
                Err(stop) => stop.into(),
            }
        };
        let CompositeShape::Union(members) = &declaration.shape else {
            return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch)));
        };
        if self.union_keys.contains_key(&handle)
            || self.union_handles.contains_key(&final_key)
            || (final_key != handle && self.composites.contains_key(&final_key))
        {
            return Err(refuse(DeclarationCause::DuplicateKey));
        }
        if members.len() != bindings.len() {
            return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch)));
        }
        let mut keys: OrderedIndex<&VariantId, ()> = OrderedIndex::default();
        for (member, binding) in members.iter().zip(&bindings) {
            if member.member().is_some()
                || binding.declaration() != &final_key
                || binding.identifier() != member.identifier()
            {
                return Err(refuse(DeclarationCause::Type(IllTypedCause::TypeMismatch)));
            }
            // A variant is `(final key, identifier)`; topology has already
            // refused duplicate identifiers. Keep the fallible index insert
            // for the admission reservation accounting.
            let _ = keys.try_insert(binding.variant(), (), &scratch)?;
        }
        // All three destinations reserve their complete growth before a binding
        // is attached. Subsequent inserts fit these capacities and cannot deny a
        // reservation. A failed reserve changes no descriptor or logical join.
        scratch.reserve(&mut self.union_members.entries, bindings.len())?;
        scratch.reserve(&mut self.union_keys.entries, 1)?;
        scratch.reserve(&mut self.union_handles.entries, 1)?;
        let mut member_keys = scratch.vector(bindings.len())?;
        for binding in &bindings {
            member_keys.push((scratch.node(&handle)?, scratch.variant(binding.variant())?));
        }
        let handle_for_union_key = scratch.node(&handle)?;
        let final_for_union_key = scratch.node(&final_key)?;
        // Validation completes before the first mutation. The exact same
        // declaration remains in this registry; only its verified attachment changes.
        let Some(declaration) = self.composites.get_mut(&handle) else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: String::new(),
                cause: DeclarationCause::UnknownDeclaration(handle),
            })
            .into());
        };
        let CompositeShape::Union(members) = &mut declaration.shape else {
            return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                declaration: scratch.text(&declaration.name)?,
                cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
            })
            .into());
        };
        for (position, ((member, binding), key)) in members
            .iter_mut()
            .zip(bindings)
            .zip(member_keys)
            .enumerate()
        {
            self.union_members.try_insert(key, position, &scratch)?;
            member.identity = UnionMemberIdentity::Verified(binding);
        }
        self.union_keys
            .try_insert(handle_for_union_key, final_for_union_key, &scratch)?;
        self.union_handles.try_insert(final_key, handle, &scratch)?;
        Ok(())
    }

    /// Compare resolved types using the explicit sealed union handle/key join.
    /// Option, collection and map nesting is iterative; Record/Tuple identity
    /// is unchanged.
    ///
    /// The walk allocates nothing, so it takes the invocation's [`Bounds`] and
    /// no storage budget; `Bounds` carries the cancellation handle, which is
    /// polled before every link and every ordered-index probe. A cancelled
    /// handle returns its own [`Stop`], never `false`.
    #[implements("FR-106-AC-17", "FR-137-AC-5")]
    pub fn same_type(
        &self,
        left: &ValueType,
        right: &ValueType,
        bounds: &Bounds,
    ) -> Result<bool, Stop> {
        self.same_type_with_comparison(
            left,
            right,
            &mut || bounds.poll(),
            &mut |a, b| {
                bounds.poll()?;
                Ok(a.cmp(b))
            },
            &mut |a, b| {
                bounds.poll()?;
                Ok(a == b)
            },
        )
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn same_type_with_comparison<E>(
        &self,
        left: &ValueType,
        right: &ValueType,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
        same_leaf: &mut impl FnMut(&ValueType, &ValueType) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let (mut left, mut right) = (left, right);
        loop {
            before()?;
            match (left, right) {
                (ValueType::Option(a), ValueType::Option(b)) => {
                    left = a;
                    right = b;
                }
                (ValueType::Collection(a), ValueType::Collection(b)) => {
                    if a.kind() != b.kind() || a.bound() != b.bound() {
                        return Ok(false);
                    }
                    left = a.element();
                    right = b.element();
                }
                (ValueType::Map(a), ValueType::Map(b)) => {
                    if a.bound() != b.bound()
                        || !self.same_type_with_comparison(
                            a.key(),
                            b.key(),
                            before,
                            compare,
                            same_leaf,
                        )?
                    {
                        return Ok(false);
                    }
                    left = a.values();
                    right = b.values();
                }
                (ValueType::Composite(a), ValueType::Composite(b)) => {
                    return self.same_composite_with_comparison(a, b, before, compare);
                }
                // QExact FR-387 identity: unit and both bounds.
                (ValueType::BoundedQuantity(_), ValueType::BoundedQuantity(_)) => {
                    return same_leaf(left, right);
                }
                _ => return same_leaf(left, right),
            }
        }
    }

    #[implements("FR-106-AC-17", "FR-137-AC-1", "FR-137-AC-5")]
    fn same_composite_with_comparison<E>(
        &self,
        left: &NodeKey,
        right: &NodeKey,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        let left = self
            .union_handles
            .get_with_comparison(left, before, compare)?
            .unwrap_or(left);
        let right = self
            .union_handles
            .get_with_comparison(right, before, compare)?
            .unwrap_or(right);
        before()?;
        Ok(compare(left, right)?.is_eq())
    }

    /// Resolve union handles in a runtime type through verified final-key joins,
    /// rebuilding each Option, collection and map wrapper iteratively and
    /// preserving its kind and bounds. An unsealed union leaf is `None`; other declaration
    /// keys stay unchanged.
    #[implements("FR-113-AC-18")]
    pub fn runtime_type(
        &self,
        value_type: &ValueType,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<ValueType>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let mut link = value_type;
        let mut wrappers = Vec::new();
        loop {
            match link {
                ValueType::Option(payload) => {
                    wrappers.push(link);
                    link = payload;
                }
                ValueType::Collection(collection) => {
                    wrappers.push(link);
                    link = collection.element();
                }
                ValueType::Map(map) => {
                    wrappers.push(link);
                    link = map.values();
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => break,
            }
        }
        let mut resolved = match link {
            ValueType::Composite(key) => {
                let Some(resolved_key) =
                    self.resolve_runtime_composite_with_work(key, &mut || scratch.poll())?
                else {
                    return Ok(None);
                };
                ValueType::Composite(scratch.node(resolved_key)?)
            }
            other => other.checked_copy(bounds, storage)?,
        };
        while let Some(wrapper) = wrappers.pop() {
            resolved = match wrapper {
                ValueType::Option(_) => ValueType::option(resolved, bounds, storage)?,
                ValueType::Collection(collection) => ValueType::collection(
                    filament_exact::CollectionType::new(
                        collection.kind(),
                        resolved,
                        collection.bound(),
                    ),
                    bounds,
                    storage,
                )?,
                ValueType::Map(map) => ValueType::map(
                    filament_exact::MapType::new(
                        map.key().checked_copy(bounds, storage)?,
                        resolved,
                        map.bound(),
                    )
                    .expect("a map key that was already valid stays valid"),
                    bounds,
                    storage,
                )?,
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => return Ok(None),
            };
        }
        Ok(Some(resolved))
    }

    /// Whether runtime type resolution succeeds, without materializing a
    /// resolved type. The lookups are allocation-free; cancellation is polled
    /// before each key comparison.
    #[implements("FR-113-AC-18", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn runtime_type_is_representable(
        &self,
        value_type: &ValueType,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        let scratch = Scratch::new(bounds, storage);
        scratch.poll()?;
        Self::runtime_type_is_representable_with(value_type, &mut || scratch.poll(), &mut |key| {
            let Some(declaration) =
                self.composite_with_comparison(key, &mut || scratch.poll(), &mut |left, right| {
                    scratch.compare(left, right)
                })?
            else {
                return Ok(false);
            };
            match declaration.shape() {
                CompositeShape::Union(_) => Ok(self
                    .union_keys
                    .get_with_comparison(
                        declaration.key_ref(),
                        &mut || scratch.poll(),
                        &mut |left, right| scratch.compare(left, right),
                    )?
                    .is_some()),
                CompositeShape::Record(_) | CompositeShape::Tuple(_) => Ok(true),
            }
        })
    }

    #[implements("FR-113-AC-18", "FR-137-AC-5", "FR-137-AC-6")]
    fn runtime_type_is_representable_with<E>(
        value_type: &ValueType,
        before_work: &mut impl FnMut() -> Result<(), E>,
        resolve_composite: &mut impl FnMut(&NodeKey) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let mut link = value_type;
        loop {
            match link {
                ValueType::Option(payload) => {
                    before_work()?;
                    link = payload;
                }
                ValueType::Collection(collection) => {
                    before_work()?;
                    link = collection.element();
                }
                ValueType::Map(map) => {
                    before_work()?;
                    link = map.values();
                }
                ValueType::Composite(key) => {
                    return resolve_composite(key);
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => return Ok(true),
            }
        }
    }

    #[implements("FR-113-AC-18")]
    fn resolve_runtime_composite_with_work<Error>(
        &self,
        key: &NodeKey,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<Option<&NodeKey>, Error> {
        let Some(declaration) =
            self.composite_with_comparison(key, before_comparison, &mut |a, b| Ok(a.cmp(b)))?
        else {
            return Ok(None);
        };
        match declaration.shape() {
            CompositeShape::Union(_) => self
                .union_keys
                .get_with_work(declaration.key_ref(), before_comparison),
            CompositeShape::Record(_) | CompositeShape::Tuple(_) => Ok(Some(declaration.key_ref())),
        }
    }

    /// Resolve a member only after sealing, by internal handle or final key.
    /// Returns declaration position and the same retained descriptor and
    /// binding. The lookup allocates nothing, so it takes the invocation's
    /// [`Bounds`] and polls its cancellation handle before every probe.
    #[implements("FR-106-AC-16", "FR-106-AC-17", "FR-137-AC-5")]
    pub fn union_member(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
        bounds: &Bounds,
    ) -> Result<Option<(usize, &UnionMemberDeclaration)>, Stop> {
        self.union_member_ref_with_comparison(
            declaration,
            variant,
            &mut || bounds.poll(),
            &mut |left, right| {
                bounds.poll()?;
                Ok(left.cmp(right))
            },
            &mut |left, right| {
                bounds.poll()?;
                Ok(left.cmp(right))
            },
        )
    }

    #[implements("FR-106-AC-17", "FR-106-AC-18", "FR-137-AC-1", "FR-137-AC-5")]
    fn union_member_ref_with_comparison<E>(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare_node: &mut impl FnMut(&NodeKey, &NodeKey) -> Result<core::cmp::Ordering, E>,
        compare_variant: &mut impl FnMut(&VariantId, &VariantId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<(usize, &UnionMemberDeclaration)>, E> {
        let handle = self
            .union_handles
            .get_with_comparison(declaration, before, compare_node)?
            .unwrap_or(declaration);
        if self
            .union_keys
            .get_with_comparison(handle, before, compare_node)?
            .is_none()
        {
            return Ok(None);
        }
        let position = ordered_position(&self.union_members.entries, |((key, member), _)| {
            before()?;
            let order = compare_node(key, handle)?;
            if order.is_eq() {
                compare_variant(member, variant)
            } else {
                Ok(order)
            }
        })?;
        let Ok(position) = position else {
            return Ok(None);
        };
        let Some(&(_, position)) = self.union_members.entries.get(position) else {
            return Ok(None);
        };
        let Some(declaration) =
            self.composites
                .get_with_comparison(handle, before, compare_node)?
        else {
            return Ok(None);
        };
        let CompositeShape::Union(members) = &declaration.shape else {
            return Ok(None);
        };
        Ok(members.get(position).map(|member| (position, member)))
    }

    /// Resolve an authored member name to its topology, before or after sealing.
    pub fn union_member_named(
        &self,
        declaration: &NodeKey,
        name: &str,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Option<(usize, &UnionMemberDeclaration)>, Stop> {
        let scratch = Scratch::new(bounds, storage);
        let Some(CompositeShape::Union(members)) = self.shape(declaration, &scratch)? else {
            return Ok(None);
        };
        for (position, member) in members.iter().enumerate() {
            scratch.poll()?;
            if member.identifier() == name {
                return Ok(Some((position, member)));
            }
        }
        Ok(None)
    }

    /// Whether `value_type` admits `value` under this environment's
    /// conformance, looking inside `Option` payloads and collection
    /// elements (FR-113 items 8 to 11).
    ///
    /// The walk is an explicit worklist. A composite is admitted by
    /// [`Self::composite_conforms`] and the walk stops there: its own members
    /// were admitted against its own declaration. A `Reference<T>` is admitted
    /// when the reference's object type [`Self::conforms`] to `T`. Every other
    /// leaf and each recorded payload or element type uses exact kernel
    /// membership; carried quantities additionally check their unit and
    /// carrier grid. Admission is never covariant over a type constructor. The
    /// answer carries no cause. The worklist is polled once per item, and a
    /// stop (cancellation, a storage bound or an allocator denial) is an
    /// error, never `false`; the cause-carrying, event-by-event form is
    /// `admits_walk`.
    pub fn admits(
        &self,
        value_type: &ValueType,
        value: &Value,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<bool, EnvironmentError> {
        Ok(self.admits_checked(value_type, value, &Scratch::new(bounds, storage))?)
    }

    /// Check one supplied value with the caller's cumulative admission stage
    /// count and original bounds. Reuse `budget` and `arena` for later
    /// arguments in the same invocation, rooting each at its argument index.
    /// Successful membership is distinct from an invalid value or a stop.
    pub fn admit_supplied<Cause: From<InvalidMembershipCause>>(
        &self,
        expected: &ValueType,
        value: &Value,
        arena: &mut MembershipPathArena,
        at: MembershipLocus,
        budget: &mut SuppliedMembershipBudget,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<(), SuppliedAdmissionError<Cause>> {
        self.admits_walk_observed(
            expected,
            value,
            arena,
            at,
            &mut |boundary| match boundary {
                membership::MembershipBoundary::Event(event, locus) => {
                    budget.charge(event, locus, bounds)
                }
                membership::MembershipBoundary::AfterHelper(event, locus) => {
                    budget.check_cancel(event, locus, bounds)
                }
                membership::MembershipBoundary::RequiresQualification(family, event, locus) => {
                    budget.check_cancel(event, locus, bounds)?;
                    Err(SuppliedAdmissionError::UnsupportedHelper { family, locus })
                }
            },
            &Scratch::new(bounds, storage),
            membership::SequenceOccurrences::Admit,
        )
    }

    /// [`Self::admits`] for callers that map a stop to their own refusal; a
    /// stop is never reported as a value that is not admitted.
    fn admits_checked(
        &self,
        value_type: &ValueType,
        value: &Value,
        scratch: &Scratch<'_>,
    ) -> Result<bool, Stop> {
        let mut arena = MembershipPathArena::scoped();
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        match self.admits_walk::<InvalidMembershipCause>(
            value_type,
            value,
            &mut arena,
            at,
            &mut |_, _| Ok(()),
            scratch,
            membership::SequenceOccurrences::Refuse,
        ) {
            Ok(()) => Ok(true),
            Err(SuppliedAdmissionError::Invalid { .. }) => Ok(false),
            Err(SuppliedAdmissionError::Stopped { stop, .. }) => Err(stop),
            // The callback above never charges, and the wrapper ignores every
            // qualification boundary: these two stage stops cannot occur.
            Err(
                SuppliedAdmissionError::Limit { .. }
                | SuppliedAdmissionError::UnsupportedHelper { .. },
            ) => unreachable!("membership without a stage budget"),
        }
    }

    /// Membership of one attribute or field value for object-closure and
    /// slot construction: a mismatch is a refusal of the component, a stop is
    /// the kernel stop unchanged.
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn admits_for_closure(
        &self,
        expected: &ValueType,
        value: &Value,
        scratch: &Scratch<'_>,
    ) -> Result<(), SlotRefusal> {
        scratch.poll()?;
        let mut arena = MembershipPathArena::scoped();
        let at = MembershipLocus {
            path: arena.root(0),
            part: MembershipPart::Value,
        };
        self.admits_walk_for_closure(expected, value, &mut arena, at, scratch)
    }

    /// Check a type named outside a declaration (a parameter or result type):
    /// every `Composite` key names an admitted composite declaration,
    /// every `Reference<T>` names an admitted model object type, and populations
    /// are refused. IEEE-bearing set, bag and ordered-set elements are admitted
    /// unless the element type also contains a `Map` at any depth.
    /// Enum declarations are checked against the filament-spec-language checker's
    /// admitted scope; this environment does not hold or check them.
    /// A stop (cancellation, a storage bound or an allocator denial) is the
    /// kernel stop and allocates no diagnostic payload. The environment and
    /// input remain unchanged.
    pub fn try_check_type(
        &self,
        value_type: &ValueType,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<(), TypeCheckError> {
        let scratch = Scratch::new(bounds, storage);
        match self.walk_type_refusal(
            value_type,
            &mut |_| scratch.poll(),
            &FallibleTypeStorage(&scratch),
        )? {
            None => Ok(()),
            Some(refusal) => Err(TypeCheckError::Refused(IllTyped {
                cause: refusal.cause(),
            })),
        }
    }

    /// Whether `value_type` contains `Float32` or `Float64` at any depth,
    /// through record and tuple declarations included.
    pub fn contains_ieee(&self, value_type: &ValueType) -> bool {
        let mut visited = BTreeSet::new();
        let mut pending = vec![value_type];
        while let Some(value_type) = pending.pop() {
            match value_type {
                ValueType::Float(_) => return true,
                ValueType::Option(payload) => pending.push(payload),
                ValueType::Collection(collection) => pending.push(collection.element()),
                ValueType::Map(map) => pending.push(map.values()),
                ValueType::Composite(key) => {
                    if !visited.insert(key) {
                        continue;
                    }
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            pending.extend(fields.iter().map(FieldDeclaration::value_type));
                        }
                        Some(CompositeShape::Tuple(positions)) => pending.extend(positions),
                        // Every member is inspected, including alternatives no
                        // value ever selects.
                        Some(CompositeShape::Union(members)) => {
                            for member in members {
                                pending.extend(&member.positions);
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        false
    }

    /// Whether `value_type` contains a `Map` link at any depth, through
    /// record, tuple and union declarations included.
    fn contains_map_walk<S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<bool, E> {
        let mut visited: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Map(_) => return Ok(true),
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Composite(key) => {
                    if visited.contains_key(&key) {
                        continue;
                    }
                    visited.insert_with(key, (), |entries| storage.reserve(entries, 1))?;
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            for field in fields {
                                storage.push(&mut pending, field.value_type())?;
                            }
                        }
                        Some(CompositeShape::Tuple(positions)) => {
                            for position in positions {
                                storage.push(&mut pending, position)?;
                            }
                        }
                        Some(CompositeShape::Union(members)) => {
                            for member in members {
                                charge(1)?;
                                charge(member.positions.len())?;
                                for position in &member.positions {
                                    storage.push(&mut pending, position)?;
                                }
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        Ok(false)
    }

    fn contains_ieee_walk<S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<bool, E> {
        let mut visited: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Float(_) => return Ok(true),
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Map(map) => storage.push(&mut pending, map.values())?,
                ValueType::Composite(key) => {
                    if visited.contains_key(&key) {
                        continue;
                    }
                    visited.insert_with(key, (), |entries| storage.reserve(entries, 1))?;
                    match self
                        .composites
                        .get(key)
                        .map(|declaration| &declaration.shape)
                    {
                        Some(CompositeShape::Record(fields)) => {
                            for field in fields {
                                storage.push(&mut pending, field.value_type())?;
                            }
                        }
                        Some(CompositeShape::Tuple(positions)) => {
                            for position in positions {
                                storage.push(&mut pending, position)?;
                            }
                        }
                        Some(CompositeShape::Union(members)) => {
                            charge(members.len())?;
                            for member in members {
                                charge(member.positions.len())?;
                                for ty in &member.positions {
                                    storage.push(&mut pending, ty)?;
                                }
                            }
                        }
                        None => {}
                    }
                }
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference
                | ValueType::Population(_) => {}
            }
        }
        Ok(false)
    }

    fn type_refusal_admission(
        &self,
        value_type: &ValueType,
        charge: &mut impl FnMut(usize) -> Admission<()>,
        scratch: &Scratch<'_>,
    ) -> Admission<Option<DeclarationCause>> {
        match self.walk_type_refusal(value_type, charge, &FallibleTypeStorage(scratch))? {
            None => Ok(None),
            Some(refusal) => Ok(Some(refusal.into_declaration(scratch)?)),
        }
    }

    fn walk_type_refusal<'a, S: TypeWalkStorage<E>, E>(
        &self,
        value_type: &'a ValueType,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
        storage: &S,
    ) -> Result<Option<TypeRefusal<'a>>, E> {
        charge(1)?;
        let mut pending = Vec::new();
        storage.push(&mut pending, value_type)?;
        let mut first = true;
        while let Some(value_type) = pending.pop() {
            if !first {
                charge(1)?;
            }
            first = false;
            match value_type {
                ValueType::Composite(key)
                    if !self
                        .composites
                        .contains_key(self.union_handles.get(key).unwrap_or(key)) =>
                {
                    return Ok(Some(TypeRefusal::UnknownDeclaration(key)));
                }
                ValueType::Reference(key) if !self.object_types.contains_key(key) => {
                    return Ok(Some(TypeRefusal::Type(IllTypedCause::TypeMismatch)));
                }
                ValueType::Population(_) => {
                    return Ok(Some(TypeRefusal::Type(IllTypedCause::OperatorIneligible)));
                }
                ValueType::Option(payload) => storage.push(&mut pending, payload)?,
                ValueType::Collection(collection) => {
                    if collection.kind() != CollectionKind::Sequence
                        && self.contains_map_walk(collection.element(), charge, storage)?
                        && self.contains_ieee_walk(collection.element(), charge, storage)?
                    {
                        return Ok(Some(TypeRefusal::Type(IllTypedCause::OperatorIneligible)));
                    }
                    storage.push(&mut pending, collection.element())?;
                }
                ValueType::Map(map) => storage.push(&mut pending, map.values())?,
                ValueType::Boolean
                | ValueType::Integer
                | ValueType::Int(_)
                | ValueType::Rational(_)
                | ValueType::Decimal(_)
                | ValueType::Float(_)
                | ValueType::Quantity(_)
                | ValueType::BoundedQuantity(_)
                | ValueType::CarriedQuantity(_)
                | ValueType::Text(_)
                | ValueType::Bytes
                | ValueType::JsonObject
                | ValueType::String
                | ValueType::Uuid
                | ValueType::Timestamp
                | ValueType::Enum(_)
                | ValueType::Composite(_)
                | ValueType::Reference(_)
                | ValueType::ClockReference => {}
            }
        }
        Ok(None)
    }

    fn check_member_types(&self, scratch: &Scratch<'_>) -> Admission<()> {
        let refuse = |declaration: &str, cause| -> EnvironmentError {
            match scratch.text(declaration) {
                Ok(declaration) => {
                    EnvironmentFailure::Refused(InvalidDeclaration { declaration, cause }).into()
                }
                Err(stop) => stop.into(),
            }
        };
        let mut poll = |_| -> Admission<()> { Ok(scratch.poll()?) };
        for declaration in self.composites.values() {
            match &declaration.shape {
                CompositeShape::Record(fields) => {
                    for field in fields {
                        if let Some(cause) =
                            self.type_refusal_admission(field.value_type(), &mut poll, scratch)?
                        {
                            return Err(refuse(&declaration.name, cause));
                        }
                    }
                }
                CompositeShape::Tuple(positions) => {
                    for ty in positions {
                        if let Some(cause) = self.type_refusal_admission(ty, &mut poll, scratch)? {
                            return Err(refuse(&declaration.name, cause));
                        }
                    }
                }
                CompositeShape::Union(members) => {
                    for member in members {
                        scratch.poll()?;
                        for ty in &member.positions {
                            if let Some(cause) =
                                self.type_refusal_admission(ty, &mut poll, scratch)?
                            {
                                return Err(refuse(&declaration.name, cause));
                            }
                        }
                    }
                }
            }
        }
        for declaration in self.object_types.values() {
            for field in &declaration.attributes {
                if let Some(cause) =
                    self.type_refusal_admission(field.value_type(), &mut poll, scratch)?
                {
                    return Err(refuse(&declaration.name, cause));
                }
            }
        }
        Ok(())
    }

    /// The recursion-rule edges leaving one declaration.
    fn edges<'a>(
        declaration: &'a CompositeDeclaration,
        scratch: &Scratch<'_>,
    ) -> Admission<Vec<Edge<'a>>> {
        let mut members: Vec<(&ValueType, bool, bool)> = Vec::new();
        match &declaration.shape {
            CompositeShape::Record(fields) => {
                for field in fields {
                    scratch.push(
                        &mut members,
                        (
                            field.value_type(),
                            true,
                            field.presence() == Presence::Optional,
                        ),
                    )?;
                }
            }
            CompositeShape::Union(union_members) => {
                for member in union_members {
                    scratch.poll()?;
                    scratch.poll()?;
                    for ty in &member.positions {
                        scratch.push(&mut members, (ty, true, false))?;
                    }
                }
            }
            CompositeShape::Tuple(positions) => {
                for ty in positions {
                    scratch.push(&mut members, (ty, false, false))?;
                }
            }
        }
        let mut edges = Vec::new();
        for (value_type, named, escapes) in members {
            let union = matches!(declaration.shape, CompositeShape::Union(_));
            if union {
                scratch.poll()?;
            }
            let mut pending = Vec::new();
            scratch.push(&mut pending, (value_type, escapes))?;
            let mut first = true;
            while let Some((value_type, escapes)) = pending.pop() {
                if union && !first {
                    scratch.poll()?;
                }
                first = false;
                match value_type {
                    ValueType::Composite(target) => scratch.push(
                        &mut edges,
                        Edge {
                            target,
                            named,
                            escapes,
                        },
                    )?,
                    ValueType::Option(payload) => scratch.push(&mut pending, (payload, true))?,
                    ValueType::Collection(collection) => scratch.push(
                        &mut pending,
                        (
                            collection.element(),
                            escapes || collection.bound().is_none_or(|bound| bound.minimum() == 0),
                        ),
                    )?,
                    ValueType::Map(map) => scratch.push(
                        &mut pending,
                        (
                            map.values(),
                            escapes || map.bound().is_none_or(|bound| bound.minimum() == 0),
                        ),
                    )?,
                    ValueType::Boolean
                    | ValueType::Integer
                    | ValueType::Int(_)
                    | ValueType::Rational(_)
                    | ValueType::Decimal(_)
                    | ValueType::Float(_)
                    | ValueType::Quantity(_)
                    | ValueType::BoundedQuantity(_)
                    | ValueType::CarriedQuantity(_)
                    | ValueType::Text(_)
                    | ValueType::Bytes
                    | ValueType::JsonObject
                    | ValueType::String
                    | ValueType::Uuid
                    | ValueType::Timestamp
                    | ValueType::Enum(_)
                    | ValueType::Reference(_)
                    | ValueType::ClockReference
                    | ValueType::Population(_) => {}
                }
            }
        }
        Ok(edges)
    }

    /// Refuse the first cycle, in declaration-key order, of one recursion-rule
    /// subgraph.
    fn check_recursion(&self, subgraph: RecursionEdges, scratch: &Scratch<'_>) -> Admission<()> {
        let mut graph: OrderedIndex<&NodeKey, Vec<&NodeKey>> = OrderedIndex::default();
        for declaration in self.composites.values() {
            if matches!(declaration.shape, CompositeShape::Union(_)) {
                scratch.poll()?;
            }
            let mut targets = Vec::new();
            for edge in Self::edges(declaration, scratch)? {
                let included = match subgraph {
                    RecursionEdges::Unnamed => !edge.named,
                    RecursionEdges::NonEscaping => !edge.escapes,
                };
                if included {
                    scratch.push(&mut targets, edge.target)?;
                }
            }
            graph.try_insert(&declaration.key, targets, scratch)?;
        }
        let name = |key: &NodeKey| {
            self.composites
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        let mut finished: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut active: OrderedIndex<&NodeKey, usize> = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in graph.keys() {
            if matches!(
                self.composites.get(*root).map(|d| &d.shape),
                Some(CompositeShape::Union(_))
            ) {
                scratch.poll()?;
            }
            if finished.contains_key(root) {
                continue;
            }
            scratch.push(&mut path, (*root, 0))?;
            active.try_insert(*root, 0, scratch)?;
            while let Some((node, next)) = path.last_mut() {
                if matches!(
                    self.composites.get(*node).map(|d| &d.shape),
                    Some(CompositeShape::Union(_))
                ) {
                    scratch.poll()?;
                }
                let node = *node;
                let Some(target) = graph
                    .get(&node)
                    .and_then(|targets| targets.get(*next))
                    .copied()
                else {
                    finished.try_insert(node, (), scratch)?;
                    active.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                if let Some(&start) = active.get(&target) {
                    if matches!(
                        self.composites.get(target).map(|d| &d.shape),
                        Some(CompositeShape::Union(_))
                    ) {
                        scratch.poll()?;
                    }
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        scratch.push(&mut cycle, scratch.text(name(key))?)?;
                    }
                    scratch.push(&mut cycle, scratch.text(name(target))?)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(name(target))?,
                        cause: DeclarationCause::Recursion {
                            edges: subgraph,
                            cycle,
                        },
                    })
                    .into());
                }
                if !finished.contains_key(&target) {
                    active.try_insert(target, path.len(), scratch)?;
                    scratch.push(&mut path, (target, 0))?;
                }
            }
        }
        Ok(())
    }

    /// Every composite's direct supertypes name admitted composites, and the
    /// separate composite-generalization graph is acyclic. The explicit DFS
    /// stack keeps admission safe for arbitrarily deep authored chains; each
    /// followed edge consumes the same bounded work budget as object ancestry.
    fn check_composite_supertypes(&self, scratch: &Scratch<'_>) -> Admission<()> {
        let name = |key: &NodeKey| {
            self.composites
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        for declaration in self.composites.values() {
            let is_union = matches!(declaration.shape, CompositeShape::Union(_));
            for supertype in &declaration.supertypes {
                let Some(target) = self.composites.get(supertype) else {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(&declaration.name)?,
                        cause: DeclarationCause::UnknownDeclaration(scratch.node(supertype)?),
                    })
                    .into());
                };
                // FR-115: a union takes no part in composite generalization,
                // neither as a subtype nor as a supertype.
                if is_union || matches!(target.shape, CompositeShape::Union(_)) {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(&declaration.name)?,
                        cause: DeclarationCause::Type(IllTypedCause::TypeMismatch),
                    })
                    .into());
                }
            }
        }
        let mut finished: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut on_path: OrderedIndex<&NodeKey, ()> = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in self.composites.keys() {
            if finished.contains_key(&root) {
                continue;
            }
            scratch.push(&mut path, (root, 0))?;
            on_path.try_insert(root, (), scratch)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let Some(target) = self
                    .composites
                    .get(node)
                    .and_then(|declaration| declaration.supertypes.get(*next))
                else {
                    finished.try_insert(node, (), scratch)?;
                    on_path.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                scratch.poll()?;
                if on_path.contains_key(&target) {
                    let start = path
                        .iter()
                        .position(|(on_path, _)| *on_path == target)
                        .unwrap_or_default();
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        scratch.push(&mut cycle, scratch.text(name(key))?)?;
                    }
                    scratch.push(&mut cycle, scratch.text(name(target))?)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(name(target))?,
                        cause: DeclarationCause::CompositeGeneralizationCycle { cycle },
                    })
                    .into());
                }
                if !finished.contains_key(&target) {
                    on_path.try_insert(target, (), scratch)?;
                    scratch.push(&mut path, (target, 0))?;
                }
            }
        }
        Ok(())
    }

    /// Build the proper-ancestor closure for each admitted composite in
    /// post-order. The retained vectors are sorted so conformance is a bounded
    /// binary search and duplicate paths to one ancestor count only once.
    fn compute_composite_ancestors(
        &self,
        scratch: &Scratch<'_>,
    ) -> Admission<OrderedIndex<NodeKey, Vec<NodeKey>>> {
        let mut ancestry = OrderedIndex::default();
        let mut path: Vec<(&NodeKey, usize)> = Vec::new();
        for root in self.composites.keys() {
            if ancestry.contains_key(root) {
                continue;
            }
            scratch.push(&mut path, (root, 0))?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let declaration = self.composites.get(node).expect("validated composite key");
                if let Some(target) = declaration.supertypes.get(*next) {
                    *next += 1;
                    if !ancestry.contains_key(target) {
                        scratch.push(&mut path, (target, 0))?;
                    }
                    continue;
                }
                path.pop();
                let mut ancestors = Vec::new();
                for supertype in &declaration.supertypes {
                    let further = ancestry.get(supertype).map_or(&[][..], Vec::as_slice);
                    scratch.poll()?;
                    scratch.push(&mut ancestors, scratch.node(supertype)?)?;
                    scratch.reserve(&mut ancestors, further.len())?;
                    for ancestor in further {
                        ancestors.push(scratch.node(ancestor)?);
                    }
                }
                if !ancestors.is_empty() {
                    scratch.poll()?;
                    ancestors.sort_unstable();
                    ancestors.dedup();
                }
                ancestry.try_insert(scratch.node(node)?, ancestors, scratch)?;
            }
        }
        Ok(ancestry)
    }

    /// Ensure every composite conformance walk follows no more distinct
    /// ancestor edges than the configured `ancestor_steps` ceiling.
    fn check_composite_ancestor_steps(&self, limit: u64) -> Result<(), EnvironmentLimit> {
        for declaration in self.composites.values() {
            let followed = self
                .composite_ancestry
                .get(&declaration.key)
                .into_iter()
                .flatten()
                .filter_map(|ancestor| self.composites.get(ancestor))
                .fold(
                    u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX),
                    |total, ancestor| {
                        total.saturating_add(
                            u64::try_from(ancestor.supertypes.len()).unwrap_or(u64::MAX),
                        )
                    },
                );
            if followed > limit {
                return Err(EnvironmentLimit::new(
                    EnvironmentLimitKind::AncestorSteps,
                    limit,
                    u128::from(limit) + 1,
                ));
            }
        }
        Ok(())
    }

    /// Every object type's own declared `supertypes`, keyed by its own key
    /// every entry must itself name an admitted object
    /// type, and the whole graph must be acyclic -- refuses the first cycle
    /// found, in declaration-key order, exactly as [`Self::check_recursion`]
    /// does for the separate field-containment graph.
    ///
    /// Each type is marked while it is on the walk's path, so a back edge is
    /// found without scanning the path, and `budget` is charged each edge
    /// the walk follows.
    fn check_supertypes(&self, scratch: &Scratch<'_>) -> Admission<()> {
        let name = |key: &EffectiveId| {
            self.object_types
                .get(key)
                .map_or("", |declaration| declaration.name.as_str())
        };
        for declaration in self.object_types.values() {
            for supertype in &declaration.supertypes {
                if !self.object_types.contains_key(supertype) {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(&declaration.name)?,
                        cause: DeclarationCause::UnknownObjectType(scratch.effective(supertype)?),
                    })
                    .into());
                }
            }
        }
        let mut finished: OrderedIndex<&EffectiveId, ()> = OrderedIndex::default();
        let mut on_path: OrderedIndex<&EffectiveId, ()> = OrderedIndex::default();
        let mut path: Vec<(&EffectiveId, usize)> = Vec::new();
        for root in self.object_types.keys() {
            if finished.contains_key(&root) {
                continue;
            }
            scratch.push(&mut path, (root, 0))?;
            on_path.try_insert(root, (), scratch)?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                let Some(target) = self
                    .object_types
                    .get(node)
                    .and_then(|declaration| declaration.supertypes.get(*next))
                else {
                    finished.try_insert(node, (), scratch)?;
                    on_path.remove(&node);
                    path.pop();
                    continue;
                };
                *next += 1;
                scratch.poll()?;
                if on_path.contains_key(&target) {
                    // Found once, on the refusal path only.
                    let start = path
                        .iter()
                        .position(|(on_path, _)| *on_path == target)
                        .unwrap_or_default();
                    let mut cycle = Vec::new();
                    for (key, _) in path.iter().skip(start) {
                        scratch.push(&mut cycle, scratch.text(name(key))?)?;
                    }
                    scratch.push(&mut cycle, scratch.text(name(target))?)?;
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(name(target))?,
                        cause: DeclarationCause::GeneralizationCycle { cycle },
                    })
                    .into());
                }
                if !finished.contains_key(&target) {
                    on_path.try_insert(target, (), scratch)?;
                    scratch.push(&mut path, (target, 0))?;
                }
            }
        }
        Ok(())
    }

    /// Every object type's own proper ancestor set, transitively closed over
    /// the admitted (already known acyclic, see [`Self::check_supertypes`])
    /// supertypes graph. An explicit stack, never native recursion, mirroring
    /// [`Self::check_recursion`]'s own bounded walk: a node's ancestors are
    /// folded in only after every direct supertype's own ancestors are
    /// already known (a post-order finish), so each node is visited once and
    /// the walk is bounded by the object-type count, not call-stack depth.
    ///
    /// Each type's set is a copy of its supertypes' sets, so the whole
    /// closure costs the sum of every type's ancestor count; `budget` is
    /// charged that, a supertype and its ancestors at a time, before the
    /// copy is made.
    #[implements(
        "FR-108-AC-1",
        "FR-108-AC-3",
        "FR-108-AC-4",
        "FR-110-AC-3",
        "FR-110-AC-6"
    )]
    fn compute_ancestors(&self, scratch: &Scratch<'_>) -> Admission<Ancestry> {
        // Positions are `u32`: a package with more object types than that
        // has no representation here.
        if u32::try_from(self.object_types.len()).is_err() {
            return Err(Stop::Physical(filament_exact::PhysicalStop::Capacity {
                requested: filament_exact::Needed::Unrepresentable,
            })
            .into());
        }
        let mut positions = OrderedIndex::default();
        for (key, position) in self.object_types.keys().zip(0_u32..) {
            positions.try_insert(scratch.effective(key)?, position, scratch)?;
        }
        let mut ancestors: Vec<Option<Vec<u32>>> = Vec::new();
        scratch.reserve(&mut ancestors, self.object_types.len())?;
        ancestors.resize_with(self.object_types.len(), || None);
        let finished = |ancestors: &[Option<Vec<u32>>], position: u32| {
            ancestors
                .get(position as usize)
                .is_some_and(Option::is_some)
        };
        struct Frame {
            position: u32,
            next: usize,
            parents: Vec<u32>,
        }
        let mut path = Vec::new();
        for position in positions.values().copied() {
            if finished(&ancestors, position) {
                continue;
            }
            scratch.push(
                &mut path,
                Frame {
                    position,
                    next: 0,
                    parents: Vec::new(),
                },
            )?;
            while let Some(frame) = path.last_mut() {
                let target = self
                    .object_types
                    .value_at(frame.position as usize)
                    .and_then(|node| node.supertypes.get(frame.next));
                if let Some(target) = target {
                    frame.next += 1;
                    let Some(position) = positions.get(target).copied() else {
                        continue;
                    };
                    scratch.push(&mut frame.parents, position)?;
                    if !finished(&ancestors, position) {
                        scratch.push(
                            &mut path,
                            Frame {
                                position,
                                next: 0,
                                parents: Vec::new(),
                            },
                        )?;
                    }
                    continue;
                }
                if let Some(frame) = path.pop() {
                    let own = Self::own_ancestors(&frame.parents, &ancestors, scratch)?;
                    if let Some(slot) = ancestors.get_mut(frame.position as usize) {
                        *slot = Some(own);
                    }
                }
            }
        }
        let mut complete = Vec::new();
        scratch.reserve(&mut complete, ancestors.len())?;
        complete.extend(ancestors.into_iter().map(Option::unwrap_or_default));
        Ok(Ancestry {
            positions,
            ancestors: complete,
        })
    }

    /// A node's proper ancestors, ascending, from its direct supertypes'
    /// finished sets. `budget` is charged each supertype plus its ancestor
    /// count before that set is copied; with several supertypes, the
    /// gathered positions are sorted and deduplicated once, and that sort
    /// is charged too (`k` units a doubling of the `k` gathered).
    /// `parents` retains declared order and duplicate direct edges.
    #[implements("FR-108-AC-1", "FR-108-AC-4", "FR-110-AC-3", "FR-110-AC-6")]
    fn own_ancestors(
        parents: &[u32],
        ancestors: &[Option<Vec<u32>>],
        scratch: &Scratch<'_>,
    ) -> Admission<Vec<u32>> {
        let mut own: Vec<u32> = Vec::new();
        for position in parents.iter().copied() {
            let further = ancestors
                .get(position as usize)
                .and_then(Option::as_deref)
                .unwrap_or_default();
            scratch.poll()?;
            scratch.push(&mut own, position)?;
            try_extend_clone(&mut own, further, scratch)?;
        }
        match parents.len() {
            // No supertype, or one: its set is already ascending, and only
            // its own position needs placing.
            0 => {}
            1 => {
                own.rotate_left(1);
                if let Some(position) = own.pop() {
                    if let Err(at) = own.binary_search(&position) {
                        own.insert(at, position);
                    }
                }
            }
            _ => {
                scratch.poll()?;
                own.sort_unstable();
                own.dedup();
            }
        }
        Ok(own)
    }

    /// Stop at the first object type, in key order, whose FSL FR-082 conformance
    /// walk follows more than `limit` `supertypes` edges: an
    /// [`EnvironmentLimitKind::AncestorSteps`] limit whose actual counter is
    /// the ceiling plus one, the edge the walk would stop at. The model's
    /// walk from `S` (`ModelIndex::conforms`) follows each declared edge of
    /// `S` and of each distinct ancestor once, and stops early only when it
    /// meets its target, so that sum is the most any walk from `S` follows.
    /// Admitting only types within `limit` makes every walk from an admitted
    /// type complete under the same ceiling at evaluation.
    #[implements("FR-108-AC-4", "FR-110-AC-2")]
    fn check_ancestor_steps(&self, limit: u64) -> Result<(), EnvironmentLimit> {
        let edges = |position: u32| {
            self.object_types
                .value_at(position as usize)
                .map(|declaration| u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX))
        };
        for (position, declaration) in self.object_types.values().enumerate() {
            let own = u64::try_from(declaration.supertypes.len()).unwrap_or(u64::MAX);
            let followed = self
                .ancestry
                .ancestors
                .get(position)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|position| edges(*position))
                .fold(own, |total, edges| total.saturating_add(edges));
            if followed > limit {
                return Err(EnvironmentLimit::new(
                    EnvironmentLimitKind::AncestorSteps,
                    limit,
                    u128::from(limit) + 1,
                ));
            }
        }
        Ok(())
    }

    /// Refuse the first object-type field, in key then declaration order,
    /// whose `redefines` names no field of a proper ancestor of its owner
    /// (QSpec FR-151: the target must be inherited by the owning type).
    fn check_redefinitions(&self, table: &FieldTable<'_>, scratch: &Scratch<'_>) -> Admission<()> {
        for declaration in self.object_types.values() {
            for target in declaration
                .attributes
                .iter()
                .filter_map(FieldDeclaration::redefines)
            {
                let inherited = self.ancestry.is_ancestor(&declaration.key, &target.owner)
                    && table.position(target).is_some();
                if !inherited {
                    return Err(EnvironmentFailure::Refused(InvalidDeclaration {
                        declaration: scratch.text(&declaration.name)?,
                        cause: DeclarationCause::RedefinitionTarget(try_clone_field_ref(
                            target, scratch,
                        )?),
                    })
                    .into());
                }
            }
        }
        Ok(())
    }

    /// The first field `attribute` stands in for that it widens: `deref(r).f`
    /// through that field's owner reads `attribute`'s slot, so its presence
    /// must be required where that field's is, and every value its type
    /// admits that field's type must admit ([`Self::narrows`]). Otherwise
    /// the read would yield a value its checked type does not describe.
    fn widened(
        &self,
        index: usize,
        slots: &[AttributeSlot],
        table: &FieldTable<'_>,
        scratch: &Scratch<'_>,
    ) -> Admission<Option<FieldRef>> {
        let Some(attribute) = slots.get(index) else {
            return Ok(None);
        };
        let Some(field) = table.field(attribute.identity) else {
            return Ok(None);
        };
        let mut found = None;
        for member in &attribute.members {
            let Some(redefined) = table.field(*member) else {
                continue;
            };
            if (field.presence == Presence::Optional && redefined.presence == Presence::Required)
                || !self.narrows(&field.value_type, &redefined.value_type, scratch)?
            {
                found = Some(member);
                break;
            }
        }
        match found {
            Some(member) => table.reference(*member, scratch),
            None => Ok(None),
        }
    }

    /// Whether every value `narrower` admits, `wider` admits *and*
    /// evaluation's `ValueType::admits` accepts a value of `narrower` where
    /// `wider` is declared: the same type, an `Int` interval within
    /// `Integer` or a wider interval, or a reference to a subtype of the
    /// parent reference's object type. Other pairs are refused.
    fn narrows(
        &self,
        narrower: &ValueType,
        wider: &ValueType,
        scratch: &Scratch<'_>,
    ) -> Result<bool, Stop> {
        Ok(match (narrower, wider) {
            (narrower, wider) if narrower == wider => true,
            (ValueType::Int(_), ValueType::Integer) => true,
            (ValueType::Int(inner), ValueType::Int(outer)) => {
                outer.lower() <= inner.lower() && inner.upper() <= outer.upper()
            }
            (ValueType::Reference(sub), ValueType::Reference(sup)) => {
                self.conforms_in(sub, sup, scratch)?
            }
            _ => false,
        })
    }

    /// Every object type's effective attribute set, flattened once.
    ///
    /// This applies QSpec FR-151's phase-4 redefinition result
    /// (`filament.model.normalize.redefine/v1`) to the `redefines` links a
    /// producer copies from the normalized domain package: a redefined field
    /// stays declared but is hidden in every type that also has its
    /// redefiner; when several redefinitions of one field reach a type, only
    /// the one whose owner is a proper descendant of every other stays
    /// exposed, and it stands for the others' slots too. Two exposed
    /// attributes that still stand for one field conflict
    /// ([`DeclarationCause::RedefinitionConflict`]), and two exposed
    /// attributes of one name are two fields, not a redefinition
    /// ([`DeclarationCause::DuplicateMember`]).
    ///
    /// Types are flattened supertypes first (an explicit post-order stack),
    /// each from its own fields and its direct supertypes' finished sets, so
    /// no type re-walks its ancestors and an inherited attribute is shared,
    /// not copied. `budget` is charged every attribute and lineage field a
    /// type's flattening reads.
    fn compute_effective(
        &self,
        table: &FieldTable<'_>,
        scratch: &Scratch<'_>,
        check_widening: bool,
    ) -> Admission<EffectiveStorage> {
        let mut effective: OrderedIndex<EffectiveId, Vec<usize>> = OrderedIndex::default();
        let mut slots = Vec::new();
        let mut marks =
            FlattenMarks::new(table.len(), table.name_count(), scratch, check_widening)?;
        for (root, declaration) in &self.object_types {
            if effective.contains_key(root) {
                continue;
            }
            let mut path: Vec<(&ObjectTypeDeclaration, usize)> = Vec::new();
            scratch.push(&mut path, (declaration, 0))?;
            while let Some((node, next)) = path.last_mut() {
                let node = *node;
                if let Some(supertype) = node.supertypes.get(*next) {
                    *next += 1;
                    if !effective.contains_key(supertype) {
                        if let Some(general) = self.object_types.get(supertype) {
                            scratch.push(&mut path, (general, 0))?;
                        }
                    }
                    continue;
                }
                path.pop();
                let attributes =
                    match self.flatten(node, &effective, table, &mut marks, &mut slots, scratch) {
                        Ok(attributes) => attributes,
                        Err(stopped) => return Err(stopped.at(&node.name, scratch)),
                    };
                effective.try_insert(scratch.effective(&node.key)?, attributes, scratch)?;
            }
        }
        Ok(EffectiveStorage {
            index: effective,
            slots,
        })
    }

    /// One object type's effective attribute set, from its own fields and
    /// its direct supertypes' already flattened sets.
    ///
    /// Every attribute standing for a common field is one redefinition
    /// group (a union-find over the fields their lineages name). A group of
    /// one is kept as it is. A larger group keeps only the attribute whose
    /// owner is a proper descendant of every other member's owner, with the
    /// members' lineages merged into it; a group with no such member is
    /// QSpec FR-151's conflict.
    fn flatten(
        &self,
        declaration: &ObjectTypeDeclaration,
        effective: &OrderedIndex<EffectiveId, Vec<usize>>,
        table: &FieldTable<'_>,
        marks: &mut FlattenMarks,
        slots: &mut Vec<AttributeSlot>,
        scratch: &Scratch<'_>,
    ) -> Result<Vec<usize>, Stopped> {
        marks.next_type();
        let mut candidates: Vec<usize> = Vec::new();
        let mut fresh: Vec<bool> = Vec::new();
        for (field_index, field) in declaration.attributes.iter().enumerate() {
            let attribute =
                own_attribute(&declaration.key, field_index, field, table, slots, scratch)?;
            if let Some(slot) = slots.get(attribute) {
                marks.claim_identity(slot.identity, candidates.len());
            }
            scratch.push(&mut candidates, attribute)?;
            scratch.push(&mut fresh, true)?;
        }
        for supertype in &declaration.supertypes {
            let inherited = effective.get(supertype).map_or(&[][..], Vec::as_slice);
            scratch.poll()?;
            for &attribute in inherited {
                // A diamond passes one field down two paths: keep it once,
                // with both paths' lineages when they differ.
                let Some(inherited_slot) = slots.get(attribute) else {
                    continue;
                };
                match marks.identity(inherited_slot.identity) {
                    None => {
                        marks.claim_identity(inherited_slot.identity, candidates.len());
                        scratch.push(&mut candidates, attribute)?;
                        scratch.push(&mut fresh, false)?;
                    }
                    Some(kept) => {
                        let Some(&existing) = candidates.get(kept) else {
                            continue;
                        };
                        scratch.poll()?;
                        if existing == attribute
                            || slots
                                .get(existing)
                                .is_some_and(|slot| slot.members == inherited_slot.members)
                        {
                            continue;
                        }
                        let merged = merge(existing, [existing, attribute], slots, scratch)?;
                        if let (Some(slot), Some(flag)) =
                            (candidates.get_mut(kept), fresh.get_mut(kept))
                        {
                            *slot = merged;
                            *flag = true;
                        }
                    }
                }
            }
        }

        let mut groups = UnionFind::new(candidates.len(), scratch)?;
        for (index, &attribute) in candidates.iter().enumerate() {
            let Some(slot) = slots.get(attribute) else {
                continue;
            };
            scratch.poll()?;
            for &member in &slot.members {
                match marks.holder(member) {
                    Some(holder) => groups.union(holder, index, member),
                    None => marks.hold(member, index),
                }
            }
        }

        let mut members_of: OrderedIndex<usize, Vec<usize>> = OrderedIndex::default();
        let mut roots = Vec::new();
        for index in 0..candidates.len() {
            let root = groups.find(index);
            scratch.push(&mut roots, root)?;
            if groups.size(root) > 1 {
                if let Some(members) = members_of.get_mut(&root) {
                    scratch.push(members, index)?;
                } else {
                    let mut members = Vec::new();
                    scratch.push(&mut members, index)?;
                    members_of.try_insert(root, members, scratch)?;
                }
            }
        }
        // Each group's surviving position, and its (possibly merged) attribute.
        let mut survivors: OrderedIndex<usize, (usize, usize)> = OrderedIndex::default();
        for (root, members) in &members_of {
            scratch.poll()?;
            let owner = |index: usize| {
                candidates
                    .get(index)
                    .and_then(|slot| slots.get(*slot))
                    .map(|slot| &slot.owner)
            };
            let properly = |sub: usize, sup: usize| -> Result<bool, Stop> {
                match (owner(sub), owner(sup)) {
                    (Some(sub), Some(sup)) => {
                        Ok(sub != sup && self.conforms_in(sub, sup, scratch)?)
                    }
                    _ => Ok(false),
                }
            };
            let mut best = members.first().copied().unwrap_or(*root);
            for &member in members {
                if properly(member, best)? {
                    best = member;
                }
            }
            let mut conflict = false;
            for &member in members {
                if member != best && !properly(best, member)? {
                    conflict = true;
                    break;
                }
            }
            let Some(&winner) = candidates.get(best) else {
                continue;
            };
            if conflict {
                // A group of two or more was joined over a common field, so
                // `shared` is always set; the winner's own field is named
                // otherwise, never an invented one.
                let mut shared = match groups.shared(*root) {
                    Some(position) => table.reference(position, scratch)?,
                    None => None,
                };
                if shared.is_none() {
                    if let Some(slot) = slots.get(winner) {
                        shared = table.reference(slot.identity, scratch)?;
                    }
                }
                let Some(shared) = shared else {
                    continue;
                };
                return Err(DeclarationCause::RedefinitionConflict(shared).into());
            }
            let merged = merge(
                winner,
                members
                    .iter()
                    .filter_map(|&member| candidates.get(member).copied()),
                slots,
                scratch,
            )?;
            if let Some(flag) = fresh.get_mut(best) {
                *flag |= merged != winner;
            }
            survivors.try_insert(*root, (best, merged), scratch)?;
        }

        let mut attributes = Vec::new();
        let mut checked = Vec::new();
        for (index, attribute) in candidates.into_iter().enumerate() {
            let root = roots.get(index).copied().unwrap_or(index);
            let is_fresh = fresh.get(index).copied().unwrap_or(true);
            match survivors.get(&root) {
                Some((best, merged)) if *best == index => {
                    scratch.push(&mut attributes, *merged)?;
                    scratch.push(&mut checked, is_fresh)?;
                }
                Some(_) => {}
                None => {
                    scratch.push(&mut attributes, attribute)?;
                    scratch.push(&mut checked, is_fresh)?;
                }
            }
        }
        // An attribute a supertype already admitted unchanged was checked
        // there; only this type's own and merged attributes can widen.
        for (&attribute, &fresh) in attributes.iter().zip(&checked) {
            if fresh && marks.check_widening {
                if let Some(widened) = self.widened(attribute, slots, table, scratch)? {
                    return Err(DeclarationCause::RedefinitionWidens(widened).into());
                }
            }
        }
        scratch.poll()?;
        for &attribute in &attributes {
            let taken = table
                .name_of(
                    slots
                        .get(attribute)
                        .map_or(usize::MAX, |slot| slot.identity),
                )
                .is_some_and(|name| !marks.claim_name(name));
            if taken {
                let name = slots
                    .get(attribute)
                    .and_then(|slot| table.field(slot.identity))
                    .map_or("", FieldDeclaration::name);
                return Err(DeclarationCause::DuplicateMember(scratch.text(name)?).into());
            }
        }
        Ok(attributes)
    }

    /// Construct a record from its supplied fields. An omitted `?` field is
    /// `absent`.
    pub fn record(
        &self,
        declaration: NodeKey,
        fields: Vec<(&str, FieldValue)>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Value, ConstructionError> {
        let scratch = Scratch::new(bounds, storage);
        let Some(CompositeShape::Record(declared)) = self.shape(&declaration, &scratch)? else {
            return refused(Component::Value, ConstructionCause::UnknownDeclaration);
        };
        let slots = fill_slots(self, declared, fields, bounds, storage)?;
        Ok(composite(
            declaration,
            slots,
            &Scratch::new(bounds, storage),
        )?)
    }

    /// Construct a tuple of exactly its declared arity.
    pub fn tuple(
        &self,
        declaration: NodeKey,
        positions: Vec<Value>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Value, ConstructionError> {
        let scratch = Scratch::new(bounds, storage);
        let declared = self.tuple_positions(&declaration, positions.len(), &scratch)?;
        for (position, (value_type, value)) in declared.iter().zip(&positions).enumerate() {
            if !self.admits_checked(value_type, value, &scratch)? {
                return refused(
                    Component::Position(position),
                    ConstructionCause::TypeMismatch,
                );
            }
        }
        let mut slots = scratch.vector(positions.len())?;
        for value in positions {
            scratch.push(&mut slots, FieldValue::Present(value))?;
        }
        Ok(composite(declaration, slots.into_boxed_slice(), &scratch)?)
    }

    /// Construct a sealed union value for a registry-resolved member, admitting
    /// each payload position against the member's declared type. An unsealed
    /// union grants no construction.
    pub fn union(
        &self,
        declaration: NodeKey,
        variant: VariantId,
        payload: Vec<Value>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Value, ConstructionError> {
        let scratch = Scratch::new(bounds, storage);
        let member = self.union_positions(&declaration, &variant, payload.len(), bounds)?;
        for (position, (value_type, value)) in member.positions.iter().zip(&payload).enumerate() {
            if !self.admits_checked(value_type, value, &scratch)? {
                return refused(
                    Component::Position(position),
                    ConstructionCause::TypeMismatch,
                );
            }
        }
        let Some(binding) = member.member() else {
            return refused(Component::Value, ConstructionCause::TypeMismatch);
        };
        match retain_union(self, binding, &member.positions, payload, &scratch) {
            Outcome::Completed(value) => Ok(value),
            Outcome::Stopped(stop) => Err(stop.into()),
        }
    }

    /// Evaluate payload positions in order, propagating the first stopped outcome,
    /// then retain the completed union once under the existing composite schedule.
    pub fn evaluate_union(
        &self,
        declaration: NodeKey,
        variant: VariantId,
        payload: Vec<Deferred<'_>>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Outcome<Value>, ConstructionRefusal> {
        let scratch = Scratch::new(bounds, storage);
        let member = match self.union_positions(&declaration, &variant, payload.len(), bounds) {
            Ok(member) => member,
            Err(ConstructionError::Refused(refusal)) => return Err(refusal),
            Err(ConstructionError::Stopped(stop)) => return Ok(Outcome::Stopped(stop)),
        };
        let Some(binding) = member.member() else {
            return refuse(Component::Value, ConstructionCause::TypeMismatch);
        };
        into_outcome((|| -> Result<Value, ConstructionError> {
            let mut values = scratch.vector(member.positions.len())?;
            for (value_type, expression) in member.positions.iter().zip(payload) {
                let value = admitted(self, value_type, expression(bounds), &scratch)?;
                scratch.push(&mut values, value)?;
            }
            match retain_union(self, binding, &member.positions, values, &scratch) {
                Outcome::Completed(value) => Ok(value),
                Outcome::Stopped(stop) => Err(stop.into()),
            }
        })())
    }

    fn union_positions(
        &self,
        declaration: &NodeKey,
        variant: &VariantId,
        supplied: usize,
        bounds: &filament_exact::Bounds,
    ) -> Result<&UnionMemberDeclaration, ConstructionError> {
        let Some((_, member)) = self.union_member(declaration, variant, bounds)? else {
            return refused(Component::Value, ConstructionCause::TypeMismatch);
        };
        if member.positions.len() != supplied {
            return refused(
                Component::Value,
                ConstructionCause::WrongArity {
                    declared: member.positions.len(),
                    supplied,
                },
            );
        }
        Ok(member)
    }

    /// Evaluate a record value expression. Every construction refusal is
    /// decided before any field expression runs. Field expressions then run in
    /// declaration order, whatever the source order; the first one that does
    /// not complete becomes the outcome and no later one runs.
    pub fn evaluate_record(
        &self,
        declaration: NodeKey,
        fields: Vec<(&str, FieldExpression<'_>)>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Outcome<Value>, ConstructionRefusal> {
        let scratch = Scratch::new(bounds, storage);
        let shape = match self.shape(&declaration, &scratch) {
            Ok(shape) => shape,
            Err(stop) => return Ok(Outcome::Stopped(stop)),
        };
        let Some(CompositeShape::Record(declared)) = shape else {
            return refuse(Component::Value, ConstructionCause::UnknownDeclaration);
        };
        let mut supplied = match match_names(declared, fields, &scratch) {
            Ok(supplied) => supplied,
            Err(SlotRefusal::Invalid(refusal)) => return Err(refusal),
            Err(SlotRefusal::Stopped(stop)) => return Ok(Outcome::Stopped(stop)),
        };
        into_outcome((|| -> Result<Value, ConstructionError> {
            let mut plan = scratch.vector(declared.len())?;
            for field in declared {
                let expression = supplied.remove(&field.name());
                let component = || Component::Field(field.name().to_owned());
                match (&expression, field.presence()) {
                    (None, Presence::Required) => {
                        return refused(component(), ConstructionCause::MissingField)
                    }
                    (Some(FieldExpression::Null), Presence::Required) => {
                        return refused(component(), ConstructionCause::NullForRequiredField)
                    }
                    (None | Some(FieldExpression::Null | FieldExpression::Evaluate(_)), _) => {}
                }
                scratch.push(&mut plan, (field, expression))?;
            }
            let mut slots = scratch.vector(plan.len())?;
            for (field, expression) in plan {
                let slot =
                    match expression {
                        None => FieldValue::Absent,
                        Some(FieldExpression::Null) => FieldValue::Null,
                        Some(FieldExpression::Evaluate(expression)) => FieldValue::Present(
                            admitted(self, field.value_type(), expression(bounds), &scratch)?,
                        ),
                    };
                scratch.push(&mut slots, slot)?;
            }
            Ok(composite(declaration, slots.into_boxed_slice(), &scratch)?)
        })())
    }

    /// Evaluate a tuple call `T(e, ...)`: the arity is checked first, then the
    /// arguments run in position order under the first-stopped rule.
    pub fn evaluate_tuple(
        &self,
        declaration: NodeKey,
        positions: Vec<Deferred<'_>>,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Result<Outcome<Value>, ConstructionRefusal> {
        let scratch = Scratch::new(bounds, storage);
        let declared = match self.tuple_positions(&declaration, positions.len(), &scratch) {
            Ok(declared) => declared,
            Err(error) => return into_outcome(Err(error)),
        };
        into_outcome((|| -> Result<Value, ConstructionError> {
            let mut slots = scratch.vector(declared.len())?;
            for (value_type, expression) in declared.iter().zip(positions) {
                let value = admitted(self, value_type, expression(bounds), &scratch)?;
                scratch.push(&mut slots, FieldValue::Present(value))?;
            }
            Ok(composite(declaration, slots.into_boxed_slice(), &scratch)?)
        })())
    }

    fn tuple_positions(
        &self,
        declaration: &NodeKey,
        supplied: usize,
        scratch: &Scratch<'_>,
    ) -> Result<&[ValueType], ConstructionError> {
        let Some(CompositeShape::Tuple(declared)) = self.shape(declaration, scratch)? else {
            return refused(Component::Value, ConstructionCause::UnknownDeclaration);
        };
        if declared.len() != supplied {
            return refused(
                Component::Value,
                ConstructionCause::WrongArity {
                    declared: declared.len(),
                    supplied,
                },
            );
        }
        Ok(declared)
    }

    fn shape(
        &self,
        declaration: &NodeKey,
        scratch: &Scratch<'_>,
    ) -> Result<Option<&CompositeShape>, Stop> {
        Ok(self.composite_in(declaration, scratch)?.map(|d| &d.shape))
    }
}

/// Every admitted object type's proper ancestors, as positions in key
/// order: four bytes an ancestor, so the closure of a deep chain stays
/// small.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Ancestry {
    positions: OrderedIndex<EffectiveId, u32>,
    /// By position: that type's proper ancestors, ascending.
    ancestors: Vec<Vec<u32>>,
}

impl Ancestry {
    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn of_with_comparison<E>(
        &self,
        key: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<Option<&[u32]>, E> {
        let Some(position) = self.positions.get_with_comparison(key, before, compare)? else {
            return Ok(None);
        };
        Ok(self.ancestors.get(*position as usize).map(Vec::as_slice))
    }

    /// Whether `ancestor` is a proper ancestor of `key`.
    fn is_ancestor(&self, key: &EffectiveId, ancestor: &EffectiveId) -> bool {
        let mut no_work = || Ok::<(), core::convert::Infallible>(());
        match self.is_ancestor_with_work(key, ancestor, &mut no_work) {
            Ok(is_ancestor) => is_ancestor,
            Err(never) => match never {},
        }
    }

    fn is_ancestor_with_work<Error>(
        &self,
        key: &EffectiveId,
        ancestor: &EffectiveId,
        before_comparison: &mut impl FnMut() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.is_ancestor_with_comparison(key, ancestor, before_comparison, &mut |left, right| {
            Ok(left.cmp(right))
        })
    }

    #[implements("FR-137-AC-1", "FR-137-AC-5")]
    fn is_ancestor_with_comparison<E>(
        &self,
        key: &EffectiveId,
        ancestor: &EffectiveId,
        before: &mut impl FnMut() -> Result<(), E>,
        compare: &mut impl FnMut(&EffectiveId, &EffectiveId) -> Result<core::cmp::Ordering, E>,
    ) -> Result<bool, E> {
        let ancestors = self.of_with_comparison(key, before, compare)?;
        let position = self
            .positions
            .get_with_comparison(ancestor, before, compare)?;
        match (ancestors, position) {
            (Some(ancestors), Some(position)) => {
                Ok(
                    binary_search_with_work(ancestors, |ancestor| ancestor.cmp(position), before)?
                        .is_some(),
                )
            }
            _ => Ok(false),
        }
    }
}

/// `field`'s own attribute, declared by `owner`: it stands for itself and
/// every field it redefines, transitively. [`TypeEnvironment::check_redefinitions`]
/// has admitted every link, and each one moves to a proper ancestor of an
/// acyclic graph; `budget` is charged each link all the same.
fn own_attribute(
    owner: &EffectiveId,
    field_index: usize,
    field: &FieldDeclaration,
    table: &FieldTable<'_>,
    slots: &mut Vec<AttributeSlot>,
    scratch: &Scratch<'_>,
) -> Result<usize, Stopped> {
    let identity = match table.position_parts(owner, field.name()) {
        Some(identity) => identity,
        None => {
            return Err(DeclarationCause::RedefinitionTarget(FieldRef {
                owner: scratch.effective(owner)?,
                name: scratch.text(field.name())?,
            })
            .into())
        }
    };
    let mut members = Vec::new();
    scratch.push(&mut members, identity)?;
    let mut next = field.redefines();
    while let Some(target) = next {
        scratch.poll()?;
        let position = match table.position(target) {
            Some(position) => position,
            None => {
                return Err(DeclarationCause::RedefinitionTarget(try_clone_field_ref(
                    target, scratch,
                )?)
                .into())
            }
        };
        scratch.push(&mut members, position)?;
        next = table.field(position).and_then(FieldDeclaration::redefines);
    }
    members.sort_unstable();
    members.dedup();
    let index = slots.len();
    scratch.push(
        slots,
        AttributeSlot {
            owner: scratch.effective(owner)?,
            field_index,
            members,
            identity,
        },
    )?;
    Ok(index)
}

/// `winner` standing for every field any of `group` stands for. `winner`
/// itself, shared, when it already does.
fn merge(
    winner: usize,
    group: impl IntoIterator<Item = usize>,
    slots: &mut Vec<AttributeSlot>,
    scratch: &Scratch<'_>,
) -> Result<usize, Stopped> {
    let mut members: Vec<usize> = Vec::new();
    for index in group {
        if let Some(attribute) = slots.get(index) {
            scratch.poll()?;
            try_extend_clone(&mut members, &attribute.members, scratch)?;
        }
    }
    let Some(winner_slot) = slots.get(winner) else {
        return Ok(winner);
    };
    scratch.poll()?;
    try_extend_clone(&mut members, &winner_slot.members, scratch)?;
    members.sort_unstable();
    members.dedup();
    if members == winner_slot.members {
        return Ok(winner);
    }
    let index = slots.len();
    scratch.push(
        slots,
        AttributeSlot {
            owner: scratch.effective(&winner_slot.owner)?,
            field_index: winner_slot.field_index,
            members,
            identity: winner_slot.identity,
        },
    )?;
    Ok(index)
}

/// Every object-type field of one admission, numbered in [`FieldRef`]
/// order (owner, then name), so a sorted list of positions and the sorted
/// list of the fields they name line up. Names are numbered too, for the
/// duplicate-member check.
struct FieldTable<'e> {
    /// By position: the owner, the declaration and the name's number.
    fields: Vec<(&'e EffectiveId, &'e FieldDeclaration, usize, usize)>,
    names: usize,
}

impl<'e> FieldTable<'e> {
    fn new(
        object_types: &'e OrderedIndex<EffectiveId, ObjectTypeDeclaration>,
        scratch: &Scratch<'_>,
    ) -> Admission<Self> {
        let mut fields = Vec::new();
        for declaration in object_types.values() {
            for (field_index, field) in declaration.attributes.iter().enumerate() {
                scratch.push(&mut fields, (&declaration.key, field, 0, field_index))?;
            }
        }
        fields.sort_unstable_by(
            |(left_owner, left_field, _, _), (right_owner, right_field, _, _)| {
                (left_owner, left_field.name()).cmp(&(right_owner, right_field.name()))
            },
        );
        let mut names: Vec<&str> = Vec::new();
        scratch.reserve(&mut names, fields.len())?;
        names.extend(fields.iter().map(|(_, field, _, _)| field.name()));
        names.sort_unstable();
        names.dedup();
        for (_, field, number, _) in &mut fields {
            if let Ok(position) = names.binary_search(&field.name()) {
                *number = position;
            }
        }
        Ok(Self {
            fields,
            names: names.len(),
        })
    }

    fn len(&self) -> usize {
        self.fields.len()
    }

    fn name_count(&self) -> usize {
        self.names
    }

    fn position(&self, field: &FieldRef) -> Option<usize> {
        self.position_parts(&field.owner, field.name.as_str())
    }

    fn position_parts(&self, owner: &EffectiveId, name: &str) -> Option<usize> {
        self.fields
            .binary_search_by(|(stored_owner, declared, _, _)| {
                (*stored_owner, declared.name()).cmp(&(owner, name))
            })
            .ok()
    }

    fn field(&self, position: usize) -> Option<&'e FieldDeclaration> {
        self.fields.get(position).map(|(_, field, _, _)| *field)
    }

    fn name_of(&self, position: usize) -> Option<usize> {
        self.fields.get(position).map(|(_, _, name, _)| *name)
    }

    fn reference(&self, position: usize, scratch: &Scratch<'_>) -> Admission<Option<FieldRef>> {
        self.fields
            .get(position)
            .map(|(owner, field, _, _)| {
                Ok(FieldRef {
                    owner: scratch.effective(owner)?,
                    name: scratch.text(field.name())?,
                })
            })
            .transpose()
    }
}

/// Per-type marks for [`TypeEnvironment::flatten`], reused across types:
/// a mark counts only when it carries the current type's epoch, so moving
/// to the next type clears every mark at once.
struct FlattenMarks {
    epoch: u64,
    check_widening: bool,
    /// By field position: the candidate holding that field as its identity.
    identities: Vec<(u64, usize)>,
    /// By field position: the first candidate whose lineage names it.
    holders: Vec<(u64, usize)>,
    /// By name number: whether a kept attribute already has that name.
    names: Vec<u64>,
}

impl FlattenMarks {
    fn new(
        fields: usize,
        names: usize,
        scratch: &Scratch<'_>,
        check_widening: bool,
    ) -> Admission<Self> {
        let mut identities = Vec::new();
        scratch.reserve(&mut identities, fields)?;
        identities.resize(fields, (0, 0));
        let mut holders = Vec::new();
        scratch.reserve(&mut holders, fields)?;
        holders.resize(fields, (0, 0));
        let mut marks = Vec::new();
        scratch.reserve(&mut marks, names)?;
        marks.resize(names, 0);
        Ok(Self {
            epoch: 0,
            check_widening,
            identities,
            holders,
            names: marks,
        })
    }

    fn next_type(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
    }

    fn marked(marks: &[(u64, usize)], epoch: u64, position: usize) -> Option<usize> {
        marks
            .get(position)
            .filter(|(mark, _)| *mark == epoch)
            .map(|(_, candidate)| *candidate)
    }

    fn identity(&self, position: usize) -> Option<usize> {
        Self::marked(&self.identities, self.epoch, position)
    }

    fn claim_identity(&mut self, position: usize, candidate: usize) {
        if let Some(mark) = self.identities.get_mut(position) {
            *mark = (self.epoch, candidate);
        }
    }

    fn holder(&self, position: usize) -> Option<usize> {
        Self::marked(&self.holders, self.epoch, position)
    }

    fn hold(&mut self, position: usize, candidate: usize) {
        if let Some(mark) = self.holders.get_mut(position) {
            *mark = (self.epoch, candidate);
        }
    }

    /// Mark `name` taken; `false` when it already was.
    fn claim_name(&mut self, name: usize) -> bool {
        match self.names.get_mut(name) {
            Some(mark) if *mark == self.epoch => false,
            Some(mark) => {
                *mark = self.epoch;
                true
            }
            None => true,
        }
    }
}

/// Redefinition groups: a union-find over one type's candidates, joined
/// whenever two lineages name a common field. Each group remembers the
/// first such field, for the conflict refusal.
struct UnionFind {
    parent: Vec<usize>,
    size: Vec<usize>,
    shared: Vec<Option<usize>>,
}

impl UnionFind {
    fn new(len: usize, scratch: &Scratch<'_>) -> Admission<Self> {
        let mut parent = Vec::new();
        scratch.reserve(&mut parent, len)?;
        parent.extend(0..len);
        let mut size = Vec::new();
        scratch.reserve(&mut size, len)?;
        size.resize(len, 1);
        let mut shared = Vec::new();
        scratch.reserve(&mut shared, len)?;
        shared.resize(len, None);
        Ok(Self {
            parent,
            size,
            shared,
        })
    }

    fn find(&mut self, mut node: usize) -> usize {
        loop {
            let parent = self.parent.get(node).copied().unwrap_or(node);
            if parent == node {
                return node;
            }
            let grandparent = self.parent.get(parent).copied().unwrap_or(parent);
            if let Some(slot) = self.parent.get_mut(node) {
                *slot = grandparent;
            }
            node = grandparent;
        }
    }

    /// Join `left`'s and `right`'s groups over the common field `field`.
    fn union(&mut self, left: usize, right: usize, field: usize) {
        let (left, right) = (self.find(left), self.find(right));
        if left == right {
            return;
        }
        let (small, large) = if self.size(left) < self.size(right) {
            (left, right)
        } else {
            (right, left)
        };
        let merged = self.size(small).saturating_add(self.size(large));
        let shared = self.shared(large).or(self.shared(small)).or(Some(field));
        if let Some(slot) = self.parent.get_mut(small) {
            *slot = large;
        }
        if let Some(slot) = self.size.get_mut(large) {
            *slot = merged;
        }
        if let Some(slot) = self.shared.get_mut(large) {
            *slot = shared;
        }
    }

    fn size(&self, root: usize) -> usize {
        self.size.get(root).copied().unwrap_or(1)
    }

    fn shared(&self, root: usize) -> Option<usize> {
        self.shared.get(root).copied().flatten()
    }
}

fn duplicate_name<'a>(
    fields: &'a [FieldDeclaration],
    scratch: &Scratch<'_>,
) -> Admission<Option<&'a str>> {
    let mut seen: OrderedIndex<&str, ()> = OrderedIndex::default();
    for field in fields {
        if seen.try_insert(field.name(), (), scratch)?.is_some() {
            return Ok(Some(field.name()));
        }
    }
    Ok(None)
}

/// The completed value of a deferred expression, which a checked program
/// guarantees is a member of `value_type`. Its callers are the `evaluate_*`
/// constructors above.
fn admitted(
    types: &TypeEnvironment,
    value_type: &ValueType,
    outcome: Outcome<Value>,
    scratch: &Scratch<'_>,
) -> Result<Value, Stop> {
    let value = match outcome {
        Outcome::Completed(value) => value,
        Outcome::Stopped(stop) => return Err(stop),
    };
    if types.admits_checked(value_type, &value, scratch)? {
        Ok(value)
    } else {
        Err(invariant(CheckedInvariantCause::DeferredResultNotAdmitted))
    }
}

/// Refuse construction of `component` with `cause`, as a construction error.
fn refused<T>(component: Component, cause: ConstructionCause) -> Result<T, ConstructionError> {
    refuse(component, cause).map_err(ConstructionError::from)
}

/// A construction result as the evaluator's outcome: a stop is the outcome,
/// a refusal is the error.
fn into_outcome(
    result: Result<Value, ConstructionError>,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    match result {
        Ok(value) => Ok(Outcome::Completed(value)),
        Err(ConstructionError::Refused(refusal)) => Err(refusal),
        Err(ConstructionError::Stopped(stop)) => Ok(Outcome::Stopped(stop)),
    }
}

/// Retain a union whose payload this layer already admitted.
fn retain_union(
    types: &TypeEnvironment,
    binding: &UnionMember,
    positions: &[ValueType],
    values: Vec<Value>,
    scratch: &Scratch<'_>,
) -> Outcome<Value> {
    let mut payload: Vec<Deferred<'static>> = match scratch.vector(values.len()) {
        Ok(payload) => payload,
        Err(stop) => return Outcome::Stopped(stop),
    };
    for value in values {
        let expression: Deferred<'static> =
            match scratch.boxed(move |_: &filament_exact::Bounds| Outcome::Completed(value)) {
                Ok(expression) => expression,
                Err(stop) => return Outcome::Stopped(stop),
            };
        if let Err(stop) = scratch.push(&mut payload, expression) {
            return Outcome::Stopped(stop);
        }
    }
    // The registry keys a recursive position by its handle; the payload
    // carries the final-key declaration, so the kernel admits against the
    // resolved runtime types.
    let mut resolved = match scratch.vector(positions.len()) {
        Ok(resolved) => resolved,
        Err(stop) => return Outcome::Stopped(stop),
    };
    for position in positions {
        let runtime = match types.runtime_type(position, scratch.bounds(), scratch.storage()) {
            Ok(Some(runtime)) => Ok(runtime),
            Ok(None) => position.checked_copy(scratch.bounds(), scratch.storage()),
            Err(stop) => Err(stop),
        };
        match runtime.and_then(|runtime| scratch.push(&mut resolved, runtime)) {
            Ok(()) => {}
            Err(stop) => return Outcome::Stopped(stop),
        }
    }
    filament_exact::evaluate_union(
        &resolved,
        binding.clone(),
        payload,
        scratch.bounds(),
        scratch.storage(),
    )
}

/// The grammar's equality operators.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EqualityOperator {
    /// `=`.
    Equal,
    /// `!=`: the same schedule, retaining the negated Boolean.
    NotEqual,
}

impl EqualityOperator {
    /// Apply the written operator to a completed equality relation. Callers
    /// propagate stops before using this decision.
    pub fn apply_to_equality(self, equal: bool) -> bool {
        equal == (self == Self::Equal)
    }

    fn comparison(self) -> ComparisonOperator {
        match self {
            Self::Equal => ComparisonOperator::Equal,
            Self::NotEqual => ComparisonOperator::NotEqual,
        }
    }
}

/// The static type of one equality operand.
#[derive(Debug, Eq, PartialEq)]
pub struct EqualityOperand {
    source: ValueType,
    target: Option<ValueType>,
}

impl EqualityOperand {
    /// An operand `e` of static type `source`.
    pub fn typed(source: ValueType) -> Self {
        Self {
            source,
            target: None,
        }
    }

    /// An operand `convert<target>(e)` for `e` of static type `source`.
    pub fn converted(source: ValueType, target: ValueType) -> Self {
        Self {
            source,
            target: Some(target),
        }
    }

    /// The `convert<target>` target, when the operand converts.
    pub fn target(&self) -> Option<&ValueType> {
        self.target.as_ref()
    }

    /// The comparison type.
    fn comparison_type(&self) -> &ValueType {
        self.target.as_ref().unwrap_or(&self.source)
    }
}

/// The schedule QSpec FR-149 selects from the common type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EqualitySchedule {
    /// A top-level IEEE pair: the FR-148 `numericEqual` schedule.
    Float,
    /// A top-level text pair: the QSpec FR-141 text schedule.
    Text,
    /// A top-level enumeration pair: `enum.*`.
    Enum,
    /// A top-level quantity pair: the QSpec FR-142 comparison schedule.
    Quantity,
    /// Every other common type: the occurrence-pair plan.
    Plan,
}

/// Why checking an equality produced no [`CheckedEquality`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EqualityCheckError {
    /// The operands are not comparable.
    IllTyped(IllTyped),
    /// Checking stopped: cancellation, a value limit or a storage stop.
    Stopped(Stop),
}

impl From<IllTyped> for EqualityCheckError {
    fn from(refusal: IllTyped) -> Self {
        Self::IllTyped(refusal)
    }
}

impl From<Stop> for EqualityCheckError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// A type-checked equality expression.
#[derive(Debug, Eq, PartialEq)]
pub struct CheckedEquality {
    operator: EqualityOperator,
    left: EqualityOperand,
    right: EqualityOperand,
    schedule: EqualitySchedule,
    /// The unit of every top-level quantity type the operands name, resolved
    /// at checking, so evaluation reads no package table.
    units: UnitTable,
    /// The checked `VariantId -> EnumValue`
    /// index, captured at checking so `Self::evaluate` needs no extra
    /// argument. Empty and never consulted unless `schedule` is
    /// `EqualitySchedule::Enum`. Filtered to only the compared
    /// operands' own `EnumShape` -- never the whole package's enum-member
    /// index -- so a checked package with many sizeable enums does not
    /// retain O(equality nodes x total enum members) in its checked IR.
    enum_members: EnumMemberIndex,
}

impl TypeEnvironment {
    /// Type-check `left op right` against this environment's unit table.
    /// Every refusal is made before any charge. `enum_members` is the
    /// checked `VariantId -> EnumValue` index:
    /// `TypeEnvironment` itself holds no enum declarations (those are the
    /// checker's scope's), so a
    /// caller checking an `Enum`-scheduled equality supplies it here, once,
    /// rather than [`CheckedEquality::evaluate`] taking it as an extra
    /// argument every caller -- including every non-enum test -- would
    /// otherwise need to thread through. An empty index is correct for any
    /// caller that never checks an enum equality.
    pub fn check_equality(
        &self,
        operator: EqualityOperator,
        left: EqualityOperand,
        right: EqualityOperand,
        enum_members: &EnumMemberIndex,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<CheckedEquality, EqualityCheckError> {
        self.check_equality_in(
            &UnitScope::new(&self.units),
            operator,
            left,
            right,
            &|shape: &EnumShape, bounds: &Bounds, storage: &StorageBudget| {
                enum_members.filtered(shape.variants().cloned(), bounds, storage)
            },
            bounds,
            storage,
        )
    }

    /// [`Self::check_equality`] against one checking stage's units, which
    /// add the compound units its expressions formed. `enum_members` gives
    /// the member index of one compared enum shape: exactly its own
    /// members. a checker's scope answers it from a table built
    /// once per shape, so an equality does not copy its enum.
    pub fn check_equality_in(
        &self,
        units: &UnitScope<'_>,
        operator: EqualityOperator,
        left: EqualityOperand,
        right: EqualityOperand,
        enum_members: &dyn Fn(&EnumShape, &Bounds, &StorageBudget) -> Result<EnumMemberIndex, Stop>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<CheckedEquality, EqualityCheckError> {
        let scratch = Scratch::new(bounds, storage);
        let ill_typed = |cause| -> Result<CheckedEquality, EqualityCheckError> {
            Err(IllTyped { cause }.into())
        };
        for operand in [&left, &right] {
            for value_type in core::iter::once(&operand.source).chain(operand.target.iter()) {
                let refusal = self.walk_type_refusal(
                    value_type,
                    &mut |_| scratch.poll(),
                    &FallibleTypeStorage(&scratch),
                )?;
                if let Some(refusal) = refusal {
                    return ill_typed(refusal.cause());
                }
            }
        }
        let resolve = |operand: EqualityOperand| -> Result<Option<EqualityOperand>, Stop> {
            let Some(source) = self.runtime_type(&operand.source, bounds, storage)? else {
                return Ok(None);
            };
            let target = match operand.target {
                Some(target) => {
                    let Some(target) = self.runtime_type(&target, bounds, storage)? else {
                        return Ok(None);
                    };
                    Some(target)
                }
                None => None,
            };
            Ok(Some(EqualityOperand { source, target }))
        };
        let (Some(left), Some(right)) = (resolve(left)?, resolve(right)?) else {
            return ill_typed(IllTypedCause::TypeMismatch);
        };
        for operand in [&left, &right] {
            if let Some(target) = &operand.target {
                if !admits_equality_conversion(&operand.source, target, units, bounds, storage)? {
                    return ill_typed(IllTypedCause::TypeMismatch);
                }
            }
        }
        // Every top-level quantity type resolves, or the operands name a unit
        // this package has not admitted (as an unknown enum declaration is a
        // type mismatch at checking).
        let mut resolved = UnitTable::default();
        for value_type in [&left.source, &right.source]
            .into_iter()
            .chain(left.target.iter())
            .chain(right.target.iter())
        {
            if let Some(id) = top_level_unit(value_type) {
                let Some(unit) = units.get(id.clone()) else {
                    return ill_typed(IllTypedCause::TypeMismatch);
                };
                resolved.insert_held(id, unit.copy(&scratch)?, &scratch)?;
            }
        }
        let (left_type, right_type) = (left.comparison_type(), right.comparison_type());
        // QSpec FR-154: a top-level bounded quantity is read as `Quantity<u>`
        // by comparison and equality; the bounds play no part.
        let (left_read, right_read) = (bounded_read(left_type), bounded_read(right_type));
        let left_type = left_read.as_ref().unwrap_or(left_type);
        let right_type = right_read.as_ref().unwrap_or(right_type);
        let reference_conforms = match (left_type, right_type) {
            (ValueType::Reference(l), ValueType::Reference(r)) => {
                self.conforms_in(l, r, &scratch)? || self.conforms_in(r, l, &scratch)?
            }
            _ => false,
        };
        let schedule = match (left_type, right_type) {
            (ValueType::Float(left), ValueType::Float(right)) if left == right => {
                EqualitySchedule::Float
            }
            (ValueType::Text(l), ValueType::Text(r)) if l.profile() != r.profile() => {
                return ill_typed(IllTypedCause::DistinctTextProfiles)
            }
            (ValueType::Text(_), ValueType::Text(_)) => EqualitySchedule::Text,
            (ValueType::String, ValueType::Text(_)) | (ValueType::Text(_), ValueType::String) => {
                return ill_typed(IllTypedCause::TypeMismatch)
            }
            (ValueType::Enum(l), ValueType::Enum(r)) if l != r => {
                return ill_typed(IllTypedCause::DistinctEnumDeclarations)
            }
            (ValueType::Enum(_), ValueType::Enum(_)) => EqualitySchedule::Enum,
            (ValueType::Quantity(l), ValueType::Quantity(r))
                if resolved
                    .get(l.clone())
                    .zip(resolved.get(r.clone()))
                    .is_some_and(|(l, r)| !l.has_dimension_of(r)) =>
            {
                return ill_typed(IllTypedCause::IncompatibleDimensions)
            }
            (ValueType::Quantity(l), ValueType::Quantity(r)) if l != r => {
                return ill_typed(IllTypedCause::DistinctUnits)
            }
            (ValueType::Quantity(_), ValueType::Quantity(_)) => EqualitySchedule::Quantity,
            // A carried quantity has the same runtime `Value::Quantity`
            // representation, but only identical carried types reach this
            // schedule through the equality-conversion table above.
            (ValueType::CarriedQuantity(left), ValueType::CarriedQuantity(right))
                if left == right =>
            {
                EqualitySchedule::Quantity
            }
            // QSpec FR-153 names a population binding only as the direct operand of
            // `allInstances`/`lookup`, never as an equality operand: refuse it
            // here rather than falling into the `l == r` plan schedule below,
            // which would otherwise accept `p == p` and only fail at
            // evaluation (`plan_pairs`'s own checked-invariant catch-all).
            (ValueType::Population(_), _) | (_, ValueType::Population(_)) => {
                return ill_typed(IllTypedCause::OperatorIneligible)
            }
            // QSpec FR-153-AC-6 / QSpec TC-198 L08: a `Reference<A>` and a
            // `Reference<B>` denote the same real object when one type
            // conforms to the other, as `lookup<A>(p, rb) = rb` does. The
            // plan compares the two references' full identity whatever
            // their static types, so this admits more pairs and decides
            // none differently.
            (ValueType::Reference(l), ValueType::Reference(r)) if reference_conforms => {
                EqualitySchedule::Plan
            }
            (l, r) if self.same_type(l, r, bounds)? => EqualitySchedule::Plan,
            _ => return ill_typed(IllTypedCause::TypeMismatch),
        };
        // Retain only the compared enum declaration's own
        // members (`left_type`'s `EnumShape`, which schedule selection
        // above already confirmed equals `right_type`'s), not a clone of
        // the whole package's `enum_members` index. Computed before `left`
        // moves into the struct literal below, since `left_type` borrows it.
        let enum_members = match (schedule, left_type) {
            (EqualitySchedule::Enum, ValueType::Enum(shape)) => {
                enum_members(shape, bounds, storage)?
            }
            _ => EnumMemberIndex::empty(&scratch)?,
        };
        Ok(CheckedEquality {
            operator,
            left,
            right,
            schedule,
            units: resolved,
            enum_members,
        })
    }
}

impl EqualityOperand {
    fn copy_in(&self, scratch: &Scratch<'_>) -> Result<Self, Stop> {
        Ok(Self {
            source: self
                .source
                .checked_copy(scratch.bounds(), scratch.storage())?,
            target: self
                .target
                .as_ref()
                .map(|target| target.checked_copy(scratch.bounds(), scratch.storage()))
                .transpose()?,
        })
    }
}

impl CheckedEquality {
    /// Copy this checked equality under the caller's bounds and storage
    /// budget: operands, unit table and enum member index, all reserved
    /// before they grow and held under one lease for the operation.
    ///
    /// The copy reproduces the checked state as held; it re-runs no checking.
    ///
    /// # Errors
    ///
    /// The kernel stop of the caller's bounds or storage budget; no copied
    /// byte stays reserved after a failure.
    #[implements("FR-137-AC-4", "FR-137-AC-5")]
    pub fn checked_copy(&self, bounds: &Bounds, storage: &StorageBudget) -> Result<Self, Stop> {
        let scratch = Scratch::new(bounds, storage);
        Ok(Self {
            operator: self.operator,
            left: self.left.copy_in(&scratch)?,
            right: self.right.copy_in(&scratch)?,
            schedule: self.schedule,
            units: self.units.copy_in(&scratch)?,
            enum_members: self.enum_members.copy_in(&scratch)?,
        })
    }

    /// The selected schedule.
    pub fn schedule(&self) -> EqualitySchedule {
        self.schedule
    }

    /// Evaluate over the two completed operand values, left conversion first.
    /// `types` must be the environment that checked this equality: a
    /// composite operand is admitted by conformance under it, so another
    /// environment (including `TypeEnvironment::default()`) refuses a
    /// conforming child with `EqualityOperandSourceNotAdmitted`.
    /// Neither source value is changed. For the `Enum` schedule, a bare
    /// kernel `Value::Enum` carries only its `VariantId`
    /// and rank, so this resolves each side back to its full declaration/
    /// ordered/case data through the `enum_members` index captured at
    /// checking before calling [`crate::enumeration::compare_enum`],
    /// which needs none of the other schedules' declaration or unit data.
    /// Cancellation, a storage bound or an allocator denial is the kernel
    /// stop, unchanged.
    #[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    pub fn evaluate(
        &self,
        types: &TypeEnvironment,
        left: &Value,
        right: &Value,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
    ) -> Outcome<bool> {
        match self.run(types, left, right, &Scratch::new(bounds, storage)) {
            Ok(equal) => Outcome::Completed(equal),
            Err(stop) => Outcome::Stopped(stop),
        }
    }

    #[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
    fn run(
        &self,
        types: &TypeEnvironment,
        left: &Value,
        right: &Value,
        scratch: &Scratch<'_>,
    ) -> Result<bool, Stop> {
        let (bounds, storage) = (scratch.bounds(), scratch.storage());
        scratch.poll()?;
        let units = UnitScope::new(&self.units);
        let left = operand_value_in(types, &self.left, left, &units, scratch)?;
        let right = operand_value_in(types, &self.right, right, &units, scratch)?;
        scratch.poll()?;
        let operator = self.operator.comparison();
        let scheduled = match (self.schedule, left.as_value(), right.as_value()) {
            (EqualitySchedule::Float, Value::Float(left), Value::Float(right)) => {
                let numeric = filament_exact::compare_ieee(
                    filament_exact::IeeeComparison::NumericEqual,
                    *left,
                    *right,
                    bounds,
                )
                .map_err(|error| {
                    invariant(CheckedInvariantCause::ScheduledComparisonRefused {
                        cause: error.cause,
                    })
                })?;
                return Ok(outcome_result(numeric)? == (self.operator == EqualityOperator::Equal));
            }
            (EqualitySchedule::Text, Value::Text(left), Value::Text(right)) => {
                filament_exact::compare_text(operator, left, right, bounds, storage)
            }
            (EqualitySchedule::Enum, Value::Enum(left), Value::Enum(right)) => {
                let (Some(left), Some(right)) = (
                    self.enum_members.resolve_in(left.variant(), scratch)?,
                    self.enum_members.resolve_in(right.variant(), scratch)?,
                ) else {
                    return Err(invariant(
                        CheckedInvariantCause::EqualityEnumVariantUnresolved,
                    ));
                };
                crate::enumeration::compare_enum(operator, left, right, bounds, storage)
            }
            (EqualitySchedule::Quantity, Value::Quantity(left), Value::Quantity(right)) => {
                let (Some(left), Some(right)) = (units.resolve(left), units.resolve(right)) else {
                    return Err(invariant(CheckedInvariantCause::EqualityUnitUnresolved));
                };
                crate::quantity::compare_quantity(operator, left, right, bounds, storage)
            }
            (EqualitySchedule::Plan, _, _) => {
                let equal = outcome_result(filament_exact::planned_equality(
                    left.as_value(),
                    right.as_value(),
                    bounds,
                ))?;
                return Ok(self.operator.apply_to_equality(equal));
            }
            (
                EqualitySchedule::Float
                | EqualitySchedule::Text
                | EqualitySchedule::Enum
                | EqualitySchedule::Quantity,
                _,
                _,
            ) => return Err(invariant(CheckedInvariantCause::EqualityScheduleMismatch)),
        };
        let outcome = scheduled.map_err(|error| {
            invariant(CheckedInvariantCause::ScheduledComparisonRefused { cause: error.cause })
        })?;
        outcome_result(outcome)
    }
}

/// A kernel outcome as a result, a stop being the error.
fn outcome_result<T>(outcome: Outcome<T>) -> Result<T, Stop> {
    match outcome {
        Outcome::Completed(value) => Ok(value),
        Outcome::Stopped(stop) => Err(stop),
    }
}

fn invariant(cause: CheckedInvariantCause) -> Stop {
    Stop::Semantic(filament_exact::SemanticStop::Refused(
        Refusal::CheckedInvariant { cause },
    ))
}

/// The unit a top-level quantity type names, bounded or not.
fn top_level_unit(value_type: &ValueType) -> Option<UnitId> {
    match value_type {
        ValueType::Quantity(id) => Some(id.clone()),
        ValueType::BoundedQuantity(bounded) => Some(bounded.unit().clone()),
        ValueType::CarriedQuantity(carried) => Some(carried.unit().clone()),
        ValueType::Boolean
        | ValueType::Integer
        | ValueType::Int(_)
        | ValueType::Rational(_)
        | ValueType::Decimal(_)
        | ValueType::Float(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => None,
    }
}

/// QSpec FR-154: the plain `Quantity<u>` a top-level `BoundedQuantity` over
/// `u` is read as by conversion, comparison and equality, the bounds being a
/// run-time invariant. `None` for every other type, which is read as itself.
fn bounded_read(value_type: &ValueType) -> Option<ValueType> {
    match value_type {
        ValueType::BoundedQuantity(bounded) => Some(ValueType::Quantity(bounded.unit().clone())),
        ValueType::Boolean
        | ValueType::Integer
        | ValueType::Int(_)
        | ValueType::Rational(_)
        | ValueType::Decimal(_)
        | ValueType::Float(_)
        | ValueType::Quantity(_)
        | ValueType::CarriedQuantity(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => None,
    }
}

/// Whether (`source`, `target`) is a row of the closed QSpec FR-149
/// equality-conversion table, decided from declared bounds alone and, for a
/// quantity pair, from the units `units` resolves; an unresolved unit admits
/// no conversion. Cancellation, a value limit or a storage stop is the
/// kernel stop.
pub fn admits_equality_conversion(
    source: &ValueType,
    target: &ValueType,
    units: &UnitScope<'_>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<bool, Stop> {
    equality_conversion(source, target, units, &Scratch::new(bounds, storage))
}

fn equality_conversion(
    source: &ValueType,
    target: &ValueType,
    units: &UnitScope<'_>,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    scratch.poll()?;
    // Equal intervals already satisfy inclusion. Keep the other target
    // families behind the general identity and conversion checks.
    match (source, target) {
        (ValueType::Integer, ValueType::Integer) => Ok(true),
        (ValueType::Integer, ValueType::Int(_)) => Ok(false),
        (ValueType::Int(from), ValueType::Integer) | (ValueType::Int(from), ValueType::Int(_)) => {
            integer_source_admits(from.lower(), from.upper(), target, scratch)
        }
        _ => general_equality_conversion(source, target, units, scratch),
    }
}

fn general_equality_conversion(
    source: &ValueType,
    target: &ValueType,
    units: &UnitScope<'_>,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    let (bounds, storage) = (scratch.bounds(), scratch.storage());
    Ok(match (source, target) {
        (source, target) if source == target => true,
        // QSpec FR-154: a bounded quantity is read as `Quantity<u>`; its
        // bounds are a run-time invariant, not a conversion precondition.
        (ValueType::BoundedQuantity(from), target) => equality_conversion(
            &ValueType::Quantity(scratch.unit_id(from.unit())?),
            target,
            units,
            scratch,
        )?,
        // No row converts into a bounded type or a map, or out of a map,
        // except identity above.
        (ValueType::Map(_), _) | (_, ValueType::Map(_) | ValueType::BoundedQuantity(_)) => false,
        (ValueType::Int(interval), target) => {
            integer_source_admits(interval.lower(), interval.upper(), target, scratch)?
        }
        (ValueType::Rational(from), ValueType::Rational(to)) => {
            to.numerator().lower() <= from.numerator().lower()
                && from.numerator().upper() <= to.numerator().upper()
                && to.denominator().lower() <= from.denominator().lower()
                && from.denominator().upper() <= to.denominator().upper()
        }
        (
            ValueType::Rational(from),
            target @ (ValueType::Integer | ValueType::Int(_) | ValueType::Decimal(_)),
        ) if from.denominator().upper() == &Integer::one() => integer_source_admits(
            from.numerator().lower(),
            from.numerator().upper(),
            target,
            scratch,
        )?,
        (ValueType::Decimal(from), ValueType::Rational(to)) => {
            let zero = Integer::zero();
            to.numerator().lower() <= from.lower().min(&zero)
                && from.upper().max(&zero) <= to.numerator().upper()
                && to.denominator().lower() <= &Integer::one()
                && compare_shifted(
                    &Integer::one(),
                    u64::from(from.max_scale()),
                    to.denominator().upper(),
                    bounds,
                )?
                .is_le()
        }
        (ValueType::Decimal(from), ValueType::Decimal(to)) => {
            let zero = Integer::zero();
            to.min_scale() <= from.min_scale()
                && from.max_scale() <= to.max_scale()
                && if to.min_scale() == from.min_scale() {
                    to.lower() <= from.lower() && from.upper() <= to.upper()
                } else {
                    to.lower() <= from.lower().min(&zero) && from.upper().max(&zero) <= to.upper()
                }
        }
        (ValueType::Decimal(from), target @ (ValueType::Integer | ValueType::Int(_)))
            if from.max_scale() == 0 =>
        {
            integer_source_admits(from.lower(), from.upper(), target, scratch)?
        }
        (ValueType::Quantity(from), ValueType::Quantity(to)) => {
            match units.get(from.clone()).zip(units.get(to.clone())) {
                Some((from, to)) => from.converts_to(to, bounds, storage)?,
                None => false,
            }
        }
        _ => false,
    })
}

/// The rows for a source `Int[lo, hi]`.
fn integer_source_admits(
    lower: &Integer,
    upper: &Integer,
    target: &ValueType,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    let bounds = scratch.bounds();
    Ok(match target {
        ValueType::Integer => true,
        ValueType::Int(to) => to.lower() <= lower && upper <= to.upper(),
        ValueType::Rational(to) => {
            let one = Integer::one();
            to.numerator().lower() <= lower
                && upper <= to.numerator().upper()
                && to.denominator().lower() <= &one
                && &one <= to.denominator().upper()
        }
        ValueType::Decimal(to) => {
            let shift = u64::from(to.min_scale());
            compare_shifted(lower, shift, to.lower(), bounds)?.is_ge()
                && compare_shifted(upper, shift, to.upper(), bounds)?.is_le()
        }
        ValueType::Boolean
        | ValueType::Float(_)
        | ValueType::Quantity(_)
        | ValueType::BoundedQuantity(_)
        | ValueType::CarriedQuantity(_)
        | ValueType::Text(_)
        | ValueType::Bytes
        | ValueType::JsonObject
        | ValueType::String
        | ValueType::Uuid
        | ValueType::Timestamp
        | ValueType::Enum(_)
        | ValueType::Option(_)
        | ValueType::Composite(_)
        | ValueType::Collection(_)
        | ValueType::Map(_)
        | ValueType::Reference(_)
        | ValueType::ClockReference
        | ValueType::Population(_) => false,
    })
}

/// A comparison value: the supplied value itself, or the converted one.
pub enum OperandValue<'a> {
    /// The supplied value, unchanged.
    Borrowed(&'a Value),
    /// The converted value.
    Owned(Value),
}

impl OperandValue<'_> {
    /// The value to compare.
    pub fn as_value(&self) -> &Value {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

#[allow(
    clippy::large_enum_variant,
    reason = "a read is short-lived and either form is built once"
)]
/// A type read: the declared type itself, or its unbounded reading.
enum TypeRead<'a> {
    Borrowed(&'a ValueType),
    Owned(ValueType),
}

impl TypeRead<'_> {
    fn as_type(&self) -> &ValueType {
        match self {
            Self::Borrowed(value_type) => value_type,
            Self::Owned(value_type) => value_type,
        }
    }
}

/// The comparison value of one operand after its admitted conversion, with
/// quantity units read from `units`. `types` must be the environment that
/// checked the equality: a composite operand is admitted by conformance
/// under it, so another environment (including `TypeEnvironment::default()`)
/// refuses a conforming child with `EqualityOperandSourceNotAdmitted`.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
pub fn operand_value<'a>(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &'a Value,
    units: &UnitScope<'_>,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OperandValue<'a>, Stop> {
    if let Some(result) = integer_operand(operand, value, &Scratch::new(bounds, storage))? {
        return result
            .map(|()| OperandValue::Borrowed(value))
            .map_err(invariant);
    }
    general_operand_value(types, operand, value, units, bounds, storage)
}

// The consumers of standalone integer conversions share this decision; the
// equality walk reads every other conversion through `operand_value_in`.
#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn integer_operand(
    operand: &EqualityOperand,
    value: &Value,
    scratch: &Scratch<'_>,
) -> Result<Option<Result<(), CheckedInvariantCause>>, Stop> {
    let (Value::Integer(integer), Some(target)) = (value, operand.target()) else {
        return Ok(None);
    };
    let integer_type = |ty: &ValueType| matches!(ty, ValueType::Integer | ValueType::Int(_));
    if !integer_type(&operand.source) || !integer_type(target) {
        return Ok(None);
    }
    if let ValueType::Int(source) = &operand.source {
        if !integer_admitted(source, integer, scratch)? {
            return Ok(Some(Err(
                CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
            )));
        }
    }
    if let ValueType::Int(bound) = target {
        if !integer_admitted(bound, integer, scratch)? {
            return Ok(Some(Err(
                CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
            )));
        }
    }
    Ok(Some(Ok(())))
}

#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn integer_admitted(
    interval: &filament_exact::IntegerInterval,
    value: &Integer,
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    membership::interval_contains(interval, value, scratch.bounds())
}

#[cfg(any(test, kani))]
mod integer_conversion;

#[cfg(kani)]
mod scalar_equality;

#[implements("FR-137-AC-1", "FR-137-AC-6")]
fn general_operand_value<'a>(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &'a Value,
    units: &UnitScope<'_>,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OperandValue<'a>, Stop> {
    operand_value_in(types, operand, value, units, &Scratch::new(bounds, storage))
}

#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn bounded_read_in<'a>(
    value_type: &'a ValueType,
    scratch: &Scratch<'_>,
) -> Result<TypeRead<'a>, Stop> {
    scratch.poll()?;
    match value_type {
        ValueType::BoundedQuantity(bounded) => Ok(TypeRead::Owned(ValueType::Quantity(
            scratch.unit_id(bounded.unit())?,
        ))),
        _ => Ok(TypeRead::Borrowed(value_type)),
    }
}

#[implements("FR-137-AC-1", "FR-137-AC-5", "FR-137-AC-6")]
fn integral_rational(value: &Rational, scratch: &Scratch<'_>) -> Result<bool, Stop> {
    // to_u64 reads only the native tag: every LargeDigits integer is outside
    // i128 and cannot fit. No descendant/limb walk or temporary one is made.
    scratch.poll()?;
    Ok(value.denominator().to_u64() == Some(1))
}

#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn operand_value_in<'a>(
    types: &TypeEnvironment,
    operand: &EqualityOperand,
    value: &'a Value,
    units: &UnitScope<'_>,
    scratch: &Scratch<'_>,
) -> Result<OperandValue<'a>, Stop> {
    let (bounds, storage) = (scratch.bounds(), scratch.storage());
    let source_read = bounded_read_in(&operand.source, scratch)?;
    let source = source_read.as_type();
    let target_read = operand
        .target
        .as_ref()
        .map(|target| bounded_read_in(target, scratch))
        .transpose()?;
    scratch.poll()?;
    // Preserve the original Reference kind-only policy; the checked static
    // relation, rather than exact retained object type, admits this read.
    let admitted = match source {
        ValueType::Reference(_) => matches!(value, Value::Reference(_)),
        source => types.admits_checked(source, value, scratch)?,
    };
    if !admitted {
        return Err(invariant(
            CheckedInvariantCause::EqualityOperandSourceNotAdmitted,
        ));
    }
    let Some(target) = target_read.as_ref().map(TypeRead::as_type) else {
        return Ok(OperandValue::Borrowed(value));
    };
    let converted = if scratch.same_type(source, target)? {
        OperandValue::Borrowed(value)
    } else {
        match (target, value) {
            (ValueType::Integer | ValueType::Int(_), Value::Integer(_))
            | (ValueType::Rational(_), Value::Rational(_)) => OperandValue::Borrowed(value),
            (ValueType::Rational(_), Value::Integer(integer)) => {
                let integer = scratch.integer(integer)?;
                OperandValue::Owned(Value::Rational(scratch.integer_rational(integer)?))
            }
            (ValueType::Integer | ValueType::Int(_), Value::Rational(rational))
                if integral_rational(rational, scratch)? =>
            {
                OperandValue::Owned(Value::Integer(scratch.integer(rational.numerator())?))
            }
            (ValueType::Decimal(target), Value::Integer(integer)) => {
                OperandValue::Owned(integer_to_decimal(integer, target, scratch)?)
            }
            (ValueType::Decimal(target), Value::Rational(rational))
                if integral_rational(rational, scratch)? =>
            {
                OperandValue::Owned(integer_to_decimal(rational.numerator(), target, scratch)?)
            }
            (ValueType::Rational(_), Value::Decimal(decimal)) => {
                scratch.poll()?;
                OperandValue::Owned(Value::Rational(
                    decimal.representation().to_rational(bounds)?,
                ))
            }
            (ValueType::Decimal(target), Value::Decimal(decimal)) => {
                let result = outcome_result(filament_exact::evaluate_decimal(
                    DecimalOperation::Round(decimal),
                    target,
                    bounds,
                ))?;
                OperandValue::Owned(Value::Decimal(
                    result.value().checked_copy(bounds, storage)?,
                ))
            }
            (ValueType::Integer | ValueType::Int(_), Value::Decimal(decimal)) => {
                scratch.poll()?;
                let rational = decimal.representation().to_rational(bounds)?;
                if rational.denominator().to_u64() != Some(1) {
                    return Err(invariant(
                        CheckedInvariantCause::EqualityOperandNonIntegralDecimal,
                    ));
                }
                OperandValue::Owned(Value::Integer(scratch.integer(rational.numerator())?))
            }
            (ValueType::Quantity(id), Value::Quantity(quantity)) => {
                let (Some(source), Some(target)) = (units.resolve(quantity), units.get(id.clone()))
                else {
                    return Err(invariant(CheckedInvariantCause::EqualityUnitUnresolved));
                };
                let outcome = crate::quantity::convert_quantity(
                    source,
                    target,
                    &QuantityTarget::Exact,
                    bounds,
                    storage,
                )
                .map_err(|error| {
                    invariant(CheckedInvariantCause::EqualityQuantityConversionRejected {
                        cause: error.cause,
                    })
                })?;
                let conversion = outcome_result(outcome)?;
                let ConvertedValue::Exact(exact) = conversion.value() else {
                    return Err(invariant(
                        CheckedInvariantCause::EqualityQuantityNonExactPlacement,
                    ));
                };
                OperandValue::Owned(Value::Quantity(Quantity::new(
                    scratch.rational(exact)?,
                    scratch.unit_id(id)?,
                )))
            }
            _ => {
                return Err(invariant(
                    CheckedInvariantCause::EqualityConversionShapeMismatch,
                ))
            }
        }
    };
    let admitted = if matches!(target, ValueType::CarriedQuantity(_)) {
        types.admits_checked(target, converted.as_value(), scratch)?
    } else {
        target.admits(converted.as_value(), bounds)?
    };
    if admitted {
        Ok(converted)
    } else {
        Err(invariant(
            CheckedInvariantCause::EqualityOperandTargetNotAdmitted,
        ))
    }
}

/// `Int[..]` or `Rational[..;d,1]` integer `n` into `Decimal[c1,c2;s1,s2]`,
/// retained as `(n × 10^s1, s1)`. The kernel admits the scale expansion, the
/// product and the retained decimal against the caller's limits.
#[implements("FR-137-AC-1", "FR-137-AC-4", "FR-137-AC-5", "FR-137-AC-6")]
fn integer_to_decimal(
    value: &Integer,
    target: &DecimalType,
    scratch: &Scratch<'_>,
) -> Result<Value, Stop> {
    let bounds = scratch.bounds();
    let scale = target.min_scale();
    let power = Integer::power_of_ten(u64::from(scale), bounds)?;
    let coefficient = outcome_result(filament_exact::evaluate_integer_arithmetic(
        filament_exact::IntegerArithmetic::Multiply(value, &power),
        None,
        bounds,
    ))?;
    Decimal::from_coefficient(coefficient, scale, bounds).map(Value::Decimal)
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use filament_exact::{
        Cancel, CancelCause, Integer, Needed, PhysicalStop, StorageClass, ValueLimits,
    };
    use ix_trace_rs::trace;

    use super::*;

    fn limits() -> ValueLimits {
        ValueLimits {
            integer_bits: 4096,
            decimal_digits: 4096,
            scale_expansion: 4096,
            text_input_bytes: 4096,
            text_scalars: 4096,
            normalized_scalars: 4096,
            unit_edges: 4096,
            value_occurrences: 4096,
        }
    }

    fn bounds(cancel: &Cancel) -> Bounds {
        Bounds::new(limits(), cancel.clone())
    }

    fn storage(bytes: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bytes)
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture needs an EffectiveId; production code mints none"
    )]
    fn id(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    fn object(byte: u8, supertypes: &[u8]) -> ObjectTypeDeclaration {
        ObjectTypeDeclaration::new(id(byte), format!("T{byte}"), vec![])
            .with_supertypes(supertypes.iter().map(|general| id(*general)).collect())
    }

    fn admit(types: Vec<ObjectTypeDeclaration>, ancestor_steps: u64) -> Admission<TypeEnvironment> {
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        TypeEnvironment::bounded(
            [],
            types,
            TypeEnvironmentLimits { ancestor_steps },
            &bounds(&cancel),
            &storage,
        )
    }

    fn node(n: u64) -> NodeKey {
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        NodeKey::construct(
            "fsv-test".into(),
            vec![filament_exact::PathSegment::Text(format!("{n:020}"))],
            0,
            &bounds(&cancel),
            &storage,
        )
        .expect("fixture node")
    }

    fn sealed_shape() -> TypeEnvironment {
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        let bounds = bounds(&cancel);
        let identifier = |name: &str| {
            Identifier::construct(name.into(), &bounds, &storage).expect("fixture identifier")
        };
        let member = |name: &str| {
            UnionMember::construct(node(40), name.into(), &bounds, &storage)
                .expect("fixture binding")
        };
        let shape = CompositeDeclaration::new(
            node(1),
            "Shape",
            CompositeShape::Union(vec![
                UnionMemberDeclaration::resolved(identifier("Empty"), vec![]),
                UnionMemberDeclaration::resolved(identifier("Rect"), vec![ValueType::Integer]),
            ]),
        );
        let mut types = TypeEnvironment::bounded(
            [shape],
            [],
            TypeEnvironmentLimits::default(),
            &bounds,
            &storage,
        )
        .expect("fixture environment");
        types
            .seal_union_verified(
                node(1),
                node(40),
                vec![member("Empty"), member("Rect")],
                &bounds,
                &storage,
            )
            .expect("fixture seal");
        types
    }

    /// Run `walk` with a poll callback that counts its calls and trips the
    /// handle on call `trip`. Returns the walk's result and the call count.
    fn tripped_at<T>(
        trip: Option<usize>,
        walk: impl FnOnce(&mut dyn FnMut() -> Result<(), Stop>) -> Result<T, Stop>,
    ) -> (Result<T, Stop>, usize) {
        let cancel = Cancel::new();
        let bounds = bounds(&cancel);
        let calls = core::cell::Cell::new(0_usize);
        let result = walk(&mut || {
            let seen = calls.get();
            calls.set(seen + 1);
            if trip == Some(seen) {
                cancel.cancel(CancelCause::Requested);
            }
            bounds.poll()
        });
        (result, calls.get())
    }

    /// A handle tripped inside the poll callback at link `k` of a deep
    /// comparison stops it at that link: the callback ran exactly `k + 1`
    /// times and the stop is the recorded cause, not a verdict.
    #[trace("FR-137-AC-5")]
    #[test]
    fn a_handle_tripped_at_any_link_stops_the_type_walk_there() {
        let types = sealed_shape();
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        let bounds = bounds(&cancel);
        let nested = |depth| {
            (0..depth).fold(ValueType::Boolean, |inner, _| {
                ValueType::option(inner, &bounds, &storage).expect("fixture option")
            })
        };
        let (left, right) = (nested(6), nested(6));
        let walk = |before: &mut dyn FnMut() -> Result<(), Stop>| {
            types.same_type_with_comparison(
                &left,
                &right,
                &mut || before(),
                &mut |a, b| Ok(a.cmp(b)),
                &mut |a, b| Ok(a == b),
            )
        };
        let (done, total) = tripped_at(None, walk);
        assert_eq!(done, Ok(true));
        assert!(total >= 7, "one poll per link, the leaf included");
        for k in 0..total {
            let (result, calls) = tripped_at(Some(k), walk);
            assert_eq!(
                result,
                Err(Stop::Cancelled {
                    cause: CancelCause::Requested
                }),
                "trip at {k}"
            );
            assert_eq!(calls, k + 1, "no probe after the trip at {k}");
        }
    }

    /// The same for each ordered-index probe of a union-member lookup.
    #[trace("FR-137-AC-5")]
    #[test]
    fn a_handle_tripped_at_any_probe_stops_the_union_lookup_there() {
        let types = sealed_shape();
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        let bounds = bounds(&cancel);
        let variant =
            VariantId::construct(node(40), "Rect".into(), &bounds, &storage).expect("variant");
        let handle = node(40);
        let walk = |before: &mut dyn FnMut() -> Result<(), Stop>| {
            types
                .union_member_ref_with_comparison(
                    &handle,
                    &variant,
                    &mut || before(),
                    &mut |a, b| Ok(a.cmp(b)),
                    &mut |a, b| Ok(a.cmp(b)),
                )
                .map(|found| found.map(|(position, _)| position))
        };
        let (done, total) = tripped_at(None, walk);
        assert_eq!(done, Ok(Some(1)));
        assert!(total >= 3, "handle, key and member probes poll");
        for k in 0..total {
            let (result, calls) = tripped_at(Some(k), walk);
            assert_eq!(
                result,
                Err(Stop::Cancelled {
                    cause: CancelCause::Requested
                }),
                "trip at {k}"
            );
            assert_eq!(calls, k + 1, "no probe after the trip at {k}");
        }
    }

    fn chain() -> Vec<ObjectTypeDeclaration> {
        vec![
            object(1, &[]),
            object(2, &[1]),
            object(3, &[2]),
            object(4, &[3]),
        ]
    }

    /// FSL FR-082-AC-6: `ancestor_steps` counts `supertypes` edges over a
    /// type's closure, never its types or its chain depth.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn ancestor_steps_counts_the_closure_edges_not_the_types_or_the_depth() {
        let diamond = || {
            vec![
                object(1, &[]),
                object(2, &[1]),
                object(3, &[1]),
                object(4, &[2, 3, 1]),
            ]
        };
        assert!(admit(diamond(), 5).is_ok());
        let Err(EnvironmentError::Failure(EnvironmentFailure::Limit(limit))) = admit(diamond(), 4)
        else {
            panic!("four edges are fewer than the diamond's five");
        };
        assert_eq!(limit.kind(), EnvironmentLimitKind::AncestorSteps);
        assert_eq!(limit.configured_bound(), 4);
        assert_eq!(limit.actual(), 5);
    }

    /// A chain of `n` edges admits at `n` and stops at `n - 1`.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn a_chain_of_n_edges_admits_at_n_and_stops_at_n_minus_one() {
        assert!(admit(chain(), 3).is_ok());
        assert!(matches!(
            admit(chain(), 2),
            Err(EnvironmentError::Failure(EnvironmentFailure::Limit(limit))) if limit.actual() == 3
        ));
    }

    /// The default is NFR-012's 16777216 edges.
    #[trace("TC-220", "FR-082-AC-6")]
    #[test]
    fn the_default_ceiling_is_sixteen_million_edges() {
        assert_eq!(TypeEnvironmentLimits::default().ancestor_steps, 16_777_216);
    }

    /// `EnvironmentFailure` holds no stop, work-unit or storage arm: this
    /// match is exhaustive over exactly the refusal and the structural limit.
    #[trace("FR-113-AC-16")]
    #[test]
    fn environment_failure_has_only_refusal_and_limit() {
        let failure = EnvironmentFailure::Limit(EnvironmentLimit::new(
            EnvironmentLimitKind::AncestorSteps,
            1,
            2,
        ));
        match failure {
            EnvironmentFailure::Refused(_) | EnvironmentFailure::Limit(_) => {}
        }
        match EnvironmentLimitKind::AncestorSteps {
            EnvironmentLimitKind::AncestorSteps => {}
        }
    }

    /// A handle cancelled before entry stops `bounded` and `stage_model` with
    /// the handle's own cause, for both causes, and never as a limit.
    /// Declaration admission has no caller callback to trip a handle from, so
    /// a mid-list cancellation has no deterministic injection point here.
    #[trace("FR-137-AC-5")]
    #[test]
    fn admission_entry_reports_a_pre_cancelled_handle_unchanged() {
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let (cancel, storage) = (Cancel::new(), storage(1 << 24));
            let bounds = bounds(&cancel);
            cancel.cancel(cause);
            let stop = Stop::Cancelled { cause };
            assert_eq!(
                TypeEnvironment::bounded(
                    [],
                    chain(),
                    TypeEnvironmentLimits::default(),
                    &bounds,
                    &storage
                )
                .err(),
                Some(EnvironmentError::Stopped(stop.clone()))
            );
            assert_eq!(
                TypeEnvironment::stage_model(
                    [],
                    chain(),
                    TypeEnvironmentLimits::default(),
                    &bounds,
                    &storage
                )
                .err(),
                Some(EnvironmentError::Stopped(stop))
            );
        }
    }

    /// Admission reserves its scratch bytes from the storage budget: the
    /// smallest passing budget passes, one byte less is a workspace limit, and
    /// nothing stays leased after success or after a stop.
    #[trace("FR-137-AC-4")]
    #[test]
    fn admission_storage_is_exact_fit_or_a_workspace_limit_with_nothing_leased() {
        let cancel = Cancel::new();
        let bounds = bounds(&cancel);
        let attempt = |bytes: u64| {
            let storage = storage(bytes);
            let result = TypeEnvironment::bounded(
                [],
                chain(),
                TypeEnvironmentLimits::default(),
                &bounds,
                &storage,
            );
            assert_eq!(storage.live(), 0);
            result
        };
        let fit = (0..1 << 16)
            .find(|bytes| attempt(*bytes).is_ok())
            .expect("a small budget suffices");
        assert!(fit > 0);
        match attempt(fit - 1) {
            Err(EnvironmentError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                bound,
                requested: Needed::Exact(requested),
                ..
            }))) => {
                assert_eq!(bound, fit - 1);
                assert!(requested > bound);
            }
            other => panic!("expected a workspace limit, got {:?}", other.err()),
        }
    }

    /// Growth reports bytes, never an element count: three 32-byte elements
    /// over a bound of 95 bytes need exactly 96.
    #[trace("FR-137-AC-8")]
    #[test]
    fn growth_denial_reports_bytes_not_elements() {
        assert_eq!(native_growth::<[u64; 4]>(0, 0, 3), Ok(Some((3, 96))));
        let (cancel, storage) = (Cancel::new(), storage(95));
        let bounds = bounds(&cancel);
        let scratch = Scratch::new(&bounds, &storage);
        let mut values: Vec<[u64; 4]> = Vec::new();
        assert_eq!(
            scratch.reserve(&mut values, 3),
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Workspace,
                bound: 95,
                requested: Needed::Exact(96),
            }))
        );
        assert_eq!(storage.live(), 0);
        let storage = self::storage(96);
        let scratch = Scratch::new(&bounds, &storage);
        assert_eq!(scratch.reserve(&mut values, 3), Ok(()));
        assert_eq!(
            storage.live(),
            96,
            "the operation holds its growth until the scratch drops"
        );
        drop(scratch);
        assert_eq!(storage.live(), 0);
    }

    fn record_environment(bounds: &Bounds, storage: &StorageBudget) -> (TypeEnvironment, NodeKey) {
        let key = crate::test_identity::node(1);
        let declaration = CompositeDeclaration::new(
            key.clone(),
            "R",
            CompositeShape::Record(vec![FieldDeclaration::new(
                "a",
                ValueType::Integer,
                Presence::Required,
            )]),
        );
        let types = TypeEnvironment::bounded(
            [declaration],
            [],
            TypeEnvironmentLimits::default(),
            bounds,
            storage,
        )
        .expect("the record admits");
        (types, key)
    }

    /// Construction and membership run through the public entries: a record
    /// admits its field, a wrong field refuses the component, and `admits`
    /// answers by conformance with a stop kept apart from `false`.
    #[trace("FR-113-AC-8")]
    #[test]
    fn record_construction_and_membership_use_the_bounded_entries() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        let bounds = bounds(&cancel);
        let (types, key) = record_environment(&bounds, &storage);
        let field = |value| vec![("a", FieldValue::Present(value))];
        let record = types
            .record(
                key.clone(),
                field(Value::Integer(Integer::from(1_i64))),
                &bounds,
                &storage,
            )
            .expect("a conforming field constructs");
        assert_eq!(
            types.admits(
                &ValueType::Composite(key.clone()),
                &record,
                &bounds,
                &storage
            ),
            Ok(true)
        );
        assert_eq!(
            types.admits(&ValueType::Integer, &record, &bounds, &storage),
            Ok(false)
        );
        assert!(matches!(
            types.record(key, field(Value::Boolean(true)), &bounds, &storage),
            Err(ConstructionError::Refused(_))
        ));
        cancel.cancel(CancelCause::Deadline);
        assert_eq!(
            types.admits(
                &ValueType::Integer,
                &Value::Boolean(true),
                &bounds,
                &storage
            ),
            Err(EnvironmentError::Stopped(Stop::Cancelled {
                cause: CancelCause::Deadline
            }))
        );
    }

    /// An external type check reports a refusal as the type's cause and a
    /// cancelled handle as the kernel stop.
    #[trace("FR-113-AC-8")]
    #[test]
    fn try_check_type_separates_refusal_from_stop() {
        let (cancel, storage) = (Cancel::new(), storage(1 << 24));
        let bounds = bounds(&cancel);
        let (types, _) = record_environment(&bounds, &storage);
        assert_eq!(
            types.try_check_type(&ValueType::String, &bounds, &storage),
            Ok(())
        );
        assert!(matches!(
            types.try_check_type(&ValueType::Population(None), &bounds, &storage),
            Err(TypeCheckError::Refused(_))
        ));
        cancel.cancel(CancelCause::Requested);
        assert_eq!(
            types.try_check_type(&ValueType::String, &bounds, &storage),
            Err(TypeCheckError::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested
            }))
        );
    }
}
