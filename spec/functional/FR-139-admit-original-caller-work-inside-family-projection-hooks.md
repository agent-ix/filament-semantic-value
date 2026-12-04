---
id: FR-139
title: "Admit original caller work inside opaque family projection hooks"
type: FR
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-138
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-419
    type: depends_on
---
# FR-139: Admit original caller work inside opaque family projection hooks

## Description

An original family implementation of the opaque native projection hook SHALL
admit its own caller-owned traversal steps, such as acquiring an iterator over
a variable borrowed map or advancing a retained path, through the same original
caller funding and error owner that funds the hook's native output. The family
then uses the existing native text, integer, unsigned and identity output. No
second meter, quota, bulk prepayment or replacement formatter is introduced.

## Inputs

- A native opaque refusal or undefined cause that owns a variable borrowed map
  or path, and its projection implementation.
- The original caller policy of the controlled projection entry.
- The existing native formatter and field owner of FR-138.

## Behavior

1. The projection hook SHALL expose one admission operation on the field owner
   and on the native formatter. A family SHALL call it with the actual units of
   one real step before performing that step: before iterator acquisition, before
   each advance and before each path step. The units are the family's own measure
   of the step; the crate does not count unread entries for it.
2. The admission SHALL reach the original caller as one Work request, in trace
   order with the native output requests of the same projection. A refusal SHALL
   return the original caller error, performing no later iterator, formatter or
   native allocation action, and publishing no partially successful product.
3. The first failure SHALL latch. After any projection stop, a later admission,
   text, scalar or identity call SHALL return that first stop and perform no
   action.
4. Reason, code, field names, bytes and order, None versus Some(empty), and the
   family's original locus and boxed cause SHALL be unchanged by admission. All
   permitting admission SHALL produce the same product as the family's ordinary
   getter.
5. Admission SHALL charge only the prefix actually reached. Work for a traversal
   step, the text copy of its child and its physical allocation are distinct
   requests with distinct units.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-139-AC-1 | A family that owns a variable borrowed map and admits its iterator acquisition and each advance produces, under a permitting caller, the same reason, code, field names, order, bytes and presence as its ordinary getter, for empty, one-element and multi-element inputs. | Test |
| FR-139-AC-2 | Denying each admission event in turn, including the one before iterator acquisition and each advance or path step, returns the exact original caller error, with no later admission, formatter or native allocation action and no successful product. | Test |
| FR-139-AC-3 | Zero, independently measured N-1, N and N+1 grants of Work, of initialized bytes and of reserved bytes, and cancellation at distinct prefixes, leave usage equal to the completed prefix. Unread entries are not charged ahead of their steps and no new meter or quota is added. | Test |
| FR-139-AC-4 | A genuine allocator refusal inside a family field reports Allocation with the original requested bytes, distinct from caller denial; a capacity overflow is refused as Capacity before any admission event of its step; after any latched error later admission and output perform no action. | Test |
| FR-139-AC-5 | In the observed trace of a projection with admitted caller steps, caller step admission is Work, the initialized-length grant is Retain and the physical block grant is Capacity. Native text append requests the Work of the copy first, then Retain, then Capacity, and each real allocation follows its Capacity event; no allocation precedes it. | Test |

## Dependencies

- FR-138 owns the opaque projection and the native output primitives.
- Exact FR-419 owns the funded step order that FR-139-AC-5 maps onto.
