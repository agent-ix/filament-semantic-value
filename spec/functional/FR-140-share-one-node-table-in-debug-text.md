---
id: FR-140
title: "Write each structural node once in shared debug text"
type: FR
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-128
    type: depends_on
---
# FR-140: Write each structural node once in shared debug text

## Description

A `NodeKey` nests the identities of its operands, so its own text writes a
whole subtree, and a collection keyed by node identities, written key by key,
repeats every shared subtree. The `node_table` module SHALL give the crates
that hold node keys one table, passed through one formatting call, in which
each distinct node is written once and referred to by position.

## Inputs

- A value that implements `DebugWith`, and the `NodeKey`s it holds.

## Outputs

- `Debug` text with one table of distinct nodes, or with every key in full.

## Behavior

1. A type that holds a `NodeKey` implements `DebugWith`, receives the
   `DebugTable` of the formatting call and writes each key through
   `NodeKeyDebug`. A container passes the same table to each value it holds.
2. `scoped` SHALL open one table for every key under a value. With the `std`
   feature, on by default, it writes `WithNodes { value, nodes }`, each key in
   `value` as `#n`. Without the feature it writes the value with every key in
   full. The feature links no `std` item.
3. The `node_table` module SHALL write complete keys for a value formatted
   with `standalone` and for one that does not take the table.
4. The `node_table` module SHALL fill the table, with no depth or size cap,
   from an explicit work list, so node depth does not grow the call stack.
5. The module SHALL keep no state outside the formatting call.
6. `OccurrenceKey` SHALL implement `DebugWith`, writing its node through the
   table.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-140-AC-1 | With `std`, `scoped` over a value that writes one key twice produces exactly `WithNodes { value: (#0, #0), nodes: {#0: pkg:["k",]:1} }`. | Test (TC-933) |
| FR-140-AC-2 | Without `std`, the same value produces exactly `(NodeKey(pkg:["k",]:1), NodeKey(pkg:["k",]:1))`. | Test (TC-933) |
| FR-140-AC-3 | A value formatted with `standalone` writes each key in full, and so does a value inside `scoped` that ignores the table, with no `#0` in its text. | Test (TC-933) |
| FR-140-AC-4 | With `std`, for chains of nested keys of depth 250, 500 and 1,000, all listed through `NodeList`, each doubling of depth multiplies the text length by less than 2.5. | Test (TC-933) |
| FR-140-AC-5 | Two distinct keys whose table entries share a hash bucket keep distinct positions and all their segments, and interning either again returns its first position. | Test (TC-933) |
| FR-140-AC-6 | On a thread with a 512 KiB stack, a key nested 10,000 deep is interned, giving one table entry per distinct node. | Test (TC-933) |
| FR-140-AC-7 | Under one table, a key held through `&`, `Box`, `Arc`, a `Vec`, an `Option`, a pair or a triple, `Seq`, `Maybe`, `ValueMap`, `NodeValueMap`, `NodeMap`, `NodeList` or a field of a `debug_with_struct!` type is written as the same position, inside that container's standard `Debug` layout. | Test (TC-933) |
| FR-140-AC-8 | `Debug` of a `debug_with_struct!` type formatted on its own writes its struct name, its fields in declared order and every key in full. | Test (TC-933) |
| FR-140-AC-9 | Under a shared table an `OccurrenceKey` writes `OccurrenceKey { node: #0, origin: .. }`, and under an unshared one its text equals its `Debug` text. | Test (TC-933) |

## Dependencies

- `filament-exact` supplies `NodeKey`, its path segments and its structural hash.
