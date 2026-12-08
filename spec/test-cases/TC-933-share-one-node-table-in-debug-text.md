---
id: TC-933
title: "Shared debug text writes each structural node once"
type: TC
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-140
    type: verifies
---
# TC-933: Shared debug text writes each structural node once

## Description

Verify [FR-140](../functional/FR-140-share-one-node-table-in-debug-text.md):
the exact text with and without the shared table, its linear size and the
containers that pass the table on.

Scope: FR-140-AC-1 to FR-140-AC-9. The tests live in `src/node_table.rs`; run
them with default features and with `--no-default-features`.

## Test Procedure

1. Format a value that writes one key twice, through `scoped` and through
   `standalone`, and a value that ignores the table.
2. Format chains of nested keys of depth 250, 500 and 1,000 through `NodeList`.
3. Intern two keys into one hash bucket, and a 10,000-deep key on a 512 KiB
   thread.
4. Format one key held through each container and adaptor under one table, a
   `debug_with_struct!` type on its own, and an `OccurrenceKey` under a shared
   and an unshared table.

## Expected Results

- Step 1: the literal texts of FR-140-AC-1 to AC-3 for the built feature set.
- Step 2: each doubling multiplies the length by less than 2.5.
- Step 3: distinct positions are kept, and the deep key interns without
  overflow, one entry per node.
- Step 4: one position for the key in every container, and the literal texts of
  FR-140-AC-8 and AC-9.
