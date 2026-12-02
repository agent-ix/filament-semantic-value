---
id: FR-136
title: "Borrow the actual enum index and retain its native shared owners"
type: FR
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-116
    type: depends_on
  - target: ix://agent-ix/filament-semantic-value/FR-131
    type: depends_on
---
# FR-136: Borrow the actual enum index and retain its native shared owners

## Description

`EnumMemberIndex` SHALL expose its genuine shared-storage relation and complete
borrowed rows so a caller can admit retained payload and outgoing references
through its original ledger. The view uses the existing native index and member
list owners. Equal contents, wrapper or row addresses, and reconstructed keys
are not evidence that owners are shared.

## Inputs

- An original `EnumMemberIndex`, its native clones, independently built indexes,
  and indexes mutated through the existing copy-on-write owner.
- The original caller's admission callback, retaining its consumed ledger and
  cancellation context.

## Behavior

1. The index's shared-storage relation SHALL compare the actual native shared
   owner, including empty roots, independently of content equality.
2. The index SHALL lend every real `(VariantId, EnumValue)` row in its native
   key order without filtering, allocation, cloning or key reconstruction.
   An enum value lends its actual declaration key, member key, case, ordering,
   position and complete canonical member list.
3. A controlled iterator SHALL request caller permission before acquiring its
   native cursor and before every cursor advance, including exhaustion. Its
   first denied advance returns the original caller error once and fuses the
   iterator before any later cursor advance or permission request.
4. Native index and member-list pin acquisition SHALL request caller permission
   before acquiring the outgoing shared reference. The resulting pins retain
   the actual existing owners without allocating or copying their payloads.
5. Holding a pin SHALL keep its original payload alive across copy-on-write
   mutation. Member lists shared by rows remain the same native shared payload
   when an outer index detaches. Ordinary enum identity, ordering, recording,
   lookup, filtering, cloning and checked-equality behavior remain unchanged.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-136-AC-1 | Two independent empty indexes do not share storage; a native clone and an admitted native pin do share with their original index. Empty contents are borrowed without allocation. Independent equal nonempty indexes remain distinct owners. Holding a native pin keeps the owner and borrowed contents valid. | Test |
| FR-136-AC-2 | Recording through one clone causes native copy-on-write detachment: the modified root no longer shares with its pinned original, the original rows remain unchanged and the new rows are visible only in the modified root. Independently constructed equal contents do not become shared by equality. Member-list sharing follows its actual native owner across this detachment. | Test |
| FR-136-AC-3 | Borrowing every actual row returns the original VariantId and EnumValue data, including declaration key, member key, exact UTF-8 case, ordered flag, position and complete member list, in the existing native VariantId order. This performs no allocation or VariantId, EnumValue, NodeKey or string clone, and agrees with existing resolve results. | Test |
| FR-136-AC-4 | An already-consumed original caller ledger grants cursor acquisition, each actual advance and each new index/member-list pin reference before that action occurs. Zero and intermediate denial or cancellation returns the exact caller error, preserves the consumed prefix, acquires no declined reference and performs no denied or subsequent visit, copy or allocation. An iterator that returned its first denial remains fused. No allowance is reconstructed. | Test |
| FR-136-AC-5 | A consumer retains genuine native index and member-list pins, admits each shared payload once and each new outgoing reference separately across native clone and copy-on-write, and distinguishes independent empty and independently equal roots without addresses, content guesses or a mirror table. Existing record/resolve/filtered/native Clone and checked equality retain their results and charge behavior. | Test |

## Dependencies

- FR-116 retains exact model-owned enum cases and lookup behavior.
- FR-131 owns complete admitted enum declaration structure and comparison.
- The caller owns ledger policy; this interface owns no allowance or counter.
