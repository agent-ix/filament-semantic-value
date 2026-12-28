---
id: FR-138
title: "Materialize native stage, catalog and observation data under Bounds and storage budgets"
type: FR
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-137
    type: depends_on
  - target: ix://agent-ix/filament-semantic-value/FR-126
    type: depends_on
  - target: ix://agent-ix/filament-semantic-value/FR-119
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
---
# FR-138: Materialize native stage, catalog and observation data under Bounds and storage budgets

## Description

Native stage seeding, opaque family projection and observation relationship
materialization SHALL take the caller's `Bounds` and `StorageBudget` and return
the kernel `Stop` as FR-137 states. Catalog projection keeps one caller
callback for its output allocations: it receives the byte size of each
reservation before it is made and its original error is returned unchanged.

## Behavior

1. Borrowed seeding SHALL copy at the original unit owner before the common
   stage insertion algorithm. Package-before-formed lookup, duplicate-id policy,
   identities and canonical values SHALL remain unchanged. A denied seed SHALL
   publish no partial scope.
2. Projection SHALL preserve object safety and the opaque family carrier. A
   family without a native projection capability SHALL report typed absence
   before its legacy allocating projection runs. None and Some(empty fields) stay
   distinct.
3. The projection output SHALL reserve each text, scalar and block growth
   through the callback before it is made. A refusal returns the callback's
   error, performs no later action and publishes no partial record. An
   allocator denial is distinct from a callback refusal.
4. UnavailableObservation SHALL retain its Incomplete category, existing None
   fields and occurrence index.
   The shared ordered member scan SHALL accept an admitted collection and
   probe, poll cancellation before inspecting each reached occurrence, and
   use the caller's Bounds and StorageBudget for Exact key comparison and
   member equality. For a Bag it SHALL compare the probe only with the first
   occurrence of each canonical key. The ordered scan SHALL return the
   original index of the first match, UnavailableObservation
   at the first reached unavailable occurrence, or a completed miss on
   exhaustion. Cancellation and Exact comparison stops SHALL propagate
   unchanged.
5. Manifest, navigation-table, extent-store and population state-view
   construction SHALL share one algorithm per owner, poll cancellation per
   enumerator pull and reserve scratch from the storage budget.
6. Materialization SHALL preserve order, row-limit probe and partial manifest
   semantics, duplicate and end-type precedence, positions, extents,
   completeness and overlap policy.
7. An admitted relationship store SHALL expose a borrowed view for a named
   extent, using the supplied Bounds and storage owner for the lookup.
   An admitted relationship store SHALL distinguish an unlisted extent from
   a listed empty extent and expose completeness, whole endpoint references,
   and both original positions in retained source-then-target key order.
   Repeated endpoint pairs follow their existing retained store order. The
   view allocates no replacement row or endpoint value. Consumers own
   cancellation polling between rows.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-138-AC-1 | Borrowed seeding over declared, nonempty compound, duplicate and package-held ids matches ordinary identities, values, order and package-before-formed lookup, leaves borrowed inputs unchanged. | Test |
| FR-138-AC-2 | A stop, cancellation or allocator failure during seeding stops at the original unit copy or insertion cause before later action and publishes no partially seeded scope. | Test |
| FR-138-AC-3 | Projection preserves catalog code, required fields, None versus empty fields, reason, prefix and default undefined-code formatting. A legacy-only family returns typed capability absence before its allocating method executes. | Test |
| FR-138-AC-4 | A callback refusal and an allocator refusal during projection keep their original error, perform no later formatting, copy or allocation and return no partial record. | Test |
| FR-138-AC-5 | Manifest, table, store, catalog conversion and state-view materialization match ordinary identity, order, precedence, completeness and extent positions. Original enumerator failure and one-past-row-limit outcomes keep their meanings. | Test |
| FR-138-AC-6 | Cancellation tripped from inside an enumerator or the projection callback stops materialization with the recorded cause before later actions and publishes nothing. | Test |
| FR-138-AC-7 | Borrowed extent access preserves the whole endpoint references and gapped positions at both ends of every retained link. Crossed endpoint keys exercise source-then-target key order, each navigation direction keeps its own ordering, and repeated endpoint pairs retain the store's order. Missing, incomplete and complete-empty extents remain distinct. The lookup succeeds with zero workspace and returns the recorded stop on cancellation. | Test |
| FR-138-AC-8 | A Boolean probe `true` over `[false, unavailable, true]` yields UnavailableObservation at index 1. Over `[false, true, unavailable, true]` it completes at index 1. A Bag with repeated equal keys retains the original matching index, and an exhausted scan completes with no index. Cancellation before inspecting an unavailable occurrence returns the original stop. | Test |

## Dependencies

- FR-137 owns the bounds and storage contract.
- FR-126 owns the opaque catalog vocabulary.
- FR-119 owns relationship, manifest, catalog and state-view semantics.
