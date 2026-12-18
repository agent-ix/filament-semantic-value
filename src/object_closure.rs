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

use alloc::boxed::Box;
#[cfg(test)]
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use ix_trace_rs::implements;

pub(crate) mod funding;
use crate::native_funding::{FundingFailure, NativeFunding};
pub use funding::{ObjectClosureFundingRefusal, ObjectClosureRequest};

use crate::declaration::{
    fill_slots_with_funding, CheckedAccounting, CheckedExactError, CheckedValueError, Component,
    ConstructionCause, ConstructionRefusal, FieldRef, OrderedIndex, SlotFundingRefusal,
    TypeEnvironment,
};
use crate::relationship_extent::{ManifestOutcome, PopulationStateView, Resolution};
use filament_exact::accounting_v2::{Cursor, EventDescriptor, EventKind};
use filament_exact::{
    EffectiveId, EqualityV2Error, FieldValue, ObjectReference, UniverseId, Value,
};

/// Why an object closure does not close.
///
/// The default stores references in boxes to keep legacy refusal size small.
/// Caller-funded admission stores them inline so returning a refusal needs
/// no additional infallible heap allocation.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("object closure refused at {object:?}: {cause:?}")]
pub struct ObjectClosureRefusal<R = Box<ObjectReference>> {
    /// The object where the refusal originates.
    pub object: R,
    /// The typed cause.
    pub cause: ObjectClosureCause<R>,
}

/// The typed cause of an [`ObjectClosureRefusal`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObjectClosureCause<R = Box<ObjectReference>> {
    /// Two objects share one identity triple.
    DuplicateObject,
    /// The object type is not a model object type of the environment.
    UnknownObjectType,
    /// An attribute does not match its declaration.
    Attribute(ConstructionRefusal),
    /// A contained reference names no object of the closure.
    DanglingReference(R),
}

impl ObjectClosureRefusal<ObjectReference> {
    #[implements("FR-106-AC-16")]
    fn into_boxed(self) -> ObjectClosureRefusal {
        let cause = match self.cause {
            ObjectClosureCause::DuplicateObject => ObjectClosureCause::DuplicateObject,
            ObjectClosureCause::UnknownObjectType => ObjectClosureCause::UnknownObjectType,
            ObjectClosureCause::Attribute(refusal) => ObjectClosureCause::Attribute(refusal),
            ObjectClosureCause::DanglingReference(reference) => {
                ObjectClosureCause::DanglingReference(Box::new(reference))
            }
        };
        ObjectClosureRefusal {
            object: Box::new(self.object),
            cause,
        }
    }
}

/// A closed set of objects: every reference held by any attribute resolves
/// to an object of the closure.
#[derive(Clone, Debug, Default)]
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
    #[implements("FR-106-AC-10", "FR-106-AC-15", "FR-106-AC-16")]
    pub fn new<'n>(
        types: &TypeEnvironment,
        objects: impl IntoIterator<Item = (ObjectReference, Vec<(&'n str, FieldValue)>)>,
        tolerated_dangling: &[ObjectReference],
    ) -> Result<Self, ObjectClosureRefusal> {
        let mut permit = |_| Ok::<_, core::convert::Infallible>(());
        let funding = NativeFunding::legacy(&mut permit);
        match Self::admit_with_funding(types, objects, tolerated_dangling, &funding) {
            Ok(closure) => Ok(closure),
            Err(ObjectClosureFundingRefusal::Invalid(refusal)) => Err(refusal.into_boxed()),
            Err(ObjectClosureFundingRefusal::Caller(never)) => match never {},
            Err(
                ObjectClosureFundingRefusal::Allocation { request }
                | ObjectClosureFundingRefusal::Capacity { request },
            ) => {
                let layout = core::alloc::Layout::array::<u8>(request.amount())
                    .unwrap_or(core::alloc::Layout::new::<ObjectReference>());
                alloc::alloc::handle_alloc_error(layout)
            }
        }
    }

    /// Admit objects using the original caller's work, cancellation and storage context.
    ///
    /// `before` receives each logical work request and actual storage-byte growth
    /// immediately before the action. Zero work polls the caller after an
    /// indivisible helper. The closure keeps no allowance or cumulative counter.
    /// Every permitted construction uses the same algorithm as [`Self::new`].
    /// Exact scalar, map-membership, retained-type and canonical-key operations
    /// use the same callback through their shared funded owner APIs.
    /// Borrowed metadata comparisons, reference copies and the original
    /// carried-quantity rule use those same owning callbacks.
    ///
    /// # Errors
    ///
    /// Returns the callback's original error unchanged, the existing semantic
    /// refusal, or the native allocation/capacity request. No later action is
    /// requested after denial.
    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    pub fn new_with_funding<'n, E: core::error::Error>(
        types: &TypeEnvironment,
        objects: impl IntoIterator<Item = (ObjectReference, Vec<(&'n str, FieldValue)>)>,
        tolerated_dangling: &[ObjectReference],
        before: &mut impl FnMut(ObjectClosureRequest) -> Result<(), E>,
    ) -> Result<Self, ObjectClosureFundingRefusal<E>> {
        let funding = NativeFunding::new(before);
        Self::admit_with_funding(types, objects, tolerated_dangling, &funding)
    }

    #[implements("FR-106-AC-16", "FR-106-AC-17")]
    fn admit_with_funding<'n, E: core::error::Error>(
        types: &TypeEnvironment,
        objects: impl IntoIterator<Item = (ObjectReference, Vec<(&'n str, FieldValue)>)>,
        tolerated_dangling: &[ObjectReference],
        funding: &NativeFunding<'_, E>,
    ) -> Result<Self, ObjectClosureFundingRefusal<E>> {
        let mut admitted = OrderedIndex::default();
        let mut names = OrderedIndex::default();
        funding.work(1)?;
        let mut objects = objects.into_iter();
        loop {
            funding.work(1)?;
            let Some((reference, attributes)) = objects.next() else {
                break;
            };
            let Some(declared) = types.attributes_with_funding(reference.object_type(), funding)?
            else {
                return Err(ObjectClosureFundingRefusal::Invalid(
                    funding.refusal(&reference, ObjectClosureCause::UnknownObjectType)?,
                ));
            };
            let mut fields = Vec::new();
            funding.work(1)?;
            let mut attributes_iter = declared.iter();
            while let Some(attribute) = attributes_iter.next_with_funding(funding)? {
                funding.push_with_retention(
                    &mut fields,
                    attribute,
                    filament_exact::ValueRetention::Temporary,
                )?;
            }
            let slots = match fill_slots_with_funding(types, &fields, attributes, funding) {
                Ok(slots) => slots,
                Err(SlotFundingRefusal::Funding(error)) => return Err(error.into()),
                Err(SlotFundingRefusal::Invalid(refusal)) => {
                    return Err(ObjectClosureFundingRefusal::Invalid(
                        funding.refusal(&reference, ObjectClosureCause::Attribute(refusal))?,
                    ));
                }
            };
            if funding.get(&admitted, &reference)?.is_some() {
                return Err(ObjectClosureFundingRefusal::Invalid(
                    funding.refusal(&reference, ObjectClosureCause::DuplicateObject)?,
                ));
            }
            if funding.get(&names, reference.object_type())?.is_none() {
                let mut field_names = funding.vector(fields.len())?;
                funding.work(1)?;
                let mut fields = fields.into_iter();
                loop {
                    funding.work(1)?;
                    let Some(attribute) = fields.next() else {
                        break;
                    };
                    let name = funding.text(attribute.field().name())?;
                    funding.push(&mut field_names, name)?;
                }
                funding.insert(
                    &mut names,
                    funding.effective(reference.object_type())?,
                    field_names,
                )?;
            }
            funding.insert(&mut admitted, reference, slots)?;
        }
        let closure = Self {
            objects: admitted,
            names,
        };
        let mut tolerated = OrderedIndex::default();
        funding.work(1)?;
        let mut dangling = tolerated_dangling.iter();
        loop {
            funding.work(1)?;
            let Some(reference) = dangling.next() else {
                break;
            };
            funding.insert_with_retention(
                &mut tolerated,
                reference,
                (),
                filament_exact::ValueRetention::Temporary,
            )?;
        }
        {
            funding.work(1)?;
            let mut objects = closure.objects.iter();
            loop {
                funding.work(1)?;
                let Some((owner, slots)) = objects.next() else {
                    break;
                };
                closure.check_closed_with_funding(owner, slots, &tolerated, funding)?;
            }
        }
        Ok(closure)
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

    #[cfg(test)]
    fn check_closed(
        &self,
        owner: &ObjectReference,
        slots: &[FieldValue],
        tolerated: &BTreeSet<&ObjectReference>,
    ) -> Result<(), ObjectClosureRefusal> {
        let mut permit = |_| Ok::<_, core::convert::Infallible>(());
        let funding = NativeFunding::new(&mut permit);
        let mut targets = OrderedIndex::default();
        for reference in tolerated {
            funding
                .insert(&mut targets, *reference, ())
                .unwrap_or_else(|_| unreachable!());
        }
        match self.check_closed_with_funding(owner, slots, &targets, &funding) {
            Ok(()) => Ok(()),
            Err(ObjectClosureFundingRefusal::Invalid(refusal)) => Err(refusal.into_boxed()),
            Err(_) => unreachable!("unrestricted test traversal must fit"),
        }
    }

    #[implements(
        "FR-106-AC-11",
        "FR-106-AC-13",
        "FR-106-AC-15",
        "FR-106-AC-16",
        "FR-106-AC-17"
    )]
    fn check_closed_with_funding<E: core::error::Error>(
        &self,
        owner: &ObjectReference,
        slots: &[FieldValue],
        tolerated: &OrderedIndex<&ObjectReference, ()>,
        funding: &NativeFunding<'_, E>,
    ) -> Result<(), ObjectClosureFundingRefusal<E>> {
        let mut pending = Vec::new();
        queue_present(&mut pending, slots, funding)?;
        loop {
            funding.work(1)?;
            let Some(value) = pending.pop() else {
                return Ok(());
            };
            match value {
                Value::UnavailableSequenceOccurrence => {
                    return Err(ObjectClosureFundingRefusal::Invalid(funding.refusal(
                        owner,
                        ObjectClosureCause::Attribute(ConstructionRefusal {
                            component: Component::Value,
                            cause: ConstructionCause::TypeMismatch,
                        }),
                    )?));
                }
                Value::Reference(reference) => {
                    if funding.get(&self.objects, reference)?.is_none()
                        && funding.get(tolerated, &reference)?.is_none()
                    {
                        return Err(ObjectClosureFundingRefusal::Invalid(
                            funding.dangling(owner, reference)?,
                        ));
                    }
                }
                Value::Option(option) => {
                    funding.work(1)?;
                    if let Some(payload) = option.payload() {
                        funding.push_with_retention(
                            &mut pending,
                            payload,
                            filament_exact::ValueRetention::Temporary,
                        )?;
                    }
                }
                Value::Composite(composite) => {
                    queue_present(&mut pending, composite.slots(), funding)?
                }
                Value::Collection(collection) => {
                    queue_closure_values(&mut pending, collection.elements(), funding)?
                }
                Value::Union(union) => {
                    queue_closure_values(&mut pending, union.payload(), funding)?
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
                    let mut entries = funding.vector(map.entries().len())?;
                    funding.work(1)?;
                    let mut original = map.entries().iter();
                    loop {
                        funding.work(1)?;
                        let Some(entry) = original.next() else { break };
                        funding.push_with_retention(
                            &mut entries,
                            entry,
                            filament_exact::ValueRetention::Temporary,
                        )?;
                    }
                    sort_map_entries(&mut entries, funding)?;
                    funding.work(1)?;
                    let mut ordered = entries.into_iter().rev();
                    loop {
                        funding.work(1)?;
                        let Some((key, value)) = ordered.next() else {
                            break;
                        };
                        funding.push_with_retention(
                            &mut pending,
                            value,
                            filament_exact::ValueRetention::Temporary,
                        )?;
                        funding.push_with_retention(
                            &mut pending,
                            key,
                            filament_exact::ValueRetention::Temporary,
                        )?;
                    }
                }
            }
        }
    }
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn queue_present<'a, E>(
    pending: &mut Vec<&'a Value>,
    slots: &'a [FieldValue],
    funding: &NativeFunding<'_, E>,
) -> Result<(), FundingFailure<E>> {
    funding.work(1)?;
    let mut slots = slots.iter();
    loop {
        funding.work(1)?;
        let Some(slot) = slots.next() else { break };
        if let FieldValue::Present(value) = slot {
            funding.push_with_retention(
                pending,
                value,
                filament_exact::ValueRetention::Temporary,
            )?;
        }
    }
    Ok(())
}

#[implements("FR-106-AC-16", "FR-106-AC-17")]
fn queue_closure_values<'a, E>(
    pending: &mut Vec<&'a Value>,
    values: &'a [Value],
    funding: &NativeFunding<'_, E>,
) -> Result<(), FundingFailure<E>> {
    funding.work(1)?;
    let mut values = values.iter();
    loop {
        funding.work(1)?;
        let Some(value) = values.next() else { break };
        funding.push_with_retention(pending, value, filament_exact::ValueRetention::Temporary)?;
    }
    Ok(())
}

/// Stable merge order, with fallible permission before each comparison and move.
#[implements("FR-106-AC-13", "FR-106-AC-16", "FR-106-AC-17")]
fn sort_map_entries<E>(
    entries: &mut [&(Value, Value)],
    funding: &NativeFunding<'_, E>,
) -> Result<(), FundingFailure<E>> {
    if entries.len() < 2 {
        return Ok(());
    }
    let mut scratch = funding.vector(entries.len())?;
    funding.work(1)?;
    let mut original = entries.iter();
    loop {
        funding.work(1)?;
        let Some(entry) = original.next() else { break };
        funding.push_with_retention(
            &mut scratch,
            *entry,
            filament_exact::ValueRetention::Temporary,
        )?;
    }
    let mut width = 1;
    while width < entries.len() {
        let mut start = 0;
        while start < entries.len() {
            let middle = start.saturating_add(width).min(entries.len());
            let end = middle.saturating_add(width).min(entries.len());
            let (mut left, mut right) = (start, middle);
            funding.work(1)?;
            let mut outputs = scratch[start..end].iter_mut();
            loop {
                funding.work(1)?;
                let Some(output) = outputs.next() else { break };
                let take_left = if right == end {
                    true
                } else if left == middle {
                    false
                } else {
                    funding.work(1)?;
                    funding
                        .compare_keys(&entries[left].0, &entries[right].0)?
                        .unwrap_or(core::cmp::Ordering::Equal)
                        .is_le()
                };
                funding.work(1)?;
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
        funding.work(1)?;
        let mut moves = entries.iter_mut().zip(&scratch);
        loop {
            funding.work(1)?;
            let Some((output, entry)) = moves.next() else {
                break;
            };
            *output = *entry;
        }
        width = width.saturating_mul(2);
    }
    Ok(())
}

impl ObjectClosure {
    /// Compare complete closure representations, including the original
    /// attribute order and the kernel's equality relation for maps.
    ///
    /// A stopped comparison returns the original accounting or native failure.
    #[implements("FR-106-AC-12", "FR-106-AC-14", "FR-106-AC-15")]
    pub fn same_representation(
        &self,
        other: &Self,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(u64) -> EventDescriptor,
    ) -> Result<bool, CheckedValueError<core::convert::Infallible>> {
        self.same_representation_with_funding(other, cursor, describe, &mut |_| Ok(()))
    }

    /// Compare closure representations using the caller's original account
    /// and native storage policy.
    ///
    /// # Errors
    /// Preserves the original caller denial or Exact failure.
    #[implements("FR-106-AC-12", "FR-106-AC-14", "FR-106-AC-15")]
    pub fn same_representation_with_funding<E>(
        &self,
        other: &Self,
        cursor: &mut Cursor<'_>,
        describe: &dyn Fn(u64) -> EventDescriptor,
        before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, CheckedValueError<E>> {
        let accounting = CheckedAccounting::new(cursor, describe, before);
        let same = self.same_representation_walk(other, &accounting)?;
        accounting.grant(EventKind::ResultRetention, 0, 1, Vec::new())?;
        Ok(same)
    }

    /// The pair walk of the comparison, with no result retention: the owner
    /// retains its one answer after the walk.
    fn same_representation_walk<E>(
        &self,
        other: &Self,
        accounting: &CheckedAccounting<'_, '_, E>,
    ) -> Result<bool, CheckedValueError<E>> {
        let names_equal = self.names.same_with_comparison(
            &other.names,
            &mut || visit_pair(accounting),
            &mut |a, b| {
                accounting.native(|funding| funding.compare(a, b).map(core::cmp::Ordering::is_eq))
            },
            &mut |a, b| {
                if a.len() != b.len() {
                    return Ok(false);
                }
                for (a, b) in a.iter().zip(b) {
                    visit_pair(accounting)?;
                    if !accounting
                        .native(|funding| funding.compare(a, b).map(core::cmp::Ordering::is_eq))?
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            },
        )?;
        if !names_equal {
            return Ok(false);
        }
        self.objects.same_with_comparison(
            &other.objects,
            &mut || visit_pair(accounting),
            &mut |a, b| {
                accounting.native(|funding| funding.compare(a, b).map(core::cmp::Ordering::is_eq))
            },
            &mut |a, b| same_slots(a, b, accounting),
        )
    }
}

fn visit_pair<E>(accounting: &CheckedAccounting<'_, '_, E>) -> Result<(), CheckedValueError<E>> {
    accounting.grant(EventKind::CollectionVisit, 1, 0, Vec::new())
}

enum IdentityPair<'a> {
    Slot(&'a FieldValue, &'a FieldValue),
    Value(&'a Value, &'a Value),
}

fn queue_slots<'a, E>(
    pending: &mut Vec<IdentityPair<'a>>,
    left: &'a [FieldValue],
    right: &'a [FieldValue],
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<bool, CheckedValueError<E>> {
    if left.len() != right.len() {
        return Ok(false);
    }
    accounting.native(|funding| {
        for (a, b) in left.iter().zip(right) {
            funding.push_with_retention(
                pending,
                IdentityPair::Slot(a, b),
                filament_exact::ValueRetention::Temporary,
            )?;
        }
        Ok(())
    })?;
    Ok(true)
}

fn queue_values<'a, E>(
    pending: &mut Vec<IdentityPair<'a>>,
    left: &'a [Value],
    right: &'a [Value],
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<bool, CheckedValueError<E>> {
    if left.len() != right.len() {
        return Ok(false);
    }
    accounting.native(|funding| {
        for (a, b) in left.iter().zip(right) {
            funding.push_with_retention(
                pending,
                IdentityPair::Value(a, b),
                filament_exact::ValueRetention::Temporary,
            )?;
        }
        Ok(())
    })?;
    Ok(true)
}

#[implements("FR-106-AC-12", "FR-106-AC-15")]
fn same_slots<E>(
    left: &[FieldValue],
    right: &[FieldValue],
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<bool, CheckedValueError<E>> {
    let mut pending = Vec::new();
    if !queue_slots(&mut pending, left, right, accounting)? {
        return Ok(false);
    }
    while let Some(pair) = pending.pop() {
        visit_pair(accounting)?;
        let equal = match pair {
            IdentityPair::Slot(a, b) => match (a, b) {
                (FieldValue::Absent, FieldValue::Absent) | (FieldValue::Null, FieldValue::Null) => {
                    true
                }
                (FieldValue::Present(a), FieldValue::Present(b)) => {
                    accounting.native(|funding| {
                        funding.push_with_retention(
                            &mut pending,
                            IdentityPair::Value(a, b),
                            filament_exact::ValueRetention::Temporary,
                        )
                    })?;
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
                (Value::String(a), Value::String(b)) => a == b,
                (Value::Uuid(a), Value::Uuid(b)) => a == b,
                (Value::Timestamp(a), Value::Timestamp(b)) => a == b,
                (Value::Enum(a), Value::Enum(b)) => a == b,
                (Value::Population(a), Value::Population(b)) => a == b,
                (Value::Option(a), Value::Option(b)) => {
                    a.payload_type() == b.payload_type()
                        && match (a.payload(), b.payload()) {
                            (None, None) => true,
                            (Some(a), Some(b)) => {
                                accounting.native(|funding| {
                                    funding.push_with_retention(
                                        &mut pending,
                                        IdentityPair::Value(a, b),
                                        filament_exact::ValueRetention::Temporary,
                                    )
                                })?;
                                true
                            }
                            (None, Some(_)) | (Some(_), None) => false,
                        }
                }
                (Value::Composite(a), Value::Composite(b)) => {
                    a.declaration() == b.declaration()
                        && queue_slots(&mut pending, a.slots(), b.slots(), accounting)?
                }
                (Value::Union(a), Value::Union(b)) => {
                    a.member() == b.member()
                        && queue_values(&mut pending, a.payload(), b.payload(), accounting)?
                }
                (Value::Collection(a), Value::Collection(b)) => {
                    a.collection_type() == b.collection_type()
                        && queue_values(&mut pending, a.elements(), b.elements(), accounting)?
                }
                (Value::Map(_), Value::Map(_)) => same_map_value(a, b, accounting)?,
                (Value::Reference(a), Value::Reference(b)) => a == b,
                (Value::ClockReference(a), Value::ClockReference(b)) => a == b,
                (Value::Bytes(a), Value::Bytes(b)) => a == b,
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

/// Compare maps with the kernel's order-independent relation.
#[implements("FR-106-AC-14")]
fn same_map_value<E>(
    left: &Value,
    right: &Value,
    accounting: &CheckedAccounting<'_, '_, E>,
) -> Result<bool, CheckedValueError<E>> {
    match accounting.provider(
        |cursor, before| {
            filament_exact::planned_equality_unretained_v2_with_funding(
                left,
                right,
                cursor,
                |ordinal| accounting.descriptor(ordinal),
                &mut |request| before(request),
            )
        },
        CheckedExactError::Equality,
    ) {
        Err(CheckedValueError::Exact {
            error:
                CheckedExactError::Equality(EqualityV2Error::Undefined(_) | EqualityV2Error::Refused(_)),
            ..
        }) => Ok(false),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::{self, GrantStop};
    use crate::declaration::{
        Component, ConstructionCause, FieldDeclaration, ObjectTypeDeclaration,
    };
    use alloc::vec;
    use filament_exact::accounting_v2::{AdmissionResult, Counter, GrantRequest};
    use filament_exact::{
        from_admitted_map, EffectiveId, FloatType, IeeeValue, IeeeWidth, LimitKind, MapType,
        ObjectId, Presence, Timestamp, Uuid, ValueType,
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

    #[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
    enum CallerStop {
        #[error("caller declined event {0}")]
        Event(usize),
        #[error("caller declined {0} bytes")]
        Bytes(usize),
        #[error("original caller cancellation: {0:?}")]
        Cancelled(filament_exact::CancelCause),
        #[error("original caller budget: {0:?}")]
        Budget(GrantStop),
    }

    fn grant_work(cursor: &mut Cursor<'_>, units: u64) -> Result<(), GrantStop> {
        let ordinal = cursor.pending().stream_ordinal;
        let mut event = crate::test_identity::construction_event(ordinal);
        event.kind = EventKind::CollectionVisit;
        let next = accounting::next_ordinal(cursor)?;
        accounting::grant(
            cursor,
            GrantRequest {
                event,
                next_pending: crate::test_identity::construction_event(next),
                work: units,
                results: 0,
                projection: 0,
                sizes: Vec::new(),
            },
        )
    }

    fn same_closure(left: &ObjectClosure, right: &ObjectClosure) -> bool {
        let mut account = crate::test_identity::construction_account(u64::MAX, u64::MAX);
        left.same_representation(
            right,
            &mut account.cursor(),
            &crate::test_identity::construction_event,
        )
        .unwrap()
    }

    fn same_slot_fixture(left: &[FieldValue], right: &[FieldValue]) -> bool {
        let mut account = crate::test_identity::construction_account(u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, core::convert::Infallible>(());
        same_slots(
            left,
            right,
            &CheckedAccounting::new(
                &mut cursor,
                &crate::test_identity::construction_event,
                &mut before,
            ),
        )
        .unwrap()
    }

    #[trace("FR-106-AC-16", "FR-106-AC-17")]
    #[test]
    fn funded_closure_preserves_named_slots_and_each_semantic_refusal() {
        let types = ordered(["a", "b"]);
        let owner = reference(A, "owner");
        let supplied = || vec![(owner.clone(), vec![("b", int(2)), ("a", int(1))])];
        let funded = ObjectClosure::new_with_funding(&types, supplied(), &[], &mut |_| {
            Ok::<_, CallerStop>(())
        })
        .expect("fully funded closure");
        assert!(same_closure(
            &funded,
            &ObjectClosure::new(&types, supplied(), &[]).unwrap()
        ));
        let (actual_owner, attributes) = funded.iter().next().unwrap();
        assert_eq!(actual_owner, &owner);
        let named: Vec<_> = attributes
            .iter()
            .map(|(name, slot)| (name, held(slot)))
            .collect();
        assert_eq!(
            named,
            vec![
                ("a", Some(1_i64.into())),
                ("b", Some(2_i64.into())),
                ("note", None)
            ]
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
            let refusal =
                ObjectClosure::new_with_funding(&types, objects.clone(), &[], &mut |_| {
                    Ok::<_, CallerStop>(())
                })
                .expect_err("malformed closure must refuse");
            let ObjectClosureFundingRefusal::Invalid(refusal) = refusal else {
                panic!("permitted resource requests must retain semantic refusal");
            };
            assert_eq!(refusal.cause, expected);
            assert_eq!(
                refusal.into_boxed(),
                ObjectClosure::new(&types, objects, &[]).unwrap_err()
            );
        }
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn funded_closure_denial_leaves_the_next_input_and_all_later_requests_untouched() {
        use core::cell::Cell;
        let types = types();
        let owner = reference(A, "owner");
        let mut permitted = Vec::new();
        ObjectClosure::new_with_funding(&types, [object(&owner)], &[], &mut |request| {
            permitted.push(request);
            Ok::<_, CallerStop>(())
        })
        .expect("control closure");
        assert!(permitted
            .iter()
            .any(|request| matches!(request, ObjectClosureRequest::Reserve { .. })));
        for denied_at in 0..permitted.len() {
            let next_calls = Cell::new(0);
            let mut input = [object(&owner)].into_iter();
            let objects = core::iter::from_fn(|| {
                next_calls.set(next_calls.get() + 1);
                input.next()
            });
            let mut requests = 0;
            let result = ObjectClosure::new_with_funding(&types, objects, &[], &mut |request| {
                assert_eq!(request, permitted[requests]);
                let this = requests;
                requests += 1;
                if this == denied_at {
                    Err(CallerStop::Event(this))
                } else {
                    Ok(())
                }
            });
            assert!(
                matches!(result, Err(ObjectClosureFundingRefusal::Caller(CallerStop::Event(index))) if index == denied_at)
            );
            assert_eq!(requests, denied_at + 1, "no request follows the denial");
            if denied_at < 2 {
                assert_eq!(
                    next_calls.get(),
                    0,
                    "input advancement requires its own permission"
                );
            }
        }
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn funded_closure_first_growth_denial_performs_no_allocation() {
        let types = types();
        let input = [object(&reference(A, "owner"))];
        let mut outcome = None;
        let measured = allocation_counter::measure(|| {
            outcome = Some(ObjectClosure::new_with_funding(
                &types,
                input,
                &[],
                &mut |request| match request {
                    ObjectClosureRequest::Work { .. }
                    | ObjectClosureRequest::InitializeInteger { .. }
                    | ObjectClosureRequest::InitializePayload { .. } => Ok(()),
                    ObjectClosureRequest::Reserve { bytes } => Err(CallerStop::Bytes(bytes)),
                },
            ));
        });
        assert_eq!(
            measured.count_total, 0,
            "declined growth must not reach the allocator"
        );
        assert!(
            matches!(outcome, Some(Err(ObjectClosureFundingRefusal::Caller(CallerStop::Bytes(bytes)))) if bytes > 0)
        );
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn funded_refusal_copy_denial_performs_no_allocation() {
        let types = types();
        let input = [object(&reference(UNDECLARED, "unknown"))];
        let mut outcome = None;
        let mut growths = 0;
        let measured = allocation_counter::measure(|| {
            outcome = Some(ObjectClosure::new_with_funding(
                &types,
                input,
                &[],
                &mut |request| match request {
                    ObjectClosureRequest::Work { .. }
                    | ObjectClosureRequest::InitializeInteger { .. }
                    | ObjectClosureRequest::InitializePayload { .. } => Ok(()),
                    ObjectClosureRequest::Reserve { bytes } => {
                        growths += 1;
                        Err(CallerStop::Bytes(bytes))
                    }
                },
            ));
        });
        assert_eq!(growths, 1, "refusal staging requests no later copy");
        assert_eq!(measured.count_total, 0);
        assert!(
            matches!(outcome, Some(Err(ObjectClosureFundingRefusal::Caller(CallerStop::Bytes(bytes)))) if bytes > 0)
        );
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn closure_storage_capacity_precedes_caller_permission() {
        let mut requests = 0;
        let mut before = |_| {
            requests += 1;
            Ok::<_, CallerStop>(())
        };
        let mut values: Vec<u64> = Vec::new();
        let outcome = NativeFunding::new(&mut before).reserve(&mut values, usize::MAX);
        assert!(
            matches!(outcome, Err(FundingFailure::Storage(crate::declaration::StorageFailure::Capacity(request)))
            if request.unit() == crate::declaration::StorageUnit::Bytes && request.amount() == usize::MAX)
        );
        assert_eq!(requests, 0);
        assert_eq!(values.capacity(), 0);
    }

    #[trace("FR-106-AC-11", "FR-106-AC-13", "FR-106-AC-16")]
    #[test]
    fn funded_map_closure_keeps_canonical_first_refusal_and_tolerated_targets() {
        let reference_type = ValueType::Reference(object_type(B));
        let types = map_field_types(ValueType::Integer, reference_type.clone());
        let owner = reference(A, "owner");
        let lower = reference(B, "lower");
        let upper = reference(B, "upper");
        let map = from_admitted_map(
            MapType::new(ValueType::Integer, reference_type, None).unwrap(),
            vec![
                (
                    Value::Integer(10_i64.into()),
                    Value::Reference(upper.clone()),
                ),
                (
                    Value::Integer(9_i64.into()),
                    Value::Reference(lower.clone()),
                ),
            ],
        )
        .unwrap();
        let owner_object = || (owner.clone(), vec![("x", FieldValue::Present(map.clone()))]);
        let stopped = ObjectClosure::new_with_funding(&types, [owner_object()], &[], &mut |_| {
            Ok::<_, CallerStop>(())
        });
        assert!(
            matches!(stopped, Err(ObjectClosureFundingRefusal::Invalid(ObjectClosureRefusal {
            object, cause: ObjectClosureCause::DanglingReference(target),
        })) if object == owner && target == lower)
        );
        let mut tolerated_requests = Vec::new();
        let tolerated = ObjectClosure::new_with_funding(
            &types,
            [owner_object()],
            &[lower.clone(), upper.clone()],
            &mut |request| {
                tolerated_requests.push(request);
                Ok::<_, CallerStop>(())
            },
        )
        .unwrap();
        assert!(
            tolerated_requests.iter().any(|request| matches!(
                request,
                ObjectClosureRequest::InitializePayload {
                    retention: filament_exact::ValueRetention::Temporary,
                    ..
                }
            )),
            "the tolerated lookup table is temporary"
        );
        assert_eq!(tolerated.iter().count(), 1);
        let closed = ObjectClosure::new_with_funding(
            &types,
            [owner_object(), object(&lower), object(&upper)],
            &[],
            &mut |_| Ok::<_, CallerStop>(()),
        )
        .unwrap();
        assert_eq!(closed.iter().count(), 3);
        assert!(closed.contains(&lower));
        assert!(closed.contains(&upper));
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn funded_closure_reuses_the_original_scope_prefix_and_stricter_ceiling() {
        use core::cell::Cell;
        let mut account = crate::test_identity::construction_account(3, 16);
        let mut caller = account.cursor();
        grant_work(&mut caller, 2).unwrap();
        let types = types();
        let next_calls = Cell::new(0);
        let mut input = [object(&reference(A, "owner"))].into_iter();
        let objects = core::iter::from_fn(|| {
            next_calls.set(next_calls.get() + 1);
            input.next()
        });
        let result = ObjectClosure::new_with_funding(&types, objects, &[], &mut |request| {
            if let ObjectClosureRequest::Work { units: amount } = request {
                grant_work(&mut caller, amount).map_err(CallerStop::Budget)?;
            }
            Ok(())
        });
        let Err(ObjectClosureFundingRefusal::Caller(CallerStop::Budget(GrantStop::Commit {
            result: AdmissionResult::Denied(failure),
            pending,
            paid,
        }))) = result
        else {
            panic!("the original shared ceiling must stop input advancement");
        };
        assert_eq!(failure.denied.counter, Counter::Work);
        assert_eq!(
            (
                failure.denied.limit,
                failure.denied.consumed,
                failure.denied.next
            ),
            (3, 3, 1)
        );
        assert_eq!(paid, caller.snapshot());
        assert_eq!(&pending, caller.pending());
        assert_eq!(next_calls.get(), 0);
    }

    #[trace("FR-106-AC-17")]
    #[test]
    fn funded_closure_preserves_pre_and_late_original_cancellation() {
        use filament_exact::{Cancel, CancelCause};
        let types = types();
        for before_start in [true, false] {
            let cancel = Cancel::new();
            let input = [object(&reference(A, "owner"))];
            if before_start {
                cancel.cancel(CancelCause::Requested);
            }
            let mut requests = 0;
            let mut cancelled_at = None;
            let result = ObjectClosure::new_with_funding(&types, input, &[], &mut |request| {
                requests += 1;
                let _ = cancel.poll();
                if let Some(cause) = cancel.cause() {
                    return Err(CallerStop::Cancelled(cause));
                }
                if matches!(request, ObjectClosureRequest::Reserve { .. }) {
                    cancelled_at = Some(requests);
                    cancel.cancel(CancelCause::Deadline);
                }
                Ok(())
            });
            let expected = if before_start {
                CancelCause::Requested
            } else {
                CancelCause::Deadline
            };
            assert!(
                matches!(result, Err(ObjectClosureFundingRefusal::Caller(CallerStop::Cancelled(cause))) if cause == expected)
            );
            assert_eq!(
                requests,
                cancelled_at.unwrap_or(0) + 1,
                "cancellation stops the very next action"
            );
        }
    }

    #[trace("FR-106-AC-13", "FR-106-AC-17")]
    #[test]
    fn map_ordering_denial_precedes_the_native_key_comparison() {
        let input = [
            (Value::Integer(10_i64.into()), Value::Boolean(false)),
            (Value::Integer(9_i64.into()), Value::Boolean(true)),
        ];
        let mut entries = [&input[0], &input[1]];
        let mut work = 0;
        let mut outcome = None;
        let measured = allocation_counter::measure(|| {
            let mut before = |request| {
                if matches!(request, ObjectClosureRequest::Work { .. }) {
                    work += 1;
                    if work == 3 {
                        return Err(CallerStop::Event(work));
                    }
                }
                Ok(())
            };
            outcome = Some(sort_map_entries(
                &mut entries,
                &NativeFunding::new(&mut before),
            ));
        });
        assert!(matches!(
            outcome,
            Some(Err(FundingFailure::Caller(CallerStop::Event(3))))
        ));
        assert_eq!(work, 3);
        assert_eq!(
            measured.count_total, 1,
            "only the admitted merge scratch grows; Exact comparison scratch must not be allocated"
        );
        assert!(core::ptr::eq(entries[0], &input[0]));
        assert!(core::ptr::eq(entries[1], &input[1]));
    }

    #[trace("FR-106-AC-13", "FR-106-AC-17")]
    #[test]
    fn map_key_bytes_keep_original_work_prefix_and_late_cancellation() {
        use filament_exact::{Cancel, CancelCause};
        let prefix = "x".repeat(256);
        let values = [
            (
                Value::String(alloc::format!("{prefix}b")),
                Value::Boolean(false),
            ),
            (
                Value::String(alloc::format!("{prefix}a")),
                Value::Boolean(true),
            ),
        ];
        for late_cancel in [false, true] {
            let mut account = crate::test_identity::construction_account(
                if late_cancel { 4096 } else { 64 },
                1024,
            );
            let mut caller = account.cursor();
            grant_work(&mut caller, 7).unwrap();
            let cancel = Cancel::new();
            let mut admitted = 0;
            let mut refused = false;
            let mut entries = [&values[0], &values[1]];
            let mut before = |request| {
                assert!(!refused, "no request may follow a declined key action");
                let _ = cancel.poll();
                if let Some(cause) = cancel.cause() {
                    refused = true;
                    return Err(CallerStop::Cancelled(cause));
                }
                if let ObjectClosureRequest::Work { units } = request {
                    if let Err(error) = grant_work(&mut caller, units) {
                        refused = true;
                        return Err(CallerStop::Budget(error));
                    }
                    admitted += units;
                    if late_cancel && admitted >= 24 {
                        cancel.cancel(CancelCause::Deadline);
                    }
                }
                Ok(())
            };
            let result = sort_map_entries(&mut entries, &NativeFunding::new(&mut before));
            if late_cancel {
                assert!(matches!(
                    result,
                    Err(FundingFailure::Caller(CallerStop::Cancelled(
                        CancelCause::Deadline
                    )))
                ));
            } else {
                let Err(FundingFailure::Caller(CallerStop::Budget(GrantStop::Commit {
                    result: AdmissionResult::Denied(failure),
                    paid,
                    pending,
                }))) = result
                else {
                    panic!("the native byte comparison must use the original finite allowance");
                };
                assert_eq!(failure.denied.counter, Counter::Work);
                assert_eq!(failure.denied.limit, 64);
                assert_eq!(paid, caller.snapshot());
                assert_eq!(&pending, caller.pending());
            }
            assert!(
                admitted >= 24,
                "the control must reach inside the native key bytes"
            );
            assert_eq!(
                caller.snapshot().consumed(LimitKind::WorkUnits),
                Some(7 + admitted)
            );
            assert!(core::ptr::eq(entries[0], &values[0]));
            assert!(core::ptr::eq(entries[1], &values[1]));
        }
    }

    #[trace("FR-106-AC-16", "FR-106-AC-17")]
    #[test]
    fn retained_type_links_use_the_original_scope_and_preserve_mismatch() {
        let mut expected = ValueType::Integer;
        let mut equal = ValueType::Integer;
        let mut wrong = ValueType::Boolean;
        for _ in 0..200 {
            expected = ValueType::option(expected);
            equal = ValueType::option(equal);
            wrong = ValueType::option(wrong);
        }
        let mut permit = |_| Ok::<_, CallerStop>(());
        let funding = NativeFunding::new(&mut permit);
        assert!(funding
            .same_type(&expected, &equal)
            .unwrap_or_else(|_| panic!("admitted type comparison")));
        assert!(!funding
            .same_type(&expected, &wrong)
            .unwrap_or_else(|_| panic!("admitted mismatch")));

        let mut account = crate::test_identity::construction_account(32, 1024);
        let mut caller = account.cursor();
        grant_work(&mut caller, 5).unwrap();
        let mut before = |request| {
            if let ObjectClosureRequest::Work { units } = request {
                grant_work(&mut caller, units).map_err(CallerStop::Budget)?;
            }
            Ok(())
        };
        let stopped = NativeFunding::new(&mut before).same_type(&expected, &equal);
        let Err(FundingFailure::Caller(CallerStop::Budget(GrantStop::Commit {
            result: AdmissionResult::Denied(failure),
            paid,
            pending,
        }))) = stopped
        else {
            panic!("nested type traversal must not restart or bypass the caller scope");
        };
        assert_eq!(failure.denied.limit, 32);
        assert_eq!(paid, caller.snapshot());
        assert_eq!(&pending, caller.pending());
        assert!(failure.denied.consumed > 5);
        assert!(failure.denied.consumed <= 32);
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
        TypeEnvironment::new([], [declare(A, "A"), declare(B, "B")])
            .expect("two object types admit")
    }

    fn reference(type_byte: u8, key: &str) -> ObjectReference {
        ObjectReference::new(
            crate::test_identity::universe(9),
            object_type(type_byte),
            ObjectId::new(key).expect("non-empty key"),
        )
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
        let value =
            filament_exact::from_admitted(ty.clone(), vec![Value::Integer(1_i64.into()), last]);
        assert!(ValueType::collection(ty).admits(&value));
        value
    }

    #[trace("FR-106-AC-15")]
    #[test]
    fn unavailable_values_do_not_establish_complete_object_closure() {
        let owner = reference(A, "owner");
        let refused_attribute = |value| {
            ObjectClosure::new(
                &types(),
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect_err("an unavailable observation is not an Integer value")
        };
        let expected = ObjectClosureRefusal {
            object: Box::new(owner.clone()),
            cause: ObjectClosureCause::Attribute(ConstructionRefusal {
                component: Component::Field("x".into()),
                cause: ConstructionCause::TypeMismatch,
            }),
        };
        assert_eq!(
            refused_attribute(Value::unavailable_sequence_occurrence()),
            expected,
        );
        let sequence_type = ValueType::collection(filament_exact::CollectionType::new(
            filament_exact::CollectionKind::Sequence,
            ValueType::Integer,
            None,
        ));
        let sequence_types = TypeEnvironment::new(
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
            ObjectClosure::new(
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
        let refused = available
            .check_closed(
                &owner,
                &[FieldValue::Present(Value::unavailable_sequence_occurrence())],
                &BTreeSet::new(),
            )
            .expect_err("the reference walk cannot prove closure from a missing value");
        assert_eq!(
            refused,
            ObjectClosureRefusal {
                object: Box::new(owner),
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
        assert!(!same_slot_fixture(&[unavailable()], &[unavailable()]));
        assert!(!same_slot_fixture(&[unavailable()], &[available()]));
        assert!(!same_slot_fixture(&[available()], &[unavailable()]));
        assert!(same_slot_fixture(&[available()], &[available()]));
        let sequence = |last| FieldValue::Present(observed_integer_sequence(last));
        assert!(!same_slot_fixture(
            &[sequence(Value::unavailable_sequence_occurrence())],
            &[sequence(Value::unavailable_sequence_occurrence())],
        ));
        assert!(same_slot_fixture(
            &[sequence(Value::Integer(2_i64.into()))],
            &[sequence(Value::Integer(2_i64.into()))],
        ));
    }

    /// A map-valued field environment with the supplied value type.
    fn map_field_types(key: ValueType, values: ValueType) -> TypeEnvironment {
        let map_type = ValueType::map(MapType::new(key, values, None).expect("leaf keys admit"));
        TypeEnvironment::new(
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
            ObjectClosure::new(&types(), [object(&a), object(&a)], &[]).unwrap_err(),
            ObjectClosureRefusal {
                object: Box::new(a),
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
            ObjectClosure::new(&types(), [object(&stray)], &[]).unwrap_err(),
            ObjectClosureRefusal {
                object: Box::new(stray),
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
        let single = ObjectClosure::new(&types(), [object(&a)], &[]).unwrap();
        assert_eq!(single.find(universe.clone(), "k"), Some(&a));

        let b = reference(B, "k");
        let both = ObjectClosure::new(&types(), [object(&a), object(&b)], &[]).unwrap();
        assert!(both.contains(&a) && both.contains(&b));
        assert_eq!(both.find(universe.clone(), "k"), None);
    }

    /// Native leaves are admitted as their own attribute kinds and do not
    /// contribute a dangling reference to closure traversal.
    #[trace("TC-910", "FR-111-AC-2", "FR-370-AC-1")]
    #[test]
    fn native_attributes_admit_and_wrong_kinds_refuse() {
        let native_type = object_type(4);
        let types = TypeEnvironment::new(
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
        let expected_timestamp = Timestamp::from_canonical_text("-1").expect("canonical timestamp");
        let uuid = Value::Uuid(expected_uuid);
        let timestamp = Value::Timestamp(expected_timestamp);
        let attributes = |u, t| vec![("u", FieldValue::Present(u)), ("t", FieldValue::Present(t))];
        let closure = ObjectClosure::new(
            &types,
            [(owner.clone(), attributes(uuid.clone(), timestamp.clone()))],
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
            (timestamp.clone(), timestamp.clone(), "u"),
            (uuid.clone(), uuid.clone(), "t"),
            (Value::Integer(1_i64.into()), timestamp.clone(), "u"),
            (uuid.clone(), Value::Integer(1_i64.into()), "t"),
        ] {
            assert_eq!(
                ObjectClosure::new(&types, [(owner.clone(), attributes(u, t))], &[])
                    .expect_err("wrong attribute kind must refuse"),
                ObjectClosureRefusal {
                    object: Box::new(owner.clone()),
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
        let types = TypeEnvironment::new(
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
        let closure = |bytes| {
            ObjectClosure::new(
                &types,
                [(
                    owner.clone(),
                    vec![("bytes", FieldValue::Present(Value::Bytes(bytes)))],
                )],
                &[],
            )
            .expect("native values close without referenced objects")
        };

        let bytes = vec![0, 0xff];
        let admitted = closure(bytes.clone());
        assert!(matches!(
            admitted.attribute(&types, &owner, &FieldRef::new(object_type(4), "bytes")),
            Some(FieldValue::Present(Value::Bytes(actual))) if actual == &bytes
        ));
        assert!(same_closure(&admitted, &closure(bytes.clone())));
        assert!(!same_closure(&closure(vec![0]), &closure(vec![1])));
    }

    #[cfg(feature = "json-object")]
    /// Provenance: QSL-2379, QSL-2242
    #[trace("TC-904", "FR-106-AC-12")]
    #[test]
    fn json_object_attributes_are_closed_and_compared_canonically() {
        let native_type = object_type(4);
        let types = TypeEnvironment::new(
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
                filament_exact::JsonObject::from_json_text(source).expect("valid JSON object"),
            )
        };
        let closure = |json| {
            ObjectClosure::new(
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
        assert!(same_closure(&admitted, &closure(json("{ \"a\" : 1 }"))));
        assert!(!same_closure(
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
        let map = from_admitted_map(
            MapType::new(
                ValueType::String,
                ValueType::Reference(object_type(B)),
                None,
            )
            .expect("leaf string keys admit"),
            vec![(
                Value::String("target".into()),
                Value::Reference(missing.clone()),
            )],
        )
        .expect("map entries admit");

        assert_eq!(
            ObjectClosure::new(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                &[],
            )
            .expect_err("the map contains a dangling reference"),
            ObjectClosureRefusal {
                object: Box::new(owner),
                cause: ObjectClosureCause::DanglingReference(Box::new(missing)),
            }
        );

        let key_types = map_field_types(ValueType::Reference(object_type(B)), ValueType::Integer);
        let missing_key = reference(B, "missing-key");
        let key_map = from_admitted_map(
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
        )
        .expect("reference-key map admits");
        let key_owner = reference(A, "key-owner");
        assert_eq!(
            ObjectClosure::new(
                &key_types,
                [(key_owner.clone(), vec![("x", FieldValue::Present(key_map))])],
                &[],
            )
            .expect_err("the map key is a dangling reference"),
            ObjectClosureRefusal {
                object: Box::new(key_owner),
                cause: ObjectClosureCause::DanglingReference(Box::new(missing_key)),
            }
        );
    }

    /// TC-904 row 14: the first dangling reference in walk order is in the
    /// canonical-first `Map` entry whatever order the entries were inserted,
    /// and within an entry a key's reference is named before its value's.
    #[trace("TC-904", "FR-106-AC-13")]
    #[test]
    fn a_map_is_walked_in_canonical_key_order_key_before_value() {
        let ref_type = ValueType::Reference(object_type(B));
        let types = map_field_types(ValueType::Integer, ref_type.clone());
        let owner = reference(A, "owner");
        let (r9, r10) = (reference(B, "r9"), reference(B, "r10"));
        let entry = |key: i64, target: &ObjectReference| {
            (Value::Integer(key.into()), Value::Reference(target.clone()))
        };
        for entries in [
            vec![entry(10, &r10), entry(9, &r9)],
            vec![entry(9, &r9), entry(10, &r10)],
        ] {
            let map = from_admitted_map(
                MapType::new(ValueType::Integer, ref_type.clone(), None).expect("leaf keys admit"),
                entries,
            )
            .expect("map entries admit");
            assert_eq!(
                ObjectClosure::new(
                    &types,
                    [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                    &[],
                )
                .expect_err("the map holds dangling references"),
                ObjectClosureRefusal {
                    object: Box::new(owner.clone()),
                    cause: ObjectClosureCause::DanglingReference(Box::new(r9.clone())),
                }
            );
        }

        let key_types = map_field_types(ref_type.clone(), ref_type.clone());
        let (rk, rv) = (reference(B, "rk"), reference(B, "rv"));
        let map = from_admitted_map(
            MapType::new(ref_type.clone(), ref_type, None).expect("reference keys are leaf keys"),
            vec![(Value::Reference(rk.clone()), Value::Reference(rv))],
        )
        .expect("map entries admit");
        assert_eq!(
            ObjectClosure::new(
                &key_types,
                [(owner.clone(), vec![("x", FieldValue::Present(map))])],
                &[],
            )
            .expect_err("the map holds dangling references"),
            ObjectClosureRefusal {
                object: Box::new(owner),
                cause: ObjectClosureCause::DanglingReference(Box::new(rk)),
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
        let map =
            |entries| from_admitted_map(map_type(), entries).expect("integer map entries admit");
        let first = map(vec![
            (Value::String("a".into()), Value::Integer(1_i64.into())),
            (Value::String("b".into()), Value::Integer(2_i64.into())),
        ]);
        let reversed = map(vec![
            (Value::String("b".into()), Value::Integer(2_i64.into())),
            (Value::String("a".into()), Value::Integer(1_i64.into())),
        ]);
        let closure = |value| {
            ObjectClosure::new(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(same_closure(&closure(first), &closure(reversed)));
    }

    /// The closure comparison retains its one answer once, however many map
    /// values it compares: each map pair is the unretained Exact walk, and the
    /// retention is the route's last event with W 0 and R 1.
    #[trace("TC-904", "FR-106-AC-14", "FR-106-AC-15")]
    #[test]
    fn closure_identity_retains_once_for_any_number_of_maps() {
        let types = map_field_types(ValueType::String, ValueType::Integer);
        let map_type = || {
            MapType::new(ValueType::String, ValueType::Integer, None)
                .expect("leaf string keys admit")
        };
        let map = |key: &str, value: i64| {
            from_admitted_map(
                map_type(),
                vec![(Value::String(key.into()), Value::Integer(value.into()))],
            )
            .expect("integer map entries admit")
        };
        // Three map-valued objects: a per-map retention would cost R = 3.
        let closure = || {
            ObjectClosure::new(
                &types,
                [
                    (
                        reference(A, "one"),
                        vec![("x", FieldValue::Present(map("a", 1)))],
                    ),
                    (
                        reference(A, "two"),
                        vec![("x", FieldValue::Present(map("b", 2)))],
                    ),
                    (
                        reference(A, "three"),
                        vec![("x", FieldValue::Present(map("c", 3)))],
                    ),
                ],
                &[],
            )
            .expect("map-valued objects close")
        };
        let (left, right) = (closure(), closure());
        let mut account = crate::test_identity::construction_account(u64::MAX, 1);
        let mut cursor = account.cursor();
        assert!(left
            .same_representation(
                &right,
                &mut cursor,
                &crate::test_identity::construction_event
            )
            .unwrap());
        let paid = cursor.snapshot();
        assert_eq!(paid.consumed(LimitKind::ResultUnits), Some(1));
        let events = cursor.pending().stream_ordinal;

        // With no result unit the walk is still paid and the answer is
        // refused at the retention, the one event after it.
        let mut account = crate::test_identity::construction_account(u64::MAX, 0);
        let mut cursor = account.cursor();
        let denied = left.same_representation(
            &right,
            &mut cursor,
            &crate::test_identity::construction_event,
        );
        let Err(CheckedValueError::Accounting(GrantStop::Commit {
            result: AdmissionResult::Denied(record),
            ..
        })) = denied
        else {
            panic!("the retention must be denied: {denied:?}");
        };
        assert_eq!(record.event.kind, EventKind::ResultRetention);
        assert_eq!(record.denied.counter, Counter::Results);
        assert_eq!(cursor.pending().stream_ordinal, events - 1);
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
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
            from_admitted_map(
                map_type(),
                vec![(
                    Value::Float(IeeeValue::binary64(bits)),
                    Value::Integer(1_i64.into()),
                )],
            )
            .expect("float map entries admit")
        };
        let closure = |value| {
            ObjectClosure::new(
                &types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(same_closure(
            &closure(map(0x8000_0000_0000_0000)),
            &closure(map(0x0000_0000_0000_0000)),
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
            from_admitted_map(
                MapType::new(key, ValueType::Integer, None).expect("leaf keys admit"),
                vec![],
            )
            .expect("empty map admits")
        };
        let closure = |types: &TypeEnvironment, value| {
            ObjectClosure::new(
                types,
                [(owner.clone(), vec![("x", FieldValue::Present(value))])],
                &[],
            )
            .expect("map-valued object closes")
        };

        assert!(!same_closure(
            &closure(&string_types, empty(ValueType::String)),
            &closure(&integer_types, empty(ValueType::Integer)),
        ));
    }

    /// Object type `A` declared with integer attributes in `order`, an
    /// optional `note` last.
    fn ordered(order: [&str; 2]) -> TypeEnvironment {
        let int = |name| FieldDeclaration::new(name, ValueType::Integer, Presence::Required);
        TypeEnvironment::new(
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
    fn held(slot: &FieldValue) -> Option<filament_exact::Integer> {
        match slot {
            FieldValue::Present(Value::Integer(integer)) => Some(integer.clone()),
            FieldValue::Present(_) | FieldValue::Absent | FieldValue::Null => None,
        }
    }

    fn integer(value: i64) -> Option<filament_exact::Integer> {
        Some(value.into())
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
        let closure = ObjectClosure::new(
            &admitting,
            [(owner.clone(), vec![("a", int(1)), ("b", int(2))])],
            &[],
        )
        .expect("one object closes");
        let field = |name| FieldRef::new(object_type(A), name);
        let read = |types: &TypeEnvironment, target: &ObjectReference, name| {
            closure.attribute(types, target, &field(name)).map(held)
        };
        assert_eq!(read(&reading, &owner, "a"), Some(integer(1)));
        assert_eq!(read(&reading, &owner, "b"), Some(integer(2)));

        let renamed = ordered(["a", "c"]);
        assert_eq!(read(&renamed, &owner, "c"), None);
        assert_eq!(read(&reading, &reference(A, "none"), "a"), None);

        // Equal slot vectors under reordered names are different objects:
        // `a = 2, b = 1` under `{a, b}` stores `[2, 1]`, as `closure` does.
        let swapped = ObjectClosure::new(
            &reading,
            [(owner.clone(), vec![("a", int(2)), ("b", int(1))])],
            &[],
        )
        .expect("one object closes");
        assert!(!same_closure(&closure, &swapped));
        let rebuilt = ObjectClosure::new(
            &admitting,
            [(owner.clone(), vec![("b", int(2)), ("a", int(1))])],
            &[],
        )
        .expect("one object closes");
        assert!(same_closure(&closure, &rebuilt));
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
            TypeEnvironment::new(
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
        let closure = ObjectClosure::new(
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
        assert_eq!(read(A, "b"), Some(integer(1)));
        assert_eq!(read(A, "c"), Some(integer(3)));
        assert_eq!(read(P, "p"), Some(integer(4)));
        assert_eq!(read(Q, "q"), Some(integer(5)));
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
        let closure = ObjectClosure::new(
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
        assert_eq!(
            listed,
            vec![
                (
                    first.clone(),
                    vec![("b", integer(2)), ("a", integer(1)), ("note", None)]
                ),
                (
                    second.clone(),
                    vec![("b", integer(4)), ("a", integer(3)), ("note", integer(5))]
                ),
            ]
        );
        let first_attributes = closure.object(&first).expect("admitted object");
        assert!(matches!(
            first_attributes.get("note"),
            Some(FieldValue::Absent)
        ));

        let attributes = closure.object(&second).expect("admitted object");
        assert_eq!(attributes.get("note").map(held), Some(integer(5)));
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

    /// A union value's payload is traversed like a composite's slots: a
    /// reference inside it must name a closed object, and a nested union is
    /// walked too.
    #[trace("TC-904", "FR-106-AC-11")]
    #[test]
    fn union_payload_references_are_closed_over() {
        use filament_exact::{UnionMember, UnionValue};
        let types = types();
        let present_ref = reference(A, "present");
        let missing = reference(B, "missing");
        let closure =
            ObjectClosure::new(&types, [object(&present_ref)], &[]).expect("one object closes");
        let member = UnionMember::from_admitted(node_key(7), "m").expect("fixture union member");
        let union = |payload| UnionValue::from_admitted(member.clone(), payload);
        let slots = |value| vec![FieldValue::Present(value)];
        let owner = reference(A, "owner");
        let tolerated = BTreeSet::new();

        let closed = union(vec![
            Value::Integer(1_i64.into()),
            Value::Reference(present_ref.clone()),
        ]);
        assert_eq!(
            closure.check_closed(&owner, &slots(closed), &tolerated),
            Ok(())
        );

        let nested = union(vec![union(vec![Value::Reference(missing.clone())])]);
        assert_eq!(
            closure.check_closed(&owner, &slots(nested), &tolerated),
            Err(ObjectClosureRefusal {
                object: Box::new(owner.clone()),
                cause: ObjectClosureCause::DanglingReference(Box::new(missing.clone())),
            })
        );

        let tolerating: BTreeSet<&ObjectReference> = [&missing].into_iter().collect();
        let dangling = union(vec![Value::Reference(missing.clone())]);
        assert_eq!(
            closure.check_closed(&owner, &slots(dangling), &tolerating),
            Ok(())
        );
    }

    /// A dangling reference is refused through every carrier: an `Option`
    /// payload, a composite slot and a collection element.
    #[trace("TC-904", "FR-106-AC-11")]
    #[test]
    fn dangling_references_are_refused_through_option_collection_and_composite() {
        use filament_exact::{
            from_admitted, from_admitted_slots, CollectionKind, CollectionType, OptionValue,
        };
        let types = types();
        let closure = ObjectClosure::new(&types, [object(&reference(A, "present"))], &[])
            .expect("one object closes");
        let missing = reference(B, "missing");
        let owner = reference(A, "owner");
        let held = Value::Reference(missing.clone());
        let ref_type = ValueType::Reference(object_type(B));
        let option = OptionValue::present(ref_type.clone(), held.clone()).expect("option");
        let collection = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ref_type, None),
            vec![held.clone()],
        );
        let composite = from_admitted_slots(
            node_key(5),
            vec![FieldValue::Present(held)].into_boxed_slice(),
        );
        for carrier in [option, collection, composite] {
            assert_eq!(
                closure.check_closed(
                    &owner,
                    &[FieldValue::Present(carrier.clone())],
                    &BTreeSet::new()
                ),
                Err(ObjectClosureRefusal {
                    object: Box::new(owner.clone()),
                    cause: ObjectClosureCause::DanglingReference(Box::new(missing.clone())),
                })
            );
            let tolerated: BTreeSet<&ObjectReference> = [&missing].into_iter().collect();
            assert_eq!(
                closure.check_closed(&owner, &[FieldValue::Present(carrier)], &tolerated),
                Ok(())
            );
        }
    }
}
