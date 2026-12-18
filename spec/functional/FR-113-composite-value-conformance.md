---
id: FR-113
title: "Admit composite values under declared composite supertypes"
type: FR
relationships:
  - target: ix://agent-ix/filament-specification/FR-208
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-359
    type: references
  - target: ix://agent-ix/filament-exact/FR-376
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-377
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-378
    type: depends_on
---
# FR-113: Admit composite values under declared composite supertypes

## Description

`filament-semantic-value` SHALL represent the direct supertype relation between
record and tuple declarations and SHALL admit a composite value under any of
its declared composite supertypes. The value retains its most-specific
declaration identity; subtype admission does not rewrite the value or change
composite equality. The same conformance applies at every depth at which a
slot names a composite type, and a composite equality operand is checked by
conformance.

## Behavior

1. A composite declaration MAY name zero or more direct composite supertypes by
   their producer-assigned `NodeKey`. Every named key SHALL identify another
   declaration admitted in the same `TypeEnvironment`.
2. Composite supertype graphs SHALL be acyclic. Admission SHALL reject a
   missing supertype and any cycle before returning a `TypeEnvironment`.
3. `TypeEnvironment::composite_conforms(sub, sup)` SHALL be reflexive for an
   identical key and SHALL otherwise succeed only when `sup` is in the
   admitted transitive supertype closure of `sub`.
4. `TypeEnvironment::admits(ValueType::Composite(sup), value)` SHALL accept a
   composite value declared as `sub` when `sub` conforms to `sup`. It SHALL
   continue to reject reverse and unrelated declarations. The accepted value
   retains `sub` as its declaration key, and equality conversion remains based
   on exact composite type identity.
5. FSV SHALL charge composite graph validation and ancestor-closure work
   against the environment's `work_units` ceiling.
6. FSV SHALL return the established typed limit failure whenever a composite
   ancestry walk or closure exceeds `ancestor_steps` or `work_units`.
7. FSV SHALL validate and close composite ancestry with an explicit worklist
   rather than native recursion.
8. `TypeEnvironment::admits` SHALL check the contents of a value against its
   declared type, not only the declared type of its container. The kernel's
   `ValueType::admits` compares an `Option` or collection value's recorded
   payload or element type with the declared one and never looks inside, so an
   `Option<P>` or `Sequence<P>` whose payload type is `P` is already admitted
   when it holds a nonconforming composite that a trusted constructor
   (`from_admitted`, `form`, `from_admitted_slots`) put there, and a replayed
   container is decoded then admitted. `admits` SHALL walk the value with an
   explicit worklist and require, for every `Option` payload and collection
   element reached, that the present value is admitted at
   the declared payload or element type, with a composite admitted by
   `composite_conforms` item 3. A conforming child keeps its own key. A union
   member payload follows the same rule once the shared semantic value carries
   a union value; a union admits a payload when any one declared member admits
   it, so a child conforming to two related members is admitted without
   choosing between them and keeps its own key.
9. The walk SHALL stop at a composite value. A composite's own members were
   admitted against its own declaration when it was built (item 12 and
   the constructors), and an effective member type of a descendant conforms to
   the ancestor's, so re-walking them at the ancestor's slot would test the
   wrong declaration. A record field or tuple position typed `P` is therefore
   admitted when `admits` is applied at that member's declared type, by the
   constructors and `TypeEnvironment::evaluate_record` and
   `TypeEnvironment::evaluate_tuple` (item 12).
   Every non-composite leaf in the walk SHALL be admitted by the exact kernel
   `ValueType::admits`, except `Reference<T>`, which is admitted by
   `conforms` on the reference's object type as today.
10. Admission SHALL NOT be covariant over type constructors. The container's
    own declared type and kind must match exactly: a collection value whose
    element type is a descendant `S` is not admitted as a collection of `P`,
    an `Option<S>` is not admitted as `Option<P>`, and a collection kind never
    converts to another. A child is admitted into the slot as a value, never
    by retyping the container. Admission never rewrites a value.
11. A value whose composite key does not conform to the declared key, at any
    depth reached by the walk, SHALL NOT be admitted. Conformance (item 3)
    is reflexive on an identical key, so an identical key conforms even when
    the environment does not admit it, and an unequal key the environment does
    not admit never conforms. `admits` returns `false` and carries no cause;
    the typed refusal belongs to the caller: record and tuple construction
    refuses the member with `ConstructionCause::TypeMismatch` naming the field
    or position, `TypeEnvironment::evaluate_record` and
    `TypeEnvironment::evaluate_tuple` stop with `DeferredResultNotAdmitted`,
    and `operand_value` returns
    `EqualityOperandSourceNotAdmitted`. Reverse, grandparent-to-child, sibling
    and unrelated composites are nonconforming.
12. `TypeEnvironment::evaluate_record` and `TypeEnvironment::evaluate_tuple`
    (not the kernel functions of the same name, which stay exact) SHALL admit each completed member
    value through `TypeEnvironment::admits` and not through the exact kernel
    `ValueType::admits`, so a conforming child member does not stop with
    `DeferredResultNotAdmitted`. A nonconforming member still stops with that
    checked-invariant cause. Runtime record, tuple and sealed-union evaluation
    SHALL use the caller's exclusive accounting cursor throughout deferred
    member evaluation. The construction owner SHALL preflight and commit one
    structural visit before consuming each supplied slot in declaration order,
    including explicit nulls, with no visit for an omitted field. After all
    members complete, the owner SHALL preflight the value-occurrence high-water
    limit and commit result retention for the composite's complete occurrence
    count before creating its retained value. This retention event SHALL add
    no work debit. The caller supplies checked loci and the fixed pending
    continuation of each grant. Denial or cancellation SHALL preserve its typed
    accounting record and shall expose no partially constructed value.
    Record name matching, declaration-plan construction, lookahead over
    omitted fields and absent-slot materialization SHALL observe the original
    cursor independently of logical slot grants. Observed cancellation
    precedes a later semantic input refusal or omitted-slot action.
    The separate type-environment admission, identity and native storage
    limits remain in force.
    Runtime member conformance SHALL admit each reached nested value and each
    reached type-link comparison, and each admitted descriptor query, through
    that same cursor. The slot visit already pays for the member's root
    occurrence; scheduling a child does not introduce a second visit. A
    runtime type identity comparison SHALL admit each reached type-link pair
    and each actual ordered-index key comparison before undertaking it. Native
    identity comparison and storage controls retain their independent purposes.
    An unselected or unreached child, a short-circuited comparison and an
    allocation or cancellation poll do not constitute additional logical work.
13. `operand_value` SHALL check a composite equality operand by conformance
    under the `TypeEnvironment` it is given, as it already checks a
    `Reference<T>` operand by kind: an operand whose source type is composite
    key `P` and whose value is a composite conforming to `P`, directly or
    through an `Option` payload or collection element, is admitted and keeps
    its own key. A nonconforming operand returns the established
    `EqualityOperandSourceNotAdmitted` cause. Equality conversion is
    unchanged: `admits_equality_conversion` between distinct composite keys
    stays unavailable, and whether two composites of different declarations
    are equal belongs to the kernel's composite equality. `CheckedEquality::evaluate`
    takes the `TypeEnvironment` that checked the equality and passes it to
    `operand_value`.
14. `admits` takes no `work_units` charge and reports no limit. It walks a
    value the caller already holds, once, in time linear in the value's
    occurrences, with an explicit worklist and no recursion, and the
    environment's ceiling bounds admission of declarations, not of supplied
    values. Charging the occurrences of a built or decoded value is the
    caller's, through the value-accounting charge it already makes at
    construction and replay; the answer stays a `bool`.
15. `admits` SHALL refuse a union value at a record or tuple composite slot,
    including a union value that carries that record's or tuple's key, at any
    depth. FSV declares no union shape in this requirement, so no declaration
    admits one.
16. `TypeEnvironment::composite_with_work` SHALL request one caller-owned work
    event immediately before each key comparison in its native lookup path.
17. `TypeEnvironment::conforms_with_work` SHALL request one caller-owned work
    event immediately before each key comparison in its native lookup path.
18. A caller-work callback error SHALL be returned unchanged and SHALL stop
    the lookup before the comparison for which work was refused.
19. A successful funded query SHALL preserve the result and comparison order
    of its native lookup, including union final-key resolution, reflexivity,
    and unknown-key behavior.
20. The funded queries SHALL charge work through the callback at the actual
    comparisons; they SHALL NOT estimate comparison counts or reproduce the
    lookup for the caller.
21. The existing `composite` and `conforms` convenience methods SHALL use the
    same lookup paths without a work callback.
22. Caller-funded query work SHALL be separate from the environment's
    admission `work_units` ceiling.
23. `TypeEnvironment::bounded_with_work` SHALL request caller permission with
    the exact charge immediately before each charge that passes the native
    cancellation and work-limit checks. On caller denial, the method returns
    the callback's typed error unchanged and leaves the environment budget
    unchanged; native limits, cancellation and declaration refusals retain
    their existing failures.
24. `ObjectTypeDeclaration::key_ref`, `TypeEnvironment::object_type_ref` and
    `TypeEnvironment::conforms_with_work_ref` SHALL let callers locate the
    original declaration and fund conformance using borrowed identities. The
    query invokes the caller before the first comparison and propagates its
    typed denial unchanged without cloning either key.
25. `TypeEnvironment::runtime_type_is_representable_with_work` SHALL determine whether
    `runtime_type` can resolve a type without constructing a replacement type,
    wrapper, descriptor or declaration key. It SHALL walk option, collection
    and map wrappers by reference and use the same declaration and sealed-union
    resolution policy as `runtime_type`. For every admitted input,
    `runtime_type_is_representable_with_work(type, callback)` SHALL equal
    `runtime_type(type).is_some()`. It SHALL request caller-owned work
    immediately before each native key comparison and caller-owned storage
    immediately before any scratch allocation required by the native lookup;
    typed caller denial, cancellation and physical allocation failure SHALL
    remain distinct and SHALL stop further work. It SHALL NOT turn a denied
    lookup into absence or estimate work or storage.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-113-AC-1 | Given a three-level composite chain, the direct child admits at its parent and grandparent type boundaries. A parent value is not admitted as the child, and an unrelated composite value is not admitted as the parent. The admitted child's `CompositeValue` retains its exact child `NodeKey`; equality conversion between distinct composite keys remains unavailable. | Test (TC-912) |
| FR-113-AC-2 | A missing composite supertype and a composite supertype cycle are refused with their typed declaration causes. A chain exceeding `ancestor_steps` and closure work exceeding `work_units` stop at the configured typed limit; no partial environment is returned. | Test (TC-912) |
| FR-113-AC-3 | With a chain parent `P`, intermediate `M`, child `C` (a grandchild of `P`) and an unrelated record `U`, built with the trusted constructors (`from_admitted`, `form`, `from_admitted_slots`) because the kernel's checked constructors are exact, `admits` accepts an `Option<P>`, a `Sequence`, `Set`, `Bag` or `OrderedSet` of `P`, each keeping its key; the top-level `C` at `P` and `M` already passes. It refuses the same `Option` and collection containers holding a `U`, a `P` at a `C`-typed or `M`-typed version, and `Option<C>` or `Sequence<C>` at `Option<P>` or `Sequence<P>` as a declared type. The refusals for a nonconforming element inside a container whose recorded element type is `P` are the cases only this requirement adds. | Test (TC-913) |
| FR-113-AC-4 | `Option<Sequence<Option<P>>>` holding a `C` innermost is admitted, and one `U` among conforming elements refuses the whole value. `TypeEnvironment::evaluate_record` and `TypeEnvironment::evaluate_tuple` with a member that completes to a `C` at a `P` member succeed with the child kept, and with a `U` stop with `DeferredResultNotAdmitted`. Record and tuple construction holding a `U` refuses with `TypeMismatch` at the field or position. | Test (TC-913) |
| FR-113-AC-5 | `operand_value` admits a composite operand of source type `P` holding a `C` or an `M` unchanged and with its own key, and an `Option<P>` or `Sequence<P>` operand holding one. It refuses a `P` operand holding `U`, and a `P` value at source type `C`, with `EqualityOperandSourceNotAdmitted`. A `Reference<T>` operand is still checked by kind only. | Test (TC-913) |
| FR-113-AC-6 | A `Set<P>` or `Bag<P>` holding a `C` and a `P` of equal shared fields has two elements and is admitted. This vector rests on the filament-exact collection and equality behavior of FR-376 to FR-378. | Test (TC-913) |
| FR-113-AC-7 | A `Reference<T>` inside an `Option` payload or collection element is admitted only when the reference's object type is `T` or conforms to `T`: an `Option<Reference<T>>` or `Sequence<Reference<T>>` holding a reference to a subtype object is admitted, and one holding a reference to an unrelated object type, or a supertype object at a subtype `T`, is refused although the recorded payload or element type matches. | Test (TC-913) |
| FR-113-AC-8 | A union value whose declaration key is a record's or tuple's key is refused by `admits` at that composite type, at a record field typed by it, at a tuple position typed by it, and inside an `Option` payload. Record and tuple construction refuse a member holding it with `TypeMismatch`. | Test (TC-913) |
| FR-113-AC-9 | A composite query invokes the caller callback immediately before every key comparison in the native composite lookup, including union final-key resolution. | Test (TC-912) |
| FR-113-AC-10 | An object-conformance query invokes the caller callback immediately before every key comparison in the native conformance lookup, including reflexive and proper-ancestor queries. | Test (TC-912) |
| FR-113-AC-11 | A callback's typed denial or cancellation is returned unchanged and prevents the refused comparison and all later comparisons. | Test (TC-912) |
| FR-113-AC-12 | With sufficient caller work, composite and object-conformance queries preserve their native results and comparison order, including unknown-key behavior. | Test (TC-912) |
| FR-113-AC-13 | The funded queries charge at actual comparisons through the callback and do not estimate comparison counts or reproduce the lookup. | Test (TC-912) |
| FR-113-AC-14 | The existing `composite` and `conforms` convenience methods use the same lookup paths without a work callback. | Test (TC-912) |
| FR-113-AC-15 | Caller-funded query work is separate from the environment's admission `work_units` ceiling. | Test (TC-912) |
| FR-113-AC-16 | `bounded_with_work` requests permission immediately before each charge that passes native cancellation and work-limit checks, returns a typed caller denial unchanged without charging that event, and preserves the existing typed environment limit without invoking the callback when the native ceiling is reached first. | Test (TC-912) |
| FR-113-AC-17 | A caller obtains the original declaration identity by reference, finds that declaration through `object_type_ref`, and calls `conforms_with_work_ref` without cloning either key before the callback. A callback denial is propagated unchanged before the first comparison. | Test (TC-912) |

| FR-113-AC-18 | For primitive, nested Option/collection/map, record, tuple, sealed-union, unsealed-union and missing-declaration types, the caller-funded representability query returns exactly whether `runtime_type` returns `Some`, without materializing resolved output. Each work/storage denial occurs at the exact requested boundary, returns the original denial or cancellation, and prevents subsequent comparisons or allocations; physical allocation failure remains distinguishable. | Test (TC-912) |
| FR-113-AC-19 | Runtime record, tuple and union construction commits one structural visit per reached supplied slot, preserves the first child stop, and retains the complete occurrence count once as R with its S gate and no added W. A denied grant leaves the preceding paid snapshot unchanged, suppresses later member evaluation or value retention, and carries its resolved or fixed pending descriptor. Record preparation and omitted-slot work poll cancellation without adding slot W. | Test and Inspection |
| FR-113-AC-20 | A Cursor-backed runtime type comparison and constructor member conformance commit the reached structural type-link, descriptor and nested-value events through the existing ordered walk. Wide structural keys retain their complete identity comparison, deep wrappers require one visit per reached link, and a denied event commits no increment or later visit. A native/cancellation stop remains separate from a semantic mismatch. | Test and Inspection |

## Dependencies

- [QSpec FR-208](ix://agent-ix/filament-specification/FR-208) defines the
  record/event specialization semantics whose normalized ancestor keys are
  supplied by FSL's consumer layer.
- FSL FR-359 (agent-ix/filament-spec-language, on its integration branch
  `impl/business-model-meanings`, not yet on its `main`) states the slot, child
  and refusal rules whose admission half this requirement provides
  (cross-repo requirement 1).
- filament-exact FR-376 to FR-378 define the kernel collection, canonical-key and
  equality behavior for composites of distinct declarations that FR-113-AC-6
  needs.
