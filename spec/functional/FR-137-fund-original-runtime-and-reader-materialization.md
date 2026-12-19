---
id: FR-137
title: "Run runtime evaluation and reader materialization under Bounds and storage budgets"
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
  - target: ix://agent-ix/filament-specification/FR-142
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/FR-358
    type: references
---
# FR-137: Run runtime evaluation and reader materialization under Bounds and storage budgets

## Description

Every operation of this crate that evaluates, compares, converts, admits or
materializes SHALL take the caller's `Bounds` (value limits and the shared
cancellation handle) and the caller's `StorageBudget`, and SHALL return the
kernel `Stop` for every condition that stops it. There is one entry per
operation. No meter, charge schedule, work-unit count or funding callback
exists. Cancellation and deadline stops propagate with the cause the handle
recorded; they are never encoded as a limit.

## Inputs

- A checked equality, its type environment and operands, or resolved quantity
  operands and a unit table or scope.
- A privileged reader's admitted-equality descriptor and seal.
- The caller's `Bounds` and `StorageBudget`.

## Behavior

1. An operation SHALL poll the cancellation handle on entry and once per
   iteration of every loop that calls no kernel operation. A kernel operation
   polls for itself. The observed cause SHALL be returned unchanged as
   `Stop::Cancelled`.
2. Scratch that grows SHALL reserve its logical byte size from the storage
   budget before the allocation and hold it until its operation ends, so the
   live bytes of the budget are the sum of the operation's growths; a regrown
   vector reserves the difference of its capacities. A denial
   SHALL be `Stop::Physical(WorkspaceLimit)`. An allocator denial SHALL be
   `Stop::Physical(Allocation { requested_bytes })` with the byte size of the
   refused request, and an unrepresentable size `Capacity`. A value over a
   limit SHALL be `Stop::ValueLimit`.
3. Quantity operations SHALL check the number of unit edges the operation
   traverses against the `unit_edges` limit before any rational event. Each
   edge SHALL then be evaluated as kernel rational events that admit their
   operands and check their reduced result, so a result over `integer_bits` at
   edge k stops at that edge after the earlier edges completed. A power SHALL
   be sized by the kernel before it is built.
4. `QuantityOperation::Scale` and `ScaleDiv` SHALL multiply or divide a
   non-affine quantity by an exact integer or rational factor and keep the
   operand's unit (FR-142). An affine operand SHALL be refused with
   `IllTypedCause::AffineUnitArithmetic` at the same point as Negate, consuming
   nothing. A zero `ScaleDiv` factor SHALL be `Undefined(DivisionByZero)` before
   any admission.
5. Mechanical operations (lookup, comparison, copy, normalization, enum and
   unit lookup, equality schedules) SHALL keep their results, refusal causes
   and refusal order. No admission is added or removed to pay for work.
6. A refused or stopped operation SHALL publish no partial decision, result or
   table mutation. A stop names the first condition reached; later actions do not
   run.
7. Each route SHALL retain the caller's limits. It SHALL NOT create a fresh
   allowance, an unbounded helper route or a copied evaluator.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-137-AC-1 | For the Float, Text, Enum, Quantity and Plan schedules, equality returns the outcomes and refusal causes of the pre-migration implementation, including source/target conformance, nested values, String/Text identity, enum and unit lookup and quantity conversion. | Test |
| FR-137-AC-2 | Quantity lookup, arithmetic, conversion, comparison and unit formation give the same results, normalized dimensions and root terms, coherence and placement, loss and refusal behavior, including affine paths, compound units and nonzero-scale Decimal and carried targets. | Test |
| FR-137-AC-3 | Privileged materialization yields the same opaque decision, identity, canonical path and enum index as before. A stop or cancellation during terms, edges, declarations, cases and index construction returns the kernel `Stop` and publishes no partial decision. | Test |
| FR-137-AC-4 | Scratch growth under a storage budget at its exact fit completes and one byte over returns `WorkspaceLimit` whose `requested` equals the logical need. Two growths of one operation that each fit alone but together exceed the bound stop at the second, and the live bytes are their sum while the operation runs. The live bytes of the budget are zero after a success, a stop and a failure. | Test |
| FR-137-AC-5 | A pre-cancelled handle and a handle tripped from inside a caller callback stop admission, enumeration, object closure, reader admission, quantity operations, bounded type comparison (`same_type`) and union-member lookup (`union_member`) with the recorded cause (`Requested` and `Deadline`), never as a value limit. | Test |
| FR-137-AC-6 | A unit path longer than `unit_edges` stops with `UnitEdges` before any rational event; an edge whose reduced result exceeds `integer_bits` stops with `IntegerBits` at that edge after earlier edges completed. | Test |
| FR-137-AC-7 | Scale and ScaleDiv by integer and rational factors keep the unit and give exact values; a zero ScaleDiv factor is `Undefined(DivisionByZero)` consuming nothing; an affine Scale and ScaleDiv are `ill_typed` with `AffineUnitArithmetic` consuming nothing; an over-limit product stops with `IntegerBits`. | Test |
| FR-137-AC-8 | An allocator denial of a growth of `additional` elements of type `T` reports `requested_bytes` equal to `additional * size_of::<T>()`. | Test |

## Dependencies

- FR-113 owns declaration conformance, membership and checked operand admission.
- FR-124 owns the exact conversion and result-unit handoff.
- FR-136 owns enum index owners and rows.
- Exact FR-418 owns kernel operations, `Bounds`, `Stop` and `StorageBudget`.
- FR-142 of the standard owns quantity scaling and affine refusal.
