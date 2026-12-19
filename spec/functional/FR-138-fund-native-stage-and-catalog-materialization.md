---
id: FR-138
title: "Fund native stage, catalog and observation materialization"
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
# FR-138: Fund native stage, catalog and observation materialization

## Description

Native stage seeding, opaque family projection and observation relationship
materialization SHALL expose additive caller-controlled entries through their
original owners. The original caller retains its work, initialized-length,
physical-storage and cancellation decisions, consumed prefix and first error.
An owned-input entry does not authorize an earlier borrowed copy, and retaining
an opaque cause does not authorize its later allocating projection.

## Inputs

- Genuinely borrowed identified declared or compound units and the original
  package table and stage scope.
- Native opaque refusal and undefined causes, their family-owned projection
  implementation, and the existing incomplete cause and source-owned locus.
- Original population enumerators and rows, navigation declarations, relationship
  instances, admitted type environment and population catalog.
- The existing shared native funding vocabulary and original caller policy.

## Behavior

1. Borrowed seeding SHALL copy at the original unit owner before invoking the
   common stage insertion algorithm. Package-before-formed lookup, duplicate-id
   policy, identities and canonical unit values SHALL remain unchanged. The
   borrowed inputs SHALL remain unchanged. An owned move SHALL not acquire the
   borrowed-copy debit. A denied seed SHALL publish no partial successful scope.
2. Projection SHALL preserve object safety and the original opaque family carrier.
   Family owners select their existing fields, reason, prefix and formatting;
   consumers SHALL NOT parse a message, downcast a cause or implement a replacement
   cause mapper. A controlled projection of an implementation without an explicit
   native controlled projection capability SHALL report that typed absence before
   invoking its legacy allocating projection. It SHALL NOT silently invent empty
   fields or claim funding for an opaque legacy call.
3. Native projection SHALL use one controlled formatter and field owner with prior
   admission for actual text/scalar formatting work, newly initialized output and
   actual physical blocks. Existing Exact scalar owners SHALL format arbitrary
   integers; an opaque scalar Display call SHALL NOT be treated as bounded work.
   None and Some(empty fields) SHALL remain distinct.
   The default undefined code SHALL retain its native record/reason/prefix spelling
   and materialization order.
   Ordinary projection APIs retain their existing results.
4. UnavailableObservation SHALL retain its Incomplete category, existing None
   fields and occurrence index. Its source-owned path remains with its source
   owner; no kernel quota failure or duplicate incomplete protocol is fabricated.
5. Public controlled manifest, navigation-table, extent-store and population
   state-view constructors SHALL share their ordinary native algorithms. Catalog
   conversion and retained static rows SHALL use the same controlled owner.
   Every enumerator pull, variable comparison, conformance query, copy, sort,
   new slot, physical reservation and refusal payload SHALL have prior original
   caller admission. Generic caller identities use their actual supplied comparison
   and copy owners, with no opaque variable-sized Ord/Clone fallback.
6. Materialization SHALL preserve original order, row-limit probe and partial
   manifest semantics, duplicate and end-type precedence, ordered positions,
   extents, completeness and overlap policy. Empty relationships/populations do
   not waive reached catalog or state-view work.
   Reusing an admitted catalog SHALL not charge its unchanged payload again;
   each actual copied row or newly
   acquired reference remains distinct.
7. Work, logical initialized length and full physical capacity SHALL remain
   separate. Capacity-only reservation initializes no slots. Each new slot SHALL
   be admitted after fallible child construction and before its write, including
   spare capacity. Existing moves, replacements and shared children SHALL not be
   billed as new payload copies. A real slot's prior initialization grant retains
   the existing native grant-before-associated-allocation contract.
   A later refusal SHALL not refund or reconcile its consumed prefix.
8. Original caller errors and cancellation SHALL stop before the declined action
   and all later actions. Typed semantic refusal, original enumerator stop,
   capacity overflow and actual allocator refusal SHALL remain distinct. Native
   materialization SHALL publish no partially admitted successful result or table
   mutation. No fresh allowance, capacity-as-length, guessed map layout, private
   allocator, copied walker/formatter/scalar engine or dependency override is used.
9. Logical Unit/Scalar accounting and its canonical grant order SHALL not be
   duplicated to pay mechanical work. Provider materialization does not authorize FSL-owned
   observation/walk/rows staging, host containers or arbitrary later VM operations.
   Separate Unicode normalization and canonical retained-before-allocation criteria
   remain separate obligations.
10. A runtime field-map projection SHALL preflight and commit `ProjectionRetention`
    on the caller's exclusive accounting cursor before each completed field
    value becomes retained in the projection, using its exact UTF-8 byte count
    as P with no W increment. The opaque formatter runs once, placing its
    fragments in a natively funded temporary buffer. Copy its complete bytes into
    the retained field map only after the grant, independently of how the formatter
    split its output, and release the temporary buffer. An empty field value adds
    no event. Native field-index layout, spare capacity, allocation growth, temporary formatting, initialized
    length and output-stage limits SHALL remain separate. On denial it SHALL
    retain the reached event and paid prefix and cease before retaining the field
    or publishing the projection. Long UTF-8 staging and retained copies SHALL observe
    cancellation between bounded physical chunks of at most 256 bytes, without
    additional projection grants.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-138-AC-1 | Permitting borrowed seeding over declared, nonempty compound, duplicate and package-held ids matches ordinary identities, values, order and package-before-formed lookup, leaves borrowed inputs unchanged and distinguishes an owned move from an actual borrowed copy. | Test |
| FR-138-AC-2 | Zero, N-1, N and N+1 work/initialization bounds, preconsumed prefixes, every-event cancellation/denial and genuine allocator failure stop at the original native unit copy/insertion cause before later action, without publishing a partially seeded scope. | Test |
| FR-138-AC-3 | Through native opaque refusal and undefined trait objects, permitting controlled projection preserves exact catalog code, required fields, None versus empty fields, reason, prefix and default undefined-code formatting for long/Unicode text and wide counts. A legacy-only family returns typed capability absence before its opaque allocating method executes. UnavailableObservation keeps Incomplete, None, occurrence index and its source-owned locus convention. | Test |
| FR-138-AC-4 | Every projection denial/cancellation and actual allocator refusal retains the original error and admitted prefix, performs no declined or later formatting/copy/allocation and returns no partial successful record. Scalar formatting uses its native funded owner and logical output initialization remains distinct from physical capacity. | Test |
| FR-138-AC-5 | Permitting native manifest, table, store, catalog conversion and state-view materialization matches ordinary identity, native order, duplicates/refusal precedence, completeness, overlapping/empty populations, empty supplied relationships, extent positions and retained roots. Original enumerator failure and one-past-row-limit partial outcomes retain their meanings. | Test |
| FR-138-AC-6 | Cold construction and admitted-input reuse preserve an already-consumed original caller scope through every native visit, comparison, copy, conformance, sort, initialization and physical allocation. Zero/intermediate/late-child denial, cancellation and real allocation failure retain original typed causes and stop before later actions, with no partial successful publication, guessed bulk charge or repeated unchanged/shared payload debit. Unit/Scalar logical grants and native materialization remain separate owners. | Test and Inspection |
| FR-138-AC-7 | A Cursor-backed runtime projection of an opaque field map charges P for the exact projected UTF-8 bytes of each completed field before retention. The bytes and events are independent of heap layout, capacity growth and native formatting fragmentation. A one-short or cancelled admission preserves the first Exact stop and previous paid prefix without producing a partial map; temporary formatting and bounded physical copies do not add P or a routine W debit. | Test and Inspection |

## Dependencies

- FR-137 owns the existing runtime/native materialization funding conventions.
- FR-126 owns the opaque catalog vocabulary and ordinary rendering semantics.
- FR-119 owns relationship, manifest, catalog and state-view semantic algorithms.
- Exact FR-418 owns shared mechanical requests and native scalar operations.
