// SPDX-License-Identifier: AGPL-3.0-or-later
//! The core object closure of an object environment over the kernel
//! [`ObjectReference`] (QSpec FR-143-AC-3 and AC-9). Its admission rules are
//! AC-10 of this repository's `FR-106`.
//!
//! A reference is terminal: its identity is the snapshot-supplied
//! QSpec FR-009/FR-204 triple (universe, object-type declaration identity, object
//! identity), and equality never inspects the referenced state. No source
//! form creates one. Cycles between objects are representable only through
//! references resolved in an [`ObjectClosure`].
//!
//! The closure names only kernel ids and this crate's values, checked against
//! this crate's [`TypeEnvironment`], so it sits beside `containment`. FSL FR-089's
//! `PopulationId` to population-binding correspondence is not here: the binding
//! is the caller's model's, so the caller holds that map beside the closure it
//! builds.
//!
//! Each object's slots are stored in the slot order of the environment the
//! closure was admitted under, beside that order's attribute names, so a
//! reader holding another environment finds an attribute by name rather than
//! by position (FR-106-AC-12).

use alloc::string::String;
use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::declaration::{
    fill_slots_in, Component, ConstructionCause, ConstructionRefusal, FieldRef, OrderedIndex,
    SlotRefusal, TypeEnvironment,
};
use crate::relationship_extent::{ManifestOutcome, PopulationStateView, Resolution};
use crate::scratch::Scratch;
use filament_exact::{
    planned_equality, Bounds, EffectiveId, FieldValue, ObjectReference, Outcome, Stop,
    StorageBudget, UniverseId, Value,
};

/// Why an object closure does not close.
///
/// References are stored inline so returning a refusal needs no additional
/// infallible heap allocation.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("object closure refused at {object:?}: {cause:?}")]
pub struct ObjectClosureRefusal {
    /// The object where the refusal originates.
    pub object: ObjectReference,
    /// The typed cause.
    pub cause: ObjectClosureCause,
}

/// The typed cause of an [`ObjectClosureRefusal`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObjectClosureCause {
    /// Two objects share one identity triple.
    DuplicateObject,
    /// The object type is not a model object type of the environment.
    UnknownObjectType,
    /// An attribute does not match its declaration.
    Attribute(ConstructionRefusal),
    /// A contained reference names no object of the closure.
    DanglingReference(ObjectReference),
}

/// Why admitting an object closure produced none: the existing semantic
/// refusal, or the kernel stop (cancellation, a bound, or an allocator denial
/// in bytes) unchanged.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ObjectClosureError {
    /// The closure is refused.
    #[error(transparent)]
    Invalid(#[from] ObjectClosureRefusal),
    /// The admission stopped.
    #[error("object closure stopped: {0:?}")]
    Stopped(Stop),
}

impl From<Stop> for ObjectClosureError {
    #[implements("FR-106-AC-17")]
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<crate::declaration::StorageFailure> for ObjectClosureError {
    fn from(failure: crate::declaration::StorageFailure) -> Self {
        Self::Stopped(failure.into())
    }
}

#[implements("FR-106-AC-17")]
fn refusal(
    scratch: &Scratch<'_>,
    owner: &ObjectReference,
    cause: ObjectClosureCause,
) -> Result<ObjectClosureRefusal, Stop> {
    scratch.poll()?;
    Ok(ObjectClosureRefusal {
        object: owner.clone(),
        cause,
    })
}

#[implements("FR-106-AC-17")]
fn dangling(
    scratch: &Scratch<'_>,
    owner: &ObjectReference,
    target: &ObjectReference,
) -> Result<ObjectClosureRefusal, Stop> {
    scratch.poll()?;
    Ok(ObjectClosureRefusal {
        object: owner.clone(),
        cause: ObjectClosureCause::DanglingReference(target.clone()),
    })
}

/// A closed set of objects: every reference held by any attribute resolves
/// to an object of the closure.
#[derive(Debug, Default)]
pub struct ObjectClosure {
    objects: OrderedIndex<ObjectReference, Vec<FieldValue>>,
    /// Each admitted object type's attribute names in slot order, held once
    /// per type: `names[t][i]` names slot `i` of every object of type `t`.
    names: OrderedIndex<EffectiveId, Vec<String>>,
}

/// One admitted object's attributes, each named as the admitting
/// environment declared it, in that environment's slot order.
#[derive(Clone, Copy, Debug)]
pub struct ObjectAttributes<'a> {
    names: &'a [String],
    slots: &'a [FieldValue],
}

impl<'a> ObjectAttributes<'a> {
    /// The slot of the attribute named `name`, or `None` when the admitting
    /// environment declared no such attribute for the object's type.
    pub fn get(self, name: &str) -> Option<&'a FieldValue> {
        self.iter()
            .find_map(|(held, slot)| (held == name).then_some(slot))
    }

    /// Every `(name, slot)` pair, in the admitting environment's slot order.
    /// An omitted `?` attribute is listed with an `Absent` slot.
    pub fn iter(self) -> impl Iterator<Item = (&'a str, &'a FieldValue)> + Clone {
        self.names.iter().map(String::as_str).zip(self.slots)
    }
}

impl ObjectClosure {
    /// Resolve a reference using held objects first, then exhaustive population evidence.
    pub fn resolve<'t, P: Ord + Clone, E>(
        &self,
        reference: &ObjectReference,
        types: &'t TypeEnvironment,
        manifest: &ManifestOutcome<'t, P, E>,
    ) -> Resolution {
        if self.contains(reference) {
            return Resolution::Present;
        }
        if !types.contains_object_type(reference.object_type()) {
            return Resolution::Undecidable;
        }
        if manifest.closed_coverage(types, reference.object_type()) {
            Resolution::Dangling
        } else {
            Resolution::Undecidable
        }
    }

    /// Resolve using a reusable population catalog's state-specific completeness view.
    #[implements("FR-119-AC-25")]
    pub fn resolve_in_state<'t, P: Ord + Clone>(
        &self,
        reference: &ObjectReference,
        types: &'t TypeEnvironment,
        view: &PopulationStateView<'_, 't, P>,
    ) -> Resolution {
        if self.contains(reference) {
            return Resolution::Present;
        }
        if !types.contains_object_type(reference.object_type()) {
            return Resolution::Undecidable;
        }
        if view.closed_coverage(types, reference.object_type()) {
            Resolution::Dangling
        } else {
            Resolution::Undecidable
        }
    }

    /// Admit `objects` as `(reference, attributes)` pairs against the model
    /// object types of `types`. An omitted `?` attribute is `absent`.
    ///
    /// Every reference any attribute holds must name an object of the
    /// closure, except a reference in `tolerated_dangling`: the exact
    /// targets a caller has already decided may dangle. FSL FR-106 admission
    /// passes the references its check 8 skipped, because they name an
    /// incomplete population nothing requires; every other caller passes
    /// `&[]`.
    ///
    /// Cancellation is polled before each unit of traversal and every
    /// scratch growth is reserved from `storage` before it is made.
    ///
    /// # Errors
    ///
    /// Returns the existing semantic refusal, or the kernel stop unchanged.
    #[implements("FR-106-AC-10", "FR-106-AC-15", "FR-106-AC-16", "FR-106-AC-17")]
    pub fn new<'n>(
        types: &TypeEnvironment,
        objects: impl IntoIterator<Item = (ObjectReference, Vec<(&'n str, FieldValue)>)>,
        tolerated_dangling: &[ObjectReference],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, ObjectClosureError> {
        let scratch = Scratch::new(bounds, storage);
        let mut admitted = OrderedIndex::default();
        let mut names = OrderedIndex::default();
        scratch.poll()?;
        for (reference, attributes) in objects {
            scratch.poll()?;
            let Some(declared) = types.attributes_in(reference.object_type(), &scratch)? else {
                return Err(
                    refusal(&scratch, &reference, ObjectClosureCause::UnknownObjectType)?.into(),
                );
            };
            let mut fields = Vec::new();
            let mut attributes_iter = declared.iter();
            while let Some(attribute) = attributes_iter.next_in(&scratch)? {
                scratch.push(&mut fields, attribute)?;
            }
            let slots = match fill_slots_in(types, &fields, attributes, &scratch) {
                Ok(slots) => slots,
                Err(SlotRefusal::Stopped(stop)) => return Err(stop.into()),
                Err(SlotRefusal::Invalid(invalid)) => {
                    return Err(refusal(
                        &scratch,
                        &reference,
                        ObjectClosureCause::Attribute(invalid),
                    )?
                    .into());
                }
            };
            if scratch.get(&admitted, &reference)?.is_some() {
                return Err(
                    refusal(&scratch, &reference, ObjectClosureCause::DuplicateObject)?.into(),
                );
            }
            if scratch.get(&names, reference.object_type())?.is_none() {
                let mut field_names = scratch.vector(fields.len())?;
                for attribute in fields {
                    scratch.poll()?;
                    let name = scratch.text(attribute.field().name())?;
                    scratch.push(&mut field_names, name)?;
                }
                scratch.insert(
                    &mut names,
                    scratch.effective(reference.object_type())?,
                    field_names,
                )?;
            }
            scratch.insert(&mut admitted, reference, slots)?;
        }
        let closure = Self {
            objects: admitted,
            names,
        };
        let mut tolerated = OrderedIndex::default();
        for reference in tolerated_dangling {
            scratch.poll()?;
            scratch.insert(&mut tolerated, reference, ())?;
        }
        for (owner, slots) in closure.objects.iter() {
            scratch.poll()?;
            closure.check_closed(owner, slots, &tolerated, &scratch)?;
        }
        Ok(closure)
    }

    /// Whether both closures hold the same objects, attribute names and
    /// values, under the caller's bounds and storage budget.
    ///
    /// # Errors
    ///
    /// Returns the kernel stop of a cancelled or bounded comparison.
    #[implements("FR-106-AC-12", "FR-106-AC-14", "FR-106-AC-15")]
    pub fn same(
        &self,
        other: &Self,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<bool, Stop> {
        let scratch = Scratch::new(bounds, storage);
        if self.names != other.names || self.objects.len() != other.objects.len() {
            return Ok(false);
        }
        for ((a_key, a), (b_key, b)) in self.objects.iter().zip(other.objects.iter()) {
            scratch.poll()?;
            if a_key != b_key || !same_slots(a, b, &scratch)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The closure's own reference whose universe is `universe` and
    /// declared key is `object`, whatever its most-specific type is (FSL FR-109:
    /// a `Function` selection's object argument names an object by
    /// population and key alone, with no declared type of its own to
    /// narrow the search). `None` when no admitted object matches, or more
    /// than one does (an object identity is unique within one universe, so
    /// more than one match is a broken admission invariant, not a real
    /// ambiguity).
    pub fn find(&self, universe: UniverseId, object: &str) -> Option<&ObjectReference> {
        let mut found = self.objects.keys().filter(|reference| {
            reference.universe() == &universe && reference.object().as_str() == object
        });
        let first = found.next()?;
        match found.next() {
            None => Some(first),
            Some(_) => None,
        }
    }

    /// Whether `reference` names an object of the closure.
    pub fn contains(&self, reference: &ObjectReference) -> bool {
        self.objects.contains_key(reference)
    }

    /// The referenced object's slot for `field`, the field `deref(r).f`
    /// resolved to in `r`'s static type. The object's own type
    /// conforms to that static type, so its effective attribute set has
    /// exactly one attribute standing for `field`: `field` itself when
    /// inherited unchanged, or the field that redefines it.
    ///
    /// `types` resolves `field` to that attribute's name, and the slot is
    /// found by that name, so `types` need not be the environment the
    /// closure was admitted under: `None` when the admitting environment
    /// declared no attribute of that name for the object's type.
    pub fn attribute(
        &self,
        types: &TypeEnvironment,
        reference: &ObjectReference,
        field: &FieldRef,
    ) -> Option<&FieldValue> {
        let attribute = types
            .attributes(reference.object_type().clone())?
            .iter()
            .find(|attribute| attribute.stands_for(field))?;
        self.object(reference)?.get(attribute.field().name())
    }

    /// The admitted attributes of `reference`, or `None` when the closure
    /// holds no such object.
    pub fn object(&self, reference: &ObjectReference) -> Option<ObjectAttributes<'_>> {
        let slots = self.objects.get(reference)?;
        Some(self.attributes_of(reference, slots))
    }

    /// Every admitted object with its attributes, in reference order.
    pub fn iter(&self) -> impl Iterator<Item = (&ObjectReference, ObjectAttributes<'_>)> + Clone {
        self.objects
            .iter()
            .map(|(reference, slots)| (reference, self.attributes_of(reference, slots)))
    }

    fn attributes_of<'s>(
        &'s self,
        reference: &ObjectReference,
        slots: &'s [FieldValue],
    ) -> ObjectAttributes<'s> {
        // `new` records every admitted object's type; an unrecorded type
        // (unreachable) reads as no attribute names rather than panicking.
        let names = self
            .names
            .get(reference.object_type())
            .map_or(&[][..], |names| &names[..]);
        ObjectAttributes { names, slots }
    }

    #[implements(
        "FR-106-AC-11",
        "FR-106-AC-13",
        "FR-106-AC-15",
        "FR-106-AC-16",
        "FR-106-AC-17"
    )]
    fn check_closed(
        &self,
        owner: &ObjectReference,
        slots: &[FieldValue],
        tolerated: &OrderedIndex<&ObjectReference, ()>,
        scratch: &Scratch<'_>,
    ) -> Result<(), ObjectClosureError> {
        let mut pending = Vec::new();
        queue_present(&mut pending, slots, scratch)?;
        loop {
            scratch.poll()?;
            let Some(value) = pending.pop() else {
                return Ok(());
            };
            match value {
                Value::UnavailableSequenceOccurrence => {
                    return Err(refusal(
                        scratch,
                        owner,
                        ObjectClosureCause::Attribute(ConstructionRefusal {
                            component: Component::Value,
                            cause: ConstructionCause::TypeMismatch,
                        }),
                    )?
                    .into());
                }
                Value::Reference(reference) => {
                    if scratch.get(&self.objects, reference)?.is_none()
                        && scratch.get(tolerated, &reference)?.is_none()
                    {
                        return Err(dangling(scratch, owner, reference)?.into());
                    }
                }
                Value::Option(option) => {
                    if let Some(payload) = option.payload() {
                        scratch.push(&mut pending, payload)?;
                    }
                }
                Value::Composite(composite) => {
                    queue_present(&mut pending, composite.slots(), scratch)?
                }
                Value::Collection(collection) => {
                    queue_closure_values(&mut pending, collection.elements(), scratch)?
                }
                Value::Union(union) => {
                    queue_closure_values(&mut pending, union.payload(), scratch)?
                }
                Value::ClockReference(_)
                | Value::Boolean(_)
                | Value::Integer(_)
                | Value::Rational(_)
                | Value::Decimal(_)
                | Value::Float(_)
                | Value::Quantity(_)
                | Value::Text(_)
                | Value::String(_)
                | Value::Uuid(_)
                | Value::Timestamp(_)
                | Value::Bytes(_)
                | Value::JsonObject(_)
                | Value::Enum(_)
                | Value::Population(_) => {}
                Value::Map(map) => {
                    let mut entries = scratch.vector(map.entries().len())?;
                    for entry in map.entries() {
                        scratch.push(&mut entries, entry)?;
                    }
                    sort_map_entries(&mut entries, scratch)?;
                    for (key, value) in entries.into_iter().rev() {
                        scratch.poll()?;
                        scratch.push(&mut pending, value)?;
                        scratch.push(&mut pending, key)?;
                    }
                }
            }
        }
    }
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn queue_present<'a>(
    pending: &mut Vec<&'a Value>,
    slots: &'a [FieldValue],
    scratch: &Scratch<'_>,
) -> Result<(), Stop> {
    for slot in slots {
        scratch.poll()?;
        if let FieldValue::Present(value) = slot {
            scratch.push(pending, value)?;
        }
    }
    Ok(())
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn queue_closure_values<'a>(
    pending: &mut Vec<&'a Value>,
    values: &'a [Value],
    scratch: &Scratch<'_>,
) -> Result<(), Stop> {
    for value in values {
        scratch.poll()?;
        scratch.push(pending, value)?;
    }
    Ok(())
}

/// Stable merge order, polling cancellation before each comparison and move.
#[implements("FR-106-AC-13", "FR-106-AC-16", "FR-106-AC-17")]
fn sort_map_entries(entries: &mut [&(Value, Value)], scratch: &Scratch<'_>) -> Result<(), Stop> {
    if entries.len() < 2 {
        return Ok(());
    }
    let mut buffer = scratch.vector(entries.len())?;
    for entry in entries.iter() {
        scratch.poll()?;
        scratch.push(&mut buffer, *entry)?;
    }
    let mut width = 1;
    while width < entries.len() {
        let mut start = 0;
        while start < entries.len() {
            let middle = start.saturating_add(width).min(entries.len());
            let end = middle.saturating_add(width).min(entries.len());
            let (mut left, mut right) = (start, middle);
            for output in &mut buffer[start..end] {
                scratch.poll()?;
                let take_left = if right == end {
                    true
                } else if left == middle {
                    false
                } else {
                    scratch
                        .compare_keys(&entries[left].0, &entries[right].0)?
                        .unwrap_or(core::cmp::Ordering::Equal)
                        .is_le()
                };
                if take_left {
                    *output = entries[left];
                    left += 1;
                } else {
                    *output = entries[right];
                    right += 1;
                }
            }
            start = end;
        }
        for (output, entry) in entries.iter_mut().zip(&buffer) {
            scratch.poll()?;
            *output = *entry;
        }
        width = width.saturating_mul(2);
    }
    Ok(())
}

enum IdentityPair<'a> {
    Slot(&'a FieldValue, &'a FieldValue),
    Value(&'a Value, &'a Value),
}

fn queue_slots<'a>(
    pending: &mut Vec<IdentityPair<'a>>,
    left: &'a [FieldValue],
    right: &'a [FieldValue],
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    if left.len() != right.len() {
        return Ok(false);
    }
    for (a, b) in left.iter().zip(right) {
        scratch.poll()?;
        scratch.push(pending, IdentityPair::Slot(a, b))?;
    }
    Ok(true)
}

fn queue_values<'a>(
    pending: &mut Vec<IdentityPair<'a>>,
    left: &'a [Value],
    right: &'a [Value],
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    if left.len() != right.len() {
        return Ok(false);
    }
    for (a, b) in left.iter().zip(right) {
        scratch.poll()?;
        scratch.push(pending, IdentityPair::Value(a, b))?;
    }
    Ok(true)
}

#[implements("FR-106-AC-12", "FR-106-AC-15")]
fn same_slots(
    left: &[FieldValue],
    right: &[FieldValue],
    scratch: &Scratch<'_>,
) -> Result<bool, Stop> {
    let mut pending = Vec::new();
    if !queue_slots(&mut pending, left, right, scratch)? {
        return Ok(false);
    }
    while let Some(pair) = pending.pop() {
        scratch.poll()?;
        let equal = match pair {
            IdentityPair::Slot(a, b) => match (a, b) {
                (FieldValue::Absent, FieldValue::Absent) | (FieldValue::Null, FieldValue::Null) => {
                    true
                }
                (FieldValue::Present(a), FieldValue::Present(b)) => {
                    scratch.push(&mut pending, IdentityPair::Value(a, b))?;
                    true
                }
                (FieldValue::Absent, FieldValue::Null | FieldValue::Present(_))
                | (FieldValue::Null, FieldValue::Absent | FieldValue::Present(_))
                | (FieldValue::Present(_), FieldValue::Absent | FieldValue::Null) => false,
            },
            IdentityPair::Value(a, b) => match (a, b) {
                // A missing observation is not an admitted slot value and
                // cannot establish identity of complete representations.
                (Value::UnavailableSequenceOccurrence, _) => false,
                (Value::Boolean(a), Value::Boolean(b)) => a == b,
                (Value::Integer(a), Value::Integer(b)) => a == b,
                (Value::Rational(a), Value::Rational(b)) => a == b,
                (Value::Decimal(a), Value::Decimal(b)) => a.representation() == b.representation(),
                (Value::Float(a), Value::Float(b)) => {
                    a.width() == b.width() && a.bits() == b.bits()
                }
                (Value::Quantity(a), Value::Quantity(b)) => a == b,
                (Value::Text(a), Value::Text(b)) => {
                    a.text_type() == b.text_type()
                        && a.payload() == b.payload()
                        && a.retained() == b.retained()
                }
                (Value::String(_), Value::String(_)) => kernel_equal(a, b, scratch)?,
                (Value::Uuid(a), Value::Uuid(b)) => a == b,
                (Value::Timestamp(a), Value::Timestamp(b)) => a == b,
                (Value::Enum(a), Value::Enum(b)) => a == b,
                (Value::Population(a), Value::Population(b)) => a == b,
                (Value::Option(a), Value::Option(b)) => {
                    a.payload_type() == b.payload_type()
                        && match (a.payload(), b.payload()) {
                            (None, None) => true,
                            (Some(a), Some(b)) => {
                                scratch.push(&mut pending, IdentityPair::Value(a, b))?;
                                true
                            }
                            (None, Some(_)) | (Some(_), None) => false,
                        }
                }
                (Value::Composite(a), Value::Composite(b)) => {
                    a.declaration() == b.declaration()
                        && queue_slots(&mut pending, a.slots(), b.slots(), scratch)?
                }
                (Value::Union(a), Value::Union(b)) => {
                    a.member() == b.member()
                        && queue_values(&mut pending, a.payload(), b.payload(), scratch)?
                }
                (Value::Collection(a), Value::Collection(b)) => {
                    a.collection_type() == b.collection_type()
                        && queue_values(&mut pending, a.elements(), b.elements(), scratch)?
                }
                (Value::Map(_), Value::Map(_)) => kernel_equal(a, b, scratch)?,
                (Value::Reference(a), Value::Reference(b)) => a == b,
                (Value::ClockReference(a), Value::ClockReference(b)) => a == b,
                (Value::Bytes(_), Value::Bytes(_)) => kernel_equal(a, b, scratch)?,
                (Value::JsonObject(a), Value::JsonObject(b)) => a == b,
                (Value::Boolean(_), _)
                | (Value::Integer(_), _)
                | (Value::Rational(_), _)
                | (Value::Decimal(_), _)
                | (Value::Float(_), _)
                | (Value::Quantity(_), _)
                | (Value::Text(_), _)
                | (Value::String(_), _)
                | (Value::Uuid(_), _)
                | (Value::Timestamp(_), _)
                | (Value::Enum(_), _)
                | (Value::Population(_), _)
                | (Value::Option(_), _)
                | (Value::Composite(_), _)
                | (Value::Union(_), _)
                | (Value::Collection(_), _)
                | (Value::Map(_), _)
                | (Value::Reference(_), _)
                | (Value::ClockReference(_), _)
                | (Value::Bytes(_), _)
                | (Value::JsonObject(_), _) => false,
            },
        };
        if !equal {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Compare two values with the kernel's bounded equality relation, which
/// polls the caller's cancellation and admits its workspace.
#[implements("FR-106-AC-14")]
fn kernel_equal(left: &Value, right: &Value, scratch: &Scratch<'_>) -> Result<bool, Stop> {
    match planned_equality(left, right, scratch.bounds(), scratch.storage()) {
        Outcome::Completed(same) => Ok(same),
        Outcome::Stopped(stop) => Err(stop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declaration::{
        Component, CompositeDeclaration, ConstructionCause, EnvironmentError, FieldDeclaration,
        ObjectTypeDeclaration, TypeEnvironmentLimits,
    };
    use alloc::boxed::Box;
    use alloc::collections::BTreeSet;
    use alloc::vec;
    use filament_exact::{
        from_admitted_map, Cancel, CancelCause, EffectiveId, FloatType, IeeeValue, IeeeWidth,
        Integer, MapType, Needed, ObjectId, Outcome, PhysicalStop, Presence, StorageClass,
        Timestamp, Uuid, ValueLimits, ValueType,
    };
    use ix_trace_rs::trace;

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture needs an EffectiveId; production code mints none"
    )]
    fn object_type(byte: u8) -> EffectiveId {
        crate::test_identity::effective(u64::from(byte))
    }

    const A: u8 = 1;
    const B: u8 = 2;
    const UNDECLARED: u8 = 3;

    fn bounds() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: 1 << 20,
                decimal_digits: 1 << 20,
                scale_expansion: 1 << 20,
                text_input_bytes: 1 << 20,
                text_scalars: 1 << 20,
                normalized_scalars: 1 << 20,
                unit_edges: 1 << 20,
                value_occurrences: 1 << 20,
            },
            Cancel::new(),
        )
    }

    fn string(text: &str) -> Value {
        Value::string(text, &bounds(), &storage(1 << 30)).expect("fixture string admits")
    }

    fn bytes_value(octets: &[u8]) -> Value {
        Value::bytes(octets, &bounds(), &storage(1 << 30)).expect("fixture bytes admit")
    }

    fn storage(bound: u64) -> StorageBudget {
        StorageBudget::new(StorageClass::Workspace, bound)
    }

    fn env(
        composites: impl IntoIterator<Item = CompositeDeclaration>,
        objects: impl IntoIterator<Item = ObjectTypeDeclaration>,
    ) -> Result<TypeEnvironment, EnvironmentError> {
        TypeEnvironment::bounded(
            composites,
            objects,
            TypeEnvironmentLimits::default(),
            &bounds(),
            &storage(1 << 30),
        )
    }

    /// A completed construction; a stop is a test failure.
    fn completed(outcome: Outcome<Value>) -> Value {
        match outcome {
            Outcome::Completed(value) => value,
            Outcome::Stopped(stop) => panic!("fixture construction stopped: {stop:?}"),
        }
    }

    fn collection_type(collection: filament_exact::CollectionType) -> ValueType {
        ValueType::collection(collection, &bounds(), &storage(1 << 30))
            .expect("fixture collection type")
    }

    fn map_type_of(map: MapType) -> ValueType {
        ValueType::map(map, &bounds(), &storage(1 << 30)).expect("fixture map type")
    }

    fn admitted_map(map_type: MapType, entries: Vec<(Value, Value)>) -> Value {
        from_admitted_map(map_type, entries, &bounds(), &storage(1 << 30))
            .expect("map entries admit")
    }

    /// Admit under generous bounds; a stop is a test failure.
    fn build<'n>(
        types: &TypeEnvironment,
        objects: impl IntoIterator<Item = (ObjectReference, Vec<(&'n str, FieldValue)>)>,
        tolerated: &[ObjectReference],
    ) -> Result<ObjectClosure, ObjectClosureRefusal> {
        match ObjectClosure::new(types, objects, tolerated, &bounds(), &storage(1 << 30)) {
            Ok(closure) => Ok(closure),
            Err(ObjectClosureError::Invalid(refusal)) => Err(refusal),
            Err(ObjectClosureError::Stopped(stop)) => panic!("unexpected stop: {stop:?}"),
        }
    }

    fn same(left: &ObjectClosure, right: &ObjectClosure) -> bool {
        left.same(right, &bounds(), &storage(1 << 30))
            .expect("generous bounds")
    }

    fn slots_same(left: &[FieldValue], right: &[FieldValue]) -> bool {
        let bounds = bounds();
        let budget = storage(1 << 30);
        same_slots(left, right, &Scratch::new(&bounds, &budget)).expect("generous bounds")
    }

    fn check_closed_in(
        closure: &ObjectClosure,
        owner: &ObjectReference,
        slots: &[FieldValue],
        tolerated: &BTreeSet<&ObjectReference>,
    ) -> Result<(), ObjectClosureRefusal> {
        let bounds = bounds();
        let budget = storage(1 << 30);
        let scratch = Scratch::new(&bounds, &budget);
        let mut targets = OrderedIndex::default();
        for reference in tolerated {
            scratch.insert(&mut targets, *reference, ()).unwrap();
        }
        match closure.check_closed(owner, slots, &targets, &scratch) {
            Ok(()) => Ok(()),
            Err(ObjectClosureError::Invalid(refusal)) => Err(refusal),
            Err(ObjectClosureError::Stopped(stop)) => panic!("unexpected stop: {stop:?}"),
        }
    }

    #[trace("FR-106-AC-16", "FR-106-AC-17")]
    #[test]
    fn closure_preserves_named_slots_and_each_semantic_refusal() {
        let types = ordered(["a", "b"]);
        let owner = reference(A, "owner");
        let supplied = || vec![(owner.clone(), vec![("b", int(2)), ("a", int(1))])];
        let admitted = build(&types, supplied(), &[]).expect("closure admits");
        let (actual_owner, attributes) = admitted.iter().next().unwrap();
        assert_eq!(actual_owner, &owner);
        let named: Vec<_> = attributes
            .iter()
            .map(|(name, slot)| (name, held(slot)))
            .collect();
        let (one, two) = (integer(1), integer(2));
        assert_eq!(
            named,
            vec![("a", Some(&one)), ("b", Some(&two)), ("note", None)]
        );

        let types = self::types();
        let cases = [
            (
                vec![object(&owner), object(&owner)],
                ObjectClosureCause::DuplicateObject,
            ),
            (
                vec![object(&reference(UNDECLARED, "unknown"))],
                ObjectClosureCause::UnknownObjectType,
            ),
            (
                vec![(owner.clone(), vec![])],
                ObjectClosureCause::Attribute(ConstructionRefusal {
                    component: Component::Field("x".into()),
                    cause: ConstructionCause::MissingField,
                }),
            ),
            (
                vec![(owner.clone(), vec![("other", int(1))])],
                ObjectClosureCause::Attribute(ConstructionRefusal {
                    component: Component::Field("other".into()),
                    cause: ConstructionCause::UndeclaredField,
                }),
            ),
            (
                vec![(owner.clone(), vec![("x", int(1)), ("x", int(2))])],
                ObjectClosureCause::Attribute(ConstructionRefusal {
                    component: Component::Field("x".into()),
                    cause: ConstructionCause::DuplicateField,
                }),
            ),
            (
                vec![(
                    owner.clone(),
                    vec![("x", FieldValue::Present(Value::Boolean(true)))],
                )],
                ObjectClosureCause::Attribute(ConstructionRefusal {
                    component: Component::Field("x".into()),
                    cause: ConstructionCause::TypeMismatch,
                }),
            ),
        ];
        for (objects, expected) in cases {
            let refusal = build(&types, objects, &[]).expect_err("malformed closure must refuse");
            assert_eq!(refusal.cause, expected);
        }
    }

    /// Every storage bound below the admission's need stops it with the
    /// workspace limit and nothing live; the exact bound admits.
    #[trace("FR-106-AC-16", "FR-106-AC-17")]
    #[test]
    fn storage_exact_fit_admits_and_one_byte_under_stops() {
        let types = types();
        let owner = reference(A, "owner");
        let bounds = bounds();
        let mut exact = None;
        for bytes in 0..8192_u64 {
            let budget = storage(bytes);
            let outcome = ObjectClosure::new(&types, [object(&owner)], &[], &bounds, &budget);
            assert_eq!(budget.live(), 0, "every lease is released");
            match outcome {
                Ok(_) => {
                    exact = Some(bytes);
                    break;
                }
                Err(ObjectClosureError::Stopped(Stop::Physical(
                    PhysicalStop::WorkspaceLimit { bound, .. },
                ))) => assert_eq!(bound, bytes),
                Err(other) => panic!("unexpected failure: {other:?}"),
            }
        }
        let exact = exact.expect("a finite storage bound admits one object");
        assert!(exact > 0);
        let under = storage(exact - 1);
        assert!(matches!(
            ObjectClosure::new(&types, [object(&owner)], &[], &bounds, &under),
            Err(ObjectClosureError::Stopped(Stop::Physical(
                PhysicalStop::WorkspaceLimit {
                    requested: Needed::Exact(_),
                    ..
                }
            )))
        ));
    }

    /// A tripped handle yields its own cause, never a limit, before any
    /// object is admitted.
    #[trace("FR-106-AC-17")]
    #[test]
    fn a_cancelled_handle_is_reported_unchanged() {
        let types = types();
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let bounds = bounds();
            bounds.cancel().cancel(cause);
            let budget = storage(1 << 30);
            let stopped = ObjectClosure::new(
                &types,
                [object(&reference(A, "owner"))],
                &[],
                &bounds,
                &budget,
            )
            .expect_err("a tripped handle stops admission");
            assert!(matches!(
                stopped,
                ObjectClosureError::Stopped(Stop::Cancelled { cause: actual }) if actual == cause
            ));
            assert_eq!(budget.live(), 0);
        }
    }

    /// A handle the caller trips from inside its own object iterator stops
    /// the closure at the next poll, with the cause unchanged and nothing live.
    #[trace("FR-106-AC-17", "FR-137-AC-5")]
    #[test]
    fn a_handle_tripped_inside_the_caller_iterator_stops_the_closure() {
        let types = types();
        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let bounds = bounds();
            let budget = storage(1 << 30);
            let owners = [reference(A, "first"), reference(A, "second")];
            let cancel = bounds.cancel();
            let objects = owners.iter().map(|owner| {
                cancel.cancel(cause);
                object(owner)
            });
            let stopped = ObjectClosure::new(&types, objects, &[], &bounds, &budget)
                .expect_err("a handle tripped mid-operation stops the closure");
            assert!(matches!(
                stopped,
                ObjectClosureError::Stopped(Stop::Cancelled { cause: actual }) if actual == cause
            ));
            assert_eq!(budget.live(), 0);
        }
    }

    /// Model object types `A` and `B`, each with one required `Int`
    /// attribute `x`.
    fn types() -> TypeEnvironment {
        let declare = |byte, name| {
            ObjectTypeDeclaration::new(
                object_type(byte),
                name,
                vec![FieldDeclaration::new(
                    "x",
                    ValueType::Integer,
                    Presence::Required,
                )],
            )
        };
        env([], [declare(A, "A"), declare(B, "B")]).expect("two object types admit")
    }

    fn reference(type_byte: u8, key: &str) -> ObjectReference {
        let (bounds, budget) = (bounds(), storage(1 << 30));
        let id = ObjectId::construct(key.into(), &bounds, &budget).expect("non-empty key");
        ObjectReference::construct(
            crate::test_identity::universe(9),
            object_type(type_byte),
            id,
            &bounds,
            &budget,
        )
        .expect("fixture reference")
    }

    fn object(reference: &ObjectReference) -> (ObjectReference, Vec<(&'static str, FieldValue)>) {
        (
            reference.clone(),
            vec![("x", FieldValue::Present(Value::Integer(1_i64.into())))],
        )
    }

    fn observed_integer_sequence(last: Value) -> Value {
        let ty = filament_exact::CollectionType::new(
            filament_exact::CollectionKind::Sequence,
            ValueType::Integer,
            None,
        );
        let value = completed(filament_exact::form(
            &ty,
            vec![Value::Integer(1_i64.into()), last],
            &bounds(),
            &storage(1 << 30),
        ));
        assert_eq!(
            collection_type(ty).admits(&value, &bounds(), &storage(1 << 30)),
            Ok(true)
        );
        value
    }

    #[trace("FR-106-AC-15")]
    #[test]
    fn unavailable_values_do_not_establish_complete_object_closure() {
        let owner = reference(A, "owner");
        let refused_attribute = |value| {
            build(
                &types(),
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect_err("an unavailable observation is not an Integer value")
        };
        let expected = ObjectClosureRefusal {
            object: owner.clone(),
            cause: ObjectClosureCause::Attribute(ConstructionRefusal {
                component: Component::Field("x".into()),
                cause: ConstructionCause::TypeMismatch,
            }),
        };
        assert_eq!(
            refused_attribute(Value::unavailable_sequence_occurrence()),
            expected,
        );
        let sequence_type = collection_type(filament_exact::CollectionType::new(
            filament_exact::CollectionKind::Sequence,
            ValueType::Integer,
            None,
        ));
        let sequence_types = env(
            [],
            [ObjectTypeDeclaration::new(
                object_type(A),
                "A",
                vec![FieldDeclaration::new(
                    "x",
                    sequence_type,
                    Presence::Required,
                )],
            )],
        )
        .expect("a sequence-valued attribute admits");
        let closure = |value| {
            build(
                &sequence_types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
        };
        assert_eq!(
            closure(observed_integer_sequence(
                Value::unavailable_sequence_occurrence()
            ))
            .expect_err("an incomplete sequence does not establish complete closure"),
            expected,
        );
        let available = closure(observed_integer_sequence(Value::Integer(2_i64.into())))
            .expect("a fully available sequence closes");
        assert!(available.contains(&owner));
        let refused = check_closed_in(
            &available,
            &owner,
            &[FieldValue::Present(Value::unavailable_sequence_occurrence())],
            &BTreeSet::new(),
        )
        .expect_err("the reference walk cannot prove closure from a missing value");
        assert_eq!(
            refused,
            ObjectClosureRefusal {
                object: owner,
                cause: ObjectClosureCause::Attribute(ConstructionRefusal {
                    component: Component::Value,
                    cause: ConstructionCause::TypeMismatch,
                }),
            },
        );
    }

    #[trace("FR-106-AC-15")]
    #[test]
    fn unavailable_values_do_not_establish_slot_identity() {
        let unavailable = || FieldValue::Present(Value::unavailable_sequence_occurrence());
        let available = || FieldValue::Present(Value::Integer(1_i64.into()));
        assert!(!slots_same(&[unavailable()], &[unavailable()]));
        assert!(!slots_same(&[unavailable()], &[available()]));
        assert!(!slots_same(&[available()], &[unavailable()]));
        assert!(slots_same(&[available()], &[available()]));
        let sequence = |last| FieldValue::Present(observed_integer_sequence(last));
        assert!(!slots_same(
            &[sequence(Value::unavailable_sequence_occurrence())],
            &[sequence(Value::unavailable_sequence_occurrence())],
        ));
        assert!(slots_same(
            &[sequence(Value::Integer(2_i64.into()))],
            &[sequence(Value::Integer(2_i64.into()))],
        ));
    }

    /// A map-valued field environment with the supplied value type.
    fn map_field_types(key: ValueType, values: ValueType) -> TypeEnvironment {
        let map_type = map_type_of(MapType::new(key, values, None).expect("leaf keys admit"));
        env(
            [],
            [
                ObjectTypeDeclaration::new(
                    object_type(A),
                    "A",
                    vec![FieldDeclaration::new("x", map_type, Presence::Required)],
                ),
                ObjectTypeDeclaration::new(
                    object_type(B),
                    "B",
                    vec![FieldDeclaration::new(
                        "x",
                        ValueType::Integer,
                        Presence::Required,
                    )],
                ),
            ],
        )
        .expect("one map-valued object type admits")
    }

    /// TC-904 row 1: a second object with an admitted identity triple
    /// refuses `DuplicateObject`, naming that triple.
    #[trace("TC-904", "FR-106-AC-10")]
    #[test]
    fn a_duplicate_identity_triple_refuses() {
        let a = reference(A, "a");
        assert_eq!(
            build(&types(), [object(&a), object(&a)], &[]).unwrap_err(),
            ObjectClosureRefusal {
                object: a,
                cause: ObjectClosureCause::DuplicateObject,
            }
        );
    }

    /// TC-904 row 2: an object whose type names no model object type of the
    /// environment refuses `UnknownObjectType`.
    #[trace("TC-904", "FR-106-AC-10")]
    #[test]
    fn a_non_model_object_type_refuses() {
        let stray = reference(UNDECLARED, "s");
        assert_eq!(
            build(&types(), [object(&stray)], &[]).unwrap_err(),
            ObjectClosureRefusal {
                object: stray,
                cause: ObjectClosureCause::UnknownObjectType,
            }
        );
    }

    /// TC-904 rows 3 and 4: `find` returns the one object a universe and
    /// key name, and none when two objects of different types share them.
    #[trace("TC-904", "FR-106-AC-10")]
    #[test]
    fn find_returns_none_for_an_ambiguous_key() {
        let universe = crate::test_identity::universe(9);
        let a = reference(A, "k");
        let single = build(&types(), [object(&a)], &[]).unwrap();
        assert_eq!(single.find(universe.clone(), "k"), Some(&a));

        let b = reference(B, "k");
        let both = build(&types(), [object(&a), object(&b)], &[]).unwrap();
        assert!(both.contains(&a) && both.contains(&b));
        assert_eq!(both.find(universe.clone(), "k"), None);
    }

    /// Native leaves are admitted as their own attribute kinds and do not
    /// contribute a dangling reference to closure traversal.
    #[trace("TC-910", "FR-111-AC-2", "FR-370-AC-1")]
    #[test]
    fn native_attributes_admit_and_wrong_kinds_refuse() {
        let native_type = object_type(4);
        let types = env(
            [],
            [ObjectTypeDeclaration::new(
                native_type.clone(),
                "Native",
                vec![
                    FieldDeclaration::new("u", ValueType::Uuid, Presence::Required),
                    FieldDeclaration::new("t", ValueType::Timestamp, Presence::Required),
                ],
            )],
        )
        .expect("native leaf attributes admit as declarations");
        let owner = reference(4, "native");
        let expected_uuid = Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff")
            .expect("canonical UUID");
        let expected_timestamp = Timestamp::from_canonical_text("-1", &bounds(), &storage(1 << 30))
            .expect("canonical timestamp");
        let uuid = || Value::Uuid(expected_uuid);
        let timestamp = || Value::Timestamp(expected_timestamp);
        let attributes = |u, t| vec![("u", FieldValue::Present(u)), ("t", FieldValue::Present(t))];
        let closure = build(
            &types,
            [(owner.clone(), attributes(uuid(), timestamp()))],
            &[],
        )
        .expect("native leaves close without referenced objects");
        assert!(matches!(
            closure.attribute(&types, &owner, &FieldRef::new(native_type.clone(), "u")),
            Some(FieldValue::Present(Value::Uuid(actual))) if *actual == expected_uuid
        ));
        assert!(matches!(
            closure.attribute(&types, &owner, &FieldRef::new(native_type.clone(), "t")),
            Some(FieldValue::Present(Value::Timestamp(actual))) if *actual == expected_timestamp
        ));

        for (u, t, field) in [
            (timestamp(), timestamp(), "u"),
            (uuid(), uuid(), "t"),
            (Value::Integer(1_i64.into()), timestamp(), "u"),
            (uuid(), Value::Integer(1_i64.into()), "t"),
        ] {
            assert_eq!(
                build(&types, [(owner.clone(), attributes(u, t))], &[])
                    .expect_err("wrong attribute kind must refuse"),
                ObjectClosureRefusal {
                    object: owner.clone(),
                    cause: ObjectClosureCause::Attribute(ConstructionRefusal {
                        component: Component::Field(field.into()),
                        cause: ConstructionCause::TypeMismatch,
                    }),
                }
            );
        }
    }

    /// Provenance: QSL-2379, QSL-2242
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn byte_attributes_are_closed_and_compared_structurally() {
        let native_type = object_type(4);
        let types = env(
            [],
            [ObjectTypeDeclaration::new(
                native_type,
                "Native",
                vec![FieldDeclaration::new(
                    "bytes",
                    ValueType::Bytes,
                    Presence::Required,
                )],
            )],
        )
        .expect("byte leaves admit as declarations");
        let owner = reference(4, "native");
        let closure = |bytes: Vec<u8>| {
            build(
                &types,
                [(
                    owner.clone(),
                    vec![("bytes", FieldValue::Present(bytes_value(&bytes)))],
                )],
                &[],
            )
            .expect("native values close without referenced objects")
        };

        let bytes = vec![0, 0xff];
        let admitted = closure(bytes.clone());
        assert!(matches!(
            admitted.attribute(&types, &owner, &FieldRef::new(object_type(4), "bytes")),
            Some(FieldValue::Present(Value::Bytes(actual))) if actual.as_slice() == bytes.as_slice()
        ));
        assert!(same(&admitted, &closure(bytes.clone())));
        assert!(!same(&closure(vec![0]), &closure(vec![1])));
    }

    /// Native string and byte leaves compare by content through the kernel's
    /// bounded equality, keeping the caller's cancellation cause and bounds.
    #[trace("FR-106-AC-12", "FR-106-AC-17")]
    #[test]
    fn native_leaf_comparison_is_bounded_and_cancellable() {
        let types = env(
            [],
            [ObjectTypeDeclaration::new(
                object_type(4),
                "Native",
                vec![
                    FieldDeclaration::new("text", ValueType::String, Presence::Required),
                    FieldDeclaration::new("bytes", ValueType::Bytes, Presence::Required),
                ],
            )],
        )
        .expect("native leaves admit as declarations");
        let owner = reference(4, "native");
        let closure = |text: &str, bytes: &[u8]| {
            build(
                &types,
                [(
                    owner.clone(),
                    vec![
                        ("text", FieldValue::Present(string(text))),
                        ("bytes", FieldValue::Present(bytes_value(bytes))),
                    ],
                )],
                &[],
            )
            .expect("native values close without referenced objects")
        };
        let base = closure("abc", &[1, 2]);
        assert!(same(&base, &closure("abc", &[1, 2])));
        assert!(!same(&base, &closure("abd", &[1, 2])));
        assert!(!same(&base, &closure("abc", &[1, 3])));
        assert!(!same(&base, &closure("abc", &[1])));

        for cause in [CancelCause::Requested, CancelCause::Deadline] {
            let tripped = Bounds::new(*bounds().limits(), Cancel::new());
            tripped.cancel().cancel(cause);
            let budget = storage(1 << 30);
            let stopped = base
                .same(&closure("abc", &[1, 2]), &tripped, &budget)
                .expect_err("a tripped handle stops the comparison");
            assert!(matches!(stopped, Stop::Cancelled { cause: actual } if actual == cause));
            assert_eq!(budget.live(), 0);
        }

        let budget = storage(0);
        assert!(matches!(
            base.same(&closure("abc", &[1, 2]), &bounds(), &budget),
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
        ));
        assert_eq!(budget.live(), 0);
    }

    #[cfg(feature = "json-object")]
    /// Provenance: QSL-2379, QSL-2242
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn json_object_attributes_are_closed_and_compared_canonically() {
        let native_type = object_type(4);
        let types = env(
            [],
            [ObjectTypeDeclaration::new(
                native_type,
                "Native",
                vec![FieldDeclaration::new(
                    "json",
                    ValueType::JsonObject,
                    Presence::Required,
                )],
            )],
        )
        .expect("JSON object leaf admits as a declaration");
        let owner = reference(4, "native");
        let json = |source| {
            Value::JsonObject(
                filament_exact::JsonObject::from_json_text(source, &bounds(), &storage(1 << 30))
                    .expect("valid JSON object"),
            )
        };
        let closure = |json| {
            build(
                &types,
                [(owner.clone(), vec![("json", FieldValue::Present(json))])],
                &[],
            )
            .expect("JSON object value closes without referenced objects")
        };

        let admitted = closure(json("{\"a\":1}"));
        assert!(matches!(
            admitted.attribute(&types, &owner, &FieldRef::new(object_type(4), "json")),
            Some(FieldValue::Present(Value::JsonObject(actual)))
                if actual.canonical_text() == "{\"a\":1}"
        ));
        assert!(same(&admitted, &closure(json("{ \"a\" : 1 }"))));
        assert!(!same(
            &closure(json("{\"a\":1}")),
            &closure(json("{\"a\":2}"))
        ));
    }

    /// A reference in a map value contributes to the object's closure.
    #[trace("TC-904", "FR-106-AC-11", "FR-106-AC-13")]
    #[test]
    fn a_map_value_with_a_dangling_reference_refuses() {
        let types = map_field_types(ValueType::String, ValueType::Reference(object_type(B)));
        let owner = reference(A, "owner");
        let missing = reference(B, "missing");
        let map = admitted_map(
            MapType::new(
                ValueType::String,
                ValueType::Reference(object_type(B)),
                None,
            )
            .expect("leaf string keys admit"),
            vec![(string("target"), Value::Reference(missing.clone()))],
        );

        assert_eq!(
            build(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                &[],
            )
            .expect_err("the map contains a dangling reference"),
            ObjectClosureRefusal {
                object: owner,
                cause: ObjectClosureCause::DanglingReference(missing),
            }
        );

        let key_types = map_field_types(ValueType::Reference(object_type(B)), ValueType::Integer);
        let missing_key = reference(B, "missing-key");
        let key_map = admitted_map(
            MapType::new(
                ValueType::Reference(object_type(B)),
                ValueType::Integer,
                None,
            )
            .expect("reference keys are leaf keys"),
            vec![(
                Value::Reference(missing_key.clone()),
                Value::Integer(1_i64.into()),
            )],
        );
        let key_owner = reference(A, "key-owner");
        assert_eq!(
            build(
                &key_types,
                [(key_owner.clone(), vec![("x", FieldValue::Present(key_map))])],
                &[],
            )
            .expect_err("the map key is a dangling reference"),
            ObjectClosureRefusal {
                object: key_owner,
                cause: ObjectClosureCause::DanglingReference(missing_key),
            }
        );
    }

    /// TC-904 row 14: the first dangling reference in walk order is in the
    /// canonical-first `Map` entry whatever order the entries were inserted,
    /// and within an entry a key's reference is named before its value's.
    #[trace("TC-904", "FR-106-AC-13")]
    #[test]
    fn a_map_is_walked_in_canonical_key_order_key_before_value() {
        let ref_type = || ValueType::Reference(object_type(B));
        let types = map_field_types(ValueType::Integer, ref_type());
        let owner = reference(A, "owner");
        let (r9, r10) = (reference(B, "r9"), reference(B, "r10"));
        let entry = |key: i64, target: &ObjectReference| {
            (Value::Integer(key.into()), Value::Reference(target.clone()))
        };
        for entries in [
            vec![entry(10, &r10), entry(9, &r9)],
            vec![entry(9, &r9), entry(10, &r10)],
        ] {
            let map = admitted_map(
                MapType::new(ValueType::Integer, ref_type(), None).expect("leaf keys admit"),
                entries,
            );
            assert_eq!(
                build(
                    &types,
                    [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                    &[],
                )
                .expect_err("the map holds dangling references"),
                ObjectClosureRefusal {
                    object: owner.clone(),
                    cause: ObjectClosureCause::DanglingReference(r9.clone()),
                }
            );
        }

        let key_types = map_field_types(ref_type(), ref_type());
        let (rk, rv) = (reference(B, "rk"), reference(B, "rv"));
        let map = admitted_map(
            MapType::new(ref_type(), ref_type(), None).expect("reference keys are leaf keys"),
            vec![(Value::Reference(rk.clone()), Value::Reference(rv))],
        );
        assert_eq!(
            build(
                &key_types,
                [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                &[],
            )
            .expect_err("the map holds dangling references"),
            ObjectClosureRefusal {
                object: owner,
                cause: ObjectClosureCause::DanglingReference(rk),
            }
        );
    }

    /// Map entry order does not change the value identity of an object.
    #[trace("TC-904", "FR-106-AC-12", "FR-106-AC-14")]
    #[test]
    fn map_entry_order_does_not_change_object_closure_equality() {
        let types = map_field_types(ValueType::String, ValueType::Integer);
        let owner = reference(A, "owner");
        let map_type = || {
            MapType::new(ValueType::String, ValueType::Integer, None)
                .expect("leaf string keys admit")
        };
        let map = |entries| admitted_map(map_type(), entries);
        let first = map(vec![
            (string("a"), Value::Integer(1_i64.into())),
            (string("b"), Value::Integer(2_i64.into())),
        ]);
        let reversed = map(vec![
            (string("b"), Value::Integer(2_i64.into())),
            (string("a"), Value::Integer(1_i64.into())),
        ]);
        let closure = |value| {
            build(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(same(&closure(first), &closure(reversed)));
    }

    /// A float key is compared by numeric equality, so `-0.0` and `+0.0`
    /// name one key.
    #[trace("TC-904", "FR-106-AC-14")]
    #[test]
    fn float_map_keys_compare_by_numeric_equality_in_closure_equality() {
        let float = FloatType::exact(IeeeWidth::Binary64);
        let types = map_field_types(ValueType::Float(float), ValueType::Integer);
        let owner = reference(A, "owner");
        let map_type = || {
            MapType::new(ValueType::Float(float), ValueType::Integer, None)
                .expect("float keys admit")
        };
        let map = |bits: u64| {
            admitted_map(
                map_type(),
                vec![(
                    Value::Float(IeeeValue::binary64(bits)),
                    Value::Integer(1_i64.into()),
                )],
            )
        };
        let closure = |value| {
            build(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(same(
            &closure(map(0x8000_0000_0000_0000)),
            &closure(map(0x0000_0000_0000_0000))
        ));
    }

    /// Maps of different `MapType` are not equal, even when both are empty.
    #[trace("TC-904", "FR-106-AC-14")]
    #[test]
    fn maps_of_different_map_types_are_not_equal_in_closure_equality() {
        let string_types = map_field_types(ValueType::String, ValueType::Integer);
        let integer_types = map_field_types(ValueType::Integer, ValueType::Integer);
        let owner = reference(A, "owner");
        let empty = |key| {
            admitted_map(
                MapType::new(key, ValueType::Integer, None).expect("leaf keys admit"),
                vec![],
            )
        };
        let closure = |types: &TypeEnvironment, value| {
            build(
                types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(!same(
            &closure(&string_types, empty(ValueType::String)),
            &closure(&integer_types, empty(ValueType::Integer))
        ));
    }

    /// Object type `A` declared with integer attributes in `order`, an
    /// optional `note` last.
    fn ordered(order: [&str; 2]) -> TypeEnvironment {
        let int = |name| FieldDeclaration::new(name, ValueType::Integer, Presence::Required);
        env(
            [],
            [ObjectTypeDeclaration::new(
                object_type(A),
                "A",
                vec![
                    int(order[0]),
                    int(order[1]),
                    FieldDeclaration::new("note", ValueType::Integer, Presence::Optional),
                ],
            )],
        )
        .expect("one object type admits")
    }

    fn int(value: i64) -> FieldValue {
        FieldValue::Present(Value::Integer(value.into()))
    }

    /// The integer a slot holds; `None` for an absent, null or non-integer
    /// slot (`FieldValue` has no `PartialEq`).
    fn held(slot: &FieldValue) -> Option<&Integer> {
        match slot {
            FieldValue::Present(Value::Integer(integer)) => Some(integer),
            FieldValue::Present(_) | FieldValue::Absent | FieldValue::Null => None,
        }
    }

    fn integer(value: i64) -> Integer {
        value.into()
    }

    /// TC-904 row 9: a closure admitted under `{b, a}` and read under
    /// `{a, b}` returns each same-typed attribute's own slot by name, and
    /// an attribute the admitting environment never declared reads `None`.
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn attribute_reads_by_name_across_reordered_environments() {
        let admitting = ordered(["b", "a"]);
        let reading = ordered(["a", "b"]);
        let owner = reference(A, "o");
        let closure = build(
            &admitting,
            [(owner.clone(), vec![("a", int(1)), ("b", int(2))])],
            &[],
        )
        .expect("one object closes");
        let field = |name| FieldRef::new(object_type(A), name);
        let read = |types: &TypeEnvironment, target: &ObjectReference, name| {
            closure.attribute(types, target, &field(name)).map(held)
        };
        let (one, two) = (integer(1), integer(2));
        assert_eq!(read(&reading, &owner, "a"), Some(Some(&one)));
        assert_eq!(read(&reading, &owner, "b"), Some(Some(&two)));

        let renamed = ordered(["a", "c"]);
        assert_eq!(read(&renamed, &owner, "c"), None);
        assert_eq!(read(&reading, &reference(A, "none"), "a"), None);

        // Equal slot vectors under reordered names are different objects:
        // `a = 2, b = 1` under `{a, b}` stores `[2, 1]`, as `closure` does.
        let swapped = build(
            &reading,
            [(owner.clone(), vec![("a", int(2)), ("b", int(1))])],
            &[],
        )
        .expect("one object closes");
        assert!(!same(&closure, &swapped));
        let rebuilt = build(
            &admitting,
            [(owner.clone(), vec![("b", int(2)), ("a", int(1))])],
            &[],
        )
        .expect("one object closes");
        assert!(same(&closure, &rebuilt));
    }

    /// TC-904 row 11: attributes of different types, more than two of them
    /// and inherited from two supertypes whose order differs between the
    /// admitting and the reading environment are each read by name.
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn attribute_reads_mixed_and_inherited_attributes_by_name() {
        const P: u8 = 5;
        const Q: u8 = 6;
        let field = |name, value_type| FieldDeclaration::new(name, value_type, Presence::Required);
        let environment = |own: [(&'static str, ValueType); 3], supertypes: [u8; 2]| {
            env(
                [],
                [
                    ObjectTypeDeclaration::new(
                        object_type(A),
                        "A",
                        own.into_iter().map(|(name, ty)| field(name, ty)).collect(),
                    )
                    .with_supertypes(supertypes.into_iter().map(object_type).collect()),
                    ObjectTypeDeclaration::new(
                        object_type(P),
                        "P",
                        vec![field("p", ValueType::Integer)],
                    ),
                    ObjectTypeDeclaration::new(
                        object_type(Q),
                        "Q",
                        vec![field("q", ValueType::Integer)],
                    ),
                ],
            )
            .expect("an object type with two supertypes admits")
        };
        let admitting = environment(
            [
                ("b", ValueType::Integer),
                ("a", ValueType::Boolean),
                ("c", ValueType::Integer),
            ],
            [P, Q],
        );
        let reading = environment(
            [
                ("c", ValueType::Integer),
                ("a", ValueType::Boolean),
                ("b", ValueType::Integer),
            ],
            [Q, P],
        );
        let owner = reference(A, "o");
        let closure = build(
            &admitting,
            [(
                owner.clone(),
                vec![
                    ("a", FieldValue::Present(Value::Boolean(true))),
                    ("b", int(1)),
                    ("c", int(3)),
                    ("p", int(4)),
                    ("q", int(5)),
                ],
            )],
            &[],
        )
        .expect("one object closes");
        let read = |owner_type, name| {
            closure
                .attribute(
                    &reading,
                    &owner,
                    &FieldRef::new(object_type(owner_type), name),
                )
                .map(held)
        };
        let (one, three, four, five) = (integer(1), integer(3), integer(4), integer(5));
        assert_eq!(read(A, "b"), Some(Some(&one)));
        assert_eq!(read(A, "c"), Some(Some(&three)));
        assert_eq!(read(P, "p"), Some(Some(&four)));
        assert_eq!(read(Q, "q"), Some(Some(&five)));
        assert!(matches!(
            closure.attribute(&reading, &owner, &FieldRef::new(object_type(A), "a")),
            Some(FieldValue::Present(Value::Boolean(true)))
        ));
    }

    /// TC-904 row 10: `object` and `iter` expose each object's `(name,
    /// slot)` pairs in the admitting slot order, an omitted optional
    /// attribute as `Absent`; `get` finds by name and misses an undeclared
    /// name.
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn objects_iterate_as_named_slots() {
        let types = ordered(["b", "a"]);
        let first = reference(A, "1");
        let second = reference(A, "2");
        let closure = build(
            &types,
            [
                (
                    second.clone(),
                    vec![("a", int(3)), ("b", int(4)), ("note", int(5))],
                ),
                (first.clone(), vec![("a", int(1)), ("b", int(2))]),
            ],
            &[],
        )
        .expect("two objects close");

        let listed: Vec<_> = closure
            .iter()
            .map(|(reference, attributes)| {
                let named: Vec<_> = attributes
                    .iter()
                    .map(|(name, slot)| (name, held(slot)))
                    .collect();
                (reference.clone(), named)
            })
            .collect();
        let (one, two, three, four, five) =
            (integer(1), integer(2), integer(3), integer(4), integer(5));
        assert_eq!(
            listed,
            vec![
                (
                    first.clone(),
                    vec![("b", Some(&two)), ("a", Some(&one)), ("note", None)]
                ),
                (
                    second.clone(),
                    vec![
                        ("b", Some(&four)),
                        ("a", Some(&three)),
                        ("note", Some(&five))
                    ]
                ),
            ]
        );
        let first_attributes = closure.object(&first).expect("admitted object");
        assert!(matches!(
            first_attributes.get("note"),
            Some(FieldValue::Absent)
        ));

        let attributes = closure.object(&second).expect("admitted object");
        assert_eq!(attributes.get("note").map(held), Some(Some(&integer(5))));
        assert!(attributes.get("missing").is_none());
        assert!(closure.object(&reference(A, "none")).is_none());
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "a test fixture needs a NodeKey; production code mints none"
    )]
    fn node_key(byte: u8) -> filament_exact::NodeKey {
        crate::test_identity::node(u64::from(byte))
    }

    /// A union value over `shape`, each payload value moved into its deferred
    /// expression.
    fn union_of(shape: &[ValueType], payload: Vec<Value>) -> Value {
        use filament_exact::{Deferred, UnionMember};
        let member = UnionMember::construct(node_key(7), "m".into(), &bounds(), &storage(1 << 30))
            .expect("fixture union member");
        let payload: Vec<Deferred<'_>> = payload
            .into_iter()
            .map(|value| -> Deferred<'_> { Box::new(move |_| Outcome::Completed(value)) })
            .collect();
        completed(filament_exact::evaluate_union(
            shape,
            member,
            payload,
            &bounds(),
            &storage(1 << 30),
        ))
    }

    /// A union value's payload is traversed like a composite's slots: a
    /// reference inside it must name a closed object, and a nested union is
    /// walked too.
    #[trace("TC-904", "FR-106-AC-11")]
    #[test]
    fn union_payload_references_are_closed_over() {
        let types = types();
        let present_ref = reference(A, "present");
        let missing = reference(B, "missing");
        let closure = build(&types, [object(&present_ref)], &[]).expect("one object closes");
        let slots = |value| vec![FieldValue::Present(value)];
        let owner = reference(A, "owner");
        let tolerated = BTreeSet::new();
        let inner_shape = [ValueType::Reference(object_type(B))];
        let outer_shape = [ValueType::Composite(node_key(7))];

        let closed = union_of(
            &[ValueType::Integer, ValueType::Reference(object_type(A))],
            vec![
                Value::Integer(1_i64.into()),
                Value::Reference(present_ref.clone()),
            ],
        );
        assert_eq!(
            check_closed_in(&closure, &owner, &slots(closed), &tolerated),
            Ok(())
        );

        let nested = union_of(
            &outer_shape,
            vec![union_of(
                &inner_shape,
                vec![Value::Reference(missing.clone())],
            )],
        );
        assert_eq!(
            check_closed_in(&closure, &owner, &slots(nested), &tolerated),
            Err(ObjectClosureRefusal {
                object: owner.clone(),
                cause: ObjectClosureCause::DanglingReference(missing.clone()),
            })
        );

        let tolerating: BTreeSet<&ObjectReference> = [&missing].into_iter().collect();
        let dangling = union_of(&inner_shape, vec![Value::Reference(missing.clone())]);
        assert_eq!(
            check_closed_in(&closure, &owner, &slots(dangling), &tolerating),
            Ok(())
        );
    }

    /// A dangling reference is refused through every carrier: an `Option`
    /// payload, a composite slot and a collection element.
    #[trace("TC-904", "FR-106-AC-11")]
    #[test]
    fn dangling_references_are_refused_through_option_collection_and_composite() {
        use filament_exact::{from_admitted_slots, CollectionKind, CollectionType, OptionValue};
        let types = types();
        let closure =
            build(&types, [object(&reference(A, "present"))], &[]).expect("one object closes");
        let missing = reference(B, "missing");
        let owner = reference(A, "owner");
        let ref_type = || ValueType::Reference(object_type(B));
        let held = || Value::Reference(missing.clone());
        let carrier = |kind: usize| match kind {
            0 => completed(OptionValue::construct(
                ref_type(),
                Some(held()),
                &bounds(),
                &storage(1 << 30),
            )),
            1 => completed(filament_exact::form(
                &CollectionType::new(CollectionKind::Sequence, ref_type(), None),
                vec![held()],
                &bounds(),
                &storage(1 << 30),
            )),
            _ => completed(from_admitted_slots(
                node_key(5),
                vec![FieldValue::Present(held())].into_boxed_slice(),
                &bounds(),
                &storage(1 << 30),
            )),
        };
        for kind in 0..3 {
            assert_eq!(
                check_closed_in(
                    &closure,
                    &owner,
                    &[FieldValue::Present(carrier(kind))],
                    &BTreeSet::new()
                ),
                Err(ObjectClosureRefusal {
                    object: owner.clone(),
                    cause: ObjectClosureCause::DanglingReference(missing.clone()),
                })
            );
            let tolerated: BTreeSet<&ObjectReference> = [&missing].into_iter().collect();
            assert_eq!(
                check_closed_in(
                    &closure,
                    &owner,
                    &[FieldValue::Present(carrier(kind))],
                    &tolerated
                ),
                Ok(())
            );
        }
    }
}
