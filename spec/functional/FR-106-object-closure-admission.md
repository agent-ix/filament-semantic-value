---
id: FR-106
title: "The object closure refuses a duplicate identity triple, a non-model object type and a dangling reference"
type: FR
relationships: []
---
# FR-106: The object closure refuses a duplicate identity triple, a non-model object type and a dangling reference

## Description

`filament-semantic-value` SHALL provide an `ObjectClosure` that admits objects over the kernel `ObjectReference`, checked against a `TypeEnvironment`. It SHALL refuse a second object with an admitted identity triple, refuse an object whose type is not a model object type of the environment, refuse an ambiguous `find`, and refuse a present reference, at any depth through Option payloads, composite slots, collection elements and union payloads, that names no closure object and is not a tolerated target. It SHALL record each admitted object type's attribute names in its slot order, find a slot by attribute name, and iterate every admitted object with its named slots. Admitting a snapshot and an invocation, which builds the closure, keeps the id `FR-106` in `agent-ix/filament-spec-language`.

## Use case

A caller admits a snapshot of objects. Two objects with one identity triple, or an object of an unknown type, stop the admission with a cause that names the fault, and a lookup by universe and key never picks one of two objects of different types.

## Behavior

1. **Admission.** The closure refuses a duplicate identity triple (universe, object type, object identity) with `DuplicateObject`, and an object whose type is not a model object type with `UnknownObjectType`.
2. **Find.** `find` by universe and object key returns the one admitted object that matches, and returns none when two admitted objects share that universe and key under different object types.
3. **Dangling references.** Every present reference reached through `Option` payloads, composite slots, collection elements and union payloads, at any depth, SHALL name an object of the closure or a tolerated target; otherwise admission refuses with `DanglingReference`, naming that reference.
4. **Named slots.** The closure records each admitted object type's attribute names in the admitting environment's slot order. `attribute` resolves a field under the reader's environment to its attribute name and returns the slot of that name, so a reader whose environment orders the attributes differently gets each attribute's own slot. `object` returns one object's `(name, slot)` pairs and `iter` every admitted object with its pairs, in reference order.
5. **Complete values.** An unavailable sequence occurrence carries an observed position and no value (FSpec FR-144). It is not an admitted attribute value of this complete object closure, directly or inside a collection. The existing attribute type admission SHALL refuse it with `Attribute(TypeMismatch)`, naming the attribute. An unavailable marker SHALL NOT establish reference closure or the representation identity of complete attribute slots. This representation comparison is not the language's value equality.
6. **Bounds.** `new` SHALL take the caller's `Bounds` and `StorageBudget`, poll cancellation once per input row and traversal step, and reserve growth from the storage budget before it is made. A cancellation is the recorded `Stop::Cancelled`; an allocator denial or unrepresentable size is the kernel `Stop::Physical` and stays distinct from semantic refusal. There is one entry point and one admission and reference-closure implementation.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-106-AC-10 | The object closure refuses a second object whose identity triple (universe, object type, object identity) is already admitted with `DuplicateObject`, naming that triple, and refuses an object whose type is not a model object type of the type environment with `UnknownObjectType`. `find` by universe and object key returns the one admitted object that matches, and returns none when two admitted objects share that universe and key under different object types. | Test (TC-904) |
| FR-106-AC-11 | A present reference inside an `Option` payload, a composite slot, a collection element or a union payload, nested to any depth including a union inside a union, that names no closure object and is not in the tolerated set is refused with `DanglingReference` naming that reference. A reference in the tolerated set is accepted, and a reference to a closure object is accepted. | Test (TC-904) |
| FR-106-AC-12 | `attribute` returns the slot whose attribute name, as the admitting environment declared it, is the name of the attribute the reader's environment resolves the field to, whatever position either environment gives it: for attributes of any types, any number of them, and attributes inherited from supertypes listed in a different order. A field whose resolved name the admitting environment did not declare for the object's type, or an object the closure does not hold, reads none. Two closures holding the same slot values under differently ordered attribute names are unequal. `object` and `iter` list each admitted object's `(name, slot)` pairs in the admitting slot order, an omitted optional attribute as `Absent`, and `iter` lists the objects in reference order. | Test (TC-904) |
| FR-106-AC-13 | A `Map` value belongs to the closure walk: a present reference inside a `Map` key or a `Map` value, at any depth, is closed over as a reference in a collection element is. One that names no closure object and is not in the tolerated set is refused with `DanglingReference` naming that reference; a tolerated reference and a reference to a closure object are accepted. The first nested reference in walk order, which a refusal names, visits the entries of a `Map` in FSpec `FR-144` canonical key order (mathematical for numeric keys), as filament-exact `FR-410` (B3) orders them, never in input order, and within an entry walks the key before the value. FSL source `Map` keys are always scalar (FSpec `FR-144`), so from FSL only values carry references; a key reference arises only from a value built outside FSL and is still closed over. | Test (TC-904) |
| FR-106-AC-14 | Two `Map` values of one `MapType` are equal exactly when they hold equal entries whatever their order, per FSpec `FR-149` for `Map` and filament-exact `FR-410` (B4, AC-5), so two objects differing only in `Map` entry order are equal in the closure. A float key is compared by `numericEqual`, so `{-0.0: 1}` equals `{+0.0: 1}`. | Test (TC-904) |
| FR-106-AC-15 | An `Integer` attribute supplied an unavailable marker, and a `Sequence<Integer>` attribute supplied a sequence containing one, are refused with `Attribute(TypeMismatch)` at that attribute; a fully available sequence is admitted. The reference-closure walk given an unavailable marker returns a typed attribute refusal, and comparison of complete slot representations never establishes identity from an unavailable marker, including one nested in a sequence or paired with another unavailable marker. Available equal slot representations retain their identity. | Test |
| FR-106-AC-16 | A pre-cancelled handle and a handle tripped from a caller callback stop closure admission with the recorded cause; a denied reservation returns `Stop::Physical`; ordinary closure contents, named slot and object iteration, and the field-name, type, duplicate-object, unknown-type, dangling-reference and canonical map-key first-refusal semantics are unchanged. | Test |
| FR-106-AC-17 | Denying or cancelling at a selected construction, iterator-advance, traversal, comparison, storage-growth or refusal-copy request returns that exact caller error, performs none of the declined action, requests no later action and retains the caller's already consumed prefix. A sentinel iterator is not advanced after denied permission; declined growth makes no allocation or copy. A stricter existing caller ceiling wins without a new allowance. Native allocation and capacity errors retain their typed request and never become a semantic type mismatch. | Test |
| FR-106-AC-18 | The ordered-index searches, the union-member lookup, composite-conformance and ancestry searches, and supplied-value admission that uses them read their tables by checked access: an instantiation in a caller's `no_std` object carries no bounds-check panic reference from those reads. An absent row reads as not found through the lookup's existing typed answer. | Inspection |

## Status

Implemented.

## Dependencies

- None. The caller's behaviour under the same id lives in `agent-ix/filament-spec-language`.
