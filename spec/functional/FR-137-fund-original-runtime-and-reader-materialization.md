---
id: FR-137
title: "Admit original runtime evaluation and reader materialization in their native owners"
type: FR
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-113
    type: depends_on
  - target: ix://agent-ix/filament-semantic-value/FR-124
    type: depends_on
  - target: ix://agent-ix/filament-semantic-value/FR-136
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/FR-358
    type: references
---
# FR-137: Admit original runtime evaluation and reader materialization in their native owners

## Description

Additive caller-controlled runtime and privileged reader entry points SHALL
admit work, actual initialized ownership and physical allocations in the same
native owners that implement ordinary equality, quantity operations and
admitted-equality materialization. Logical query hooks do not grant an
unlimited native action. The controlled route SHALL use the original caller's
ledger, cancellation context and the one v2 Cursor of the caller's account,
preserving their consumed prefixes and exact first refusal.

## Inputs

- A checked equality, its original type environment, operands and the
  caller's Cursor, or resolved quantity operands and the original quantity/unit scope.
- A privileged reader's original admitted-equality descriptor, seal and the
  caller's Cursor, before the completed decision is published to its consumer.
- The same original caller control through native work, initialization,
  physical reservation, traversal, comparison, copy and result ownership.

## Behavior

1. Ordinary and controlled entry points SHALL share the existing algorithms.
   The controlled route SHALL preserve ordinary type/conformance policy,
   declaration/member/field identity, enum order, numeric placement and flags,
   outcome/refusal causes and Cursor event order. Raw unit rational events SHALL
   be the events of the unretained Exact rational entries on the caller's
   Cursor, and each route SHALL retain its one result once (FR-137-AC-7). A
   differently charged scalar evaluator SHALL NOT replace them.
2. Runtime equality SHALL control source/target membership and conformance,
   operand copy/conversion, enum and unit lookup, and the selected native
   Float, Text, Enum, Quantity or occurrence-pair schedule. Existing native
   Exact operations SHALL remain their authoritative transitive owners.
3. Quantity lookup, comparison, arithmetic, conversion and result-unit
   formation SHALL admit their actual dimension/root/path inspections,
   comparisons, normalization, temporary storage, copies, placement and output
   initialization. Existing native unit identity and coherence rules SHALL
   remain authoritative. A borrowed table or unit SHALL NOT be reconstructed
   solely to add admission.
4. The original privileged mint SHALL control materialization before its
   terms, paths, canonical folds, dimension/unit maps, enum declarations,
   member index, copies and output are constructed. The mint SHALL retain
   original descriptor order and first unit/term/edge/declaration/member
   locus. FSL SHALL NOT call the hidden mint, replay descriptors or charge the
   completed decision retrospectively. An inherited input contract discharges
   an action only when that contract establishes its actual prior admission.
5. Native owners SHALL distinguish work, newly initialized logical storage
   and full physical reservations. Native numeric storage SHALL use its declared
   logical limb unit, independently of allocator limb width and block size.
   Newly initialized bytes/elements within spare capacity still require
   their initialization grant; unchanged shared payloads are admitted once
   and each outgoing reference separately through the actual native owner.
6. First denial or cancellation SHALL stop before the declined action and all
   later visits, copies, initialization, allocations and output. Caller errors SHALL
   remain unchanged and distinct from native semantic outcomes,
   capacity/overflow and actual allocation refusal. Native owners SHALL NOT
   publish a partially admitted decision, result or table mutation.
7. Each route SHALL retain all original scalar, value-occurrence and identity
   limits. It SHALL NOT create a fresh allowance, diagnostic unlimited route,
   guessed layout/prepayment, copied evaluator or walker, alternative table,
   synthetic value wrapper or final-size reconciliation.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-137-AC-1 | For the Float, Text, Enum, Quantity and Plan schedules, permitting caller control returns the same equality outcomes, refusal causes and Cursor event sequence as ordinary evaluation, including source/target conformance, nested values, exact String/Text identity, native enum/member lookup and quantity conversion. No scalar or unit event is added or removed to fund mechanical work. | Test |
| FR-137-AC-2 | Original quantity table/scope lookup, arithmetic, conversion, comparison and unit formation share ordinary results, normalized dimensions/root terms, coherence and placement/loss/refusal behavior. Native work, comparisons, actual temporary/output initialization and allocator requests are admitted before action, including affine paths, compound units and nonzero-scale Decimal and carried targets. | Test |
| FR-137-AC-3 | Controlled privileged materialization consumes the original descriptor once and yields the same complete opaque decision, original identity, resolved unit canonical path and enum index as the ordinary mint. Zero or intermediate denial/cancellation during terms, edges, declarations, cases and index construction returns the original caller error and detecting native locus before the declined action; original arithmetic/resource/capacity/allocator causes remain distinct and no partial decision escapes. | Test |
| FR-137-AC-4 | Native initialization within spare capacity and actual physical block growth are independently controlled. The native logical numeric rule handles a 129-bit integer copy as 24 logical bytes while retaining a distinct 20-byte physical request when that is the native block. Shared payloads use actual native pins; a new reference has its own prior grant. No capacity sum, final-size debit or duplicate debit claims initialized storage. | Test |
| FR-137-AC-5 | An already-consumed original caller ledger and the caller's Cursor survive zero, intermediate, exact-bound and cancellation controls. Sentinel native visits, reference counts, writes, copy/allocation observations and first error prove no declined or later action executes. All ten ScalarLimits, caller live-occurrence limits and IdentityLimits remain the original limits with no reconstructed allowance. | Test and Inspection |
| FR-137-AC-6 | Existing ordinary APIs, logical-work query APIs and privileged-reader access conventions remain compatible. Native owner calls and their prior admission are source-mapped; an input admission claim names the contract and actual caller before native work. There is one algorithm per owner and no private evaluator/parser/comparator, alternate semantic representation, guessed native layout, provider patch or retroactive materialization receipt. | Test and Inspection |
| FR-137-AC-7 | A quantity compare, evaluate or convert on the caller's Cursor grants, in order: one `ScalarSize` event per operand identity read (W 0, `ValueOccurrences` the reads so far, `IntegerBits` the running widest part); one `UnitPathEdge` event per path edge walked (W 1, `UnitEdges` the running count); the unretained Exact rational and placement events of every edge, arithmetic, ordering and target placement, in the order the route performs them; and one `ResultRetention` event (W 0, R 1) as the route's last event. A conversion also grants one Exact copy event for each value it must own and does not already hold (the exact value, the canonical root value and the source value). A Rational target's domain test grants the Exact integer-order events of its bounds, an Integer or Decimal target's membership is part of its Exact placement events, and a unit-formation shim grants no event. The conversion of a Quantity operand of a converted equality grants the identity-read, edge, arithmetic and copy events its conversion needs, but retains nothing: such an equality retains once, for its Boolean. A scale or scale-division by an exact Integer or Rational factor grants one `ScalarSize` identity read of its quantity (the factor is not a quantity and is not read), the unretained Exact rational events of the product or quotient, and one `ResultRetention` event, and its result unit is the operand's unit itself, so no `UnitPathEdge` event is granted. A zero divisor, a zero scale divisor, or a zero base under a negative exponent, is `Undefined` right after the identity reads, before any arithmetic grant, and retains nothing. Reader materialization reads unit identity as a `Lookup` event with W 1 in its own owner. | Test |

## Dependencies

- FR-113 owns declaration conformance, membership and checked operand admission.
- FR-124 owns the exact conversion/result-unit handoff and inherited refusals.
- FR-136 owns genuine enum index/member-list pins and complete borrowed rows.
- Exact FR-418 owns transitive native value/scalar work and storage controls.
- Contract IR FR-358 owns the original reader input budget and logical units;
  it does not make later diagnostic preparation an admission for earlier mint work.
