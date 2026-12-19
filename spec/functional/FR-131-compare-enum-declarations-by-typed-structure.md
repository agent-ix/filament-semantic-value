---
id: FR-131
title: "Compare enum declarations by admitted identity and exact structure"
type: FR
relationships:
  - target: "ix://agent-ix/filament-semantic-value/FR-128"
    type: "depends_on"
  - target: "ix://agent-ix/filament-specification/FR-141"
    type: "depends_on"
---
# FR-131: Compare enum declarations by admitted identity and exact structure

## Description

When `compare_enum` receives two admitted `EnumValue` operands, `filament-semantic-value` SHALL
refuse `DistinctEnumDeclarations` unless their caller-admitted declaration
`NodeKey`, ordered flag, and complete declaration member lists in canonical order are
equal by typed comparison. `filament-semantic-value` SHALL retain in each value the
complete member list from the `EnumDeclaration` that admitted it, including members
other than the selected case.

## Inputs

- Two enum values built from admitted declarations, each with a caller-supplied
  declaration key, ordered flag, and complete ordered member list.
- A comparison operator and the caller's Cursor.

## Behavior

1. `filament-semantic-value` SHALL retain its declaration's complete member list
   through `EnumDeclaration::member`
   in the resulting `EnumValue`, in the same order and with exact case names.
2. Before performing the member comparison or granting a Cursor event,
   `filament-semantic-value` SHALL compare through `compare_enum` the operands'
   admitted declaration keys, ordered flags, and
   complete member lists. If any component differs, it SHALL return
   `IllTypedCause::DistinctEnumDeclarations`.
3. When those components are equal, `filament-semantic-value` SHALL apply the existing
   unordered-enum ordering refusal and member-comparison schedule.

## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-131-AC-1 | Two values made from declarations with the same admitted key and ordered flag, but member lists `['A', 'B']` and `['A', 'C']`, yield `DistinctEnumDeclarations` for `=` even when both selected cases are `A`; the comparison grants no Cursor event and retains nothing. | Test |
| FR-131-AC-2 | Two ordered declarations with the same admitted key and members `['A', 'B']` and `['B', 'A']` yield `DistinctEnumDeclarations` for `=` even when both selected cases are `A`; the comparison grants no Cursor event and retains nothing. | Test |
| FR-131-AC-3 | Two otherwise identical declarations with different caller-admitted, owner-sensitive typed `NodeKey` values yield `DistinctEnumDeclarations` for `=`; the comparison grants no Cursor event and retains nothing. | Test |
| FR-131-AC-4 | Two declarations with equal admitted keys, ordered flags, and exact ordered member lists admit comparison: equal selected member keys make `=` true, and the existing ordering behavior applies. A completed comparison grants two `ScalarSize` events (one per operand read, W 0, `ValueOccurrences` 1 then 2) and one `ResultRetention` event (W 0, R 1) for its Boolean. A difference only in the ordered flag yields `DistinctEnumDeclarations` before the ordering refusal or any Cursor event. | Test |

## Dependencies

- [FR-128](./FR-128-consume-structural-identities.md) governs typed identity
  consumption.
- `ix://agent-ix/filament-specification/FR-141` defines the enum comparison schedule.
- The caller admits the declaration `NodeKey` and owns its owner-sensitive
  identity contract. FSV accepts that key as supplied; it cannot distinguish
  two owners represented by an identical supplied key.

## Status

Planned for IR-1300.
