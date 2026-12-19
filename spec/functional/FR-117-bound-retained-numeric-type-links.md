---
id: FR-117
title: "Bound retained numeric type-link comparison in supplied membership"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-semantic-value/FR-109
    type: references
  - target: ix://agent-ix/filament-exact/FR-381
    type: references
  - target: ix://agent-ix/filament-specification/FR-323
    type: references
---
# FR-117: Bound retained numeric type-link comparison in supplied membership

## Description

When supplied membership compares retained `Int` or `Rational` type links,
`filament-semantic-value` SHALL use the caller's `Bounds` (its `integer_bits` limit and
cancellation handle) and the bounded cancellable equality operations owned by
[QExact FR-381](ix://agent-ix/filament-exact/FR-381). This comparison is distinct
from numeric value membership under QExact FR-380.

## Inputs

- Borrowed actual and expected type chains, the caller's cumulative
  supplied-membership work budget, rooted path arena and original `Cancel`.
- The caller's `Bounds`: its `integer_bits` limit is the magnitude ceiling of every
  Integer or Rational endpoint of a compared link, and its cancellation handle
  is the original `Cancel`. The caller still configures the numeric ceiling `B`
  of value membership; without it a paired link is the unsupported helper.
  FSV's direct API does not infer B from the logical-work ceiling or a value-only
  measurement.

## Outputs

- Completed type-link comparison and subsequent membership under
  [FR-109](./FR-109-bound-supplied-value-traversal.md); or
- A typed supplied-admission failure at the compared link's rooted locus.

## Behavior

1. At each compared pair of retained type links, including the initial pair,
   FSV SHALL request exactly one `TypeLinkComparison` event before its action.
   It SHALL retain the current walk's actual and expected type identities,
   existing zero-based link ordinal and occurrence's argument-rooted path.
   A denied event SHALL prevent the equality helper from running and retain
   the caller's cumulative successful spend.
2. For paired `Int` links, FSV SHALL pass the borrowed expected and actual
   `IntegerInterval` values, in that order, with the caller's `Bounds` to
   QExact's bounded interval equality operation. For
   paired `Rational` links, it SHALL pass borrowed expected and actual
   `RationalDomain` values in the same order. Their expected-first endpoint
   order, 4/8 endpoint checks, finite comparison/storage envelope and cancellation points belong
   to [QExact FR-381](ix://agent-ix/filament-exact/FR-381). FSV SHALL NOT use
   unbounded `ValueType` equality or duplicate the numeric comparator.
3. A completed `true` SHALL continue the membership walk; a completed
   `false` SHALL return the established invalid-type cause at this type-link
   locus. A kernel size, cancellation, capacity or actual allocation stop SHALL
   remain distinct from invalid type and traversal `Limit`, retaining the
   kernel's typed position/request/cause and this same rooted locus. FSV SHALL
   charge the initiating event once, including on a helper stop; limb
   steps and post-helper cancellation boundaries SHALL add no logical event or
   evaluator debit. The QSpec public consumer SHALL project an over-B stop as
   its `supplied.numeric_magnitude_bits` limit cause on the charged
   `type-comparison` event, distinct from supplied work-budget exhaustion.
4. If the initiating supplied invocation has no configured B from the
   authoritative carrier, FSV SHALL retain `UnsupportedHelper::NumericDomain` at the
   type-link locus after the permitted `TypeLinkComparison` event and before
   numeric equality. FSV's direct API SHALL NOT invent a default. A work
   denial or cancellation at that event keeps the
   [FR-109](./FR-109-bound-supplied-value-traversal.md) precedence.
5. The caller SHALL reuse its original budget and cancellation handle through
   nested Option and Collection type chains and later arguments. FSV SHALL
   preserve `no_std` and its unsafe prohibition. Decimal and nonnumeric type
   comparisons retain their separately owned contracts.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-117-AC-1 | In Option and Collection chains with paired Int or Rational links, the independently enumerated event sequence charges exactly one `TypeLinkComparison` for each compared pair, passes expected then actual to the helper, and retains the correct argument-rooted, zero-based link locus. At N-1 the denied event prevents helper entry; at N it can enter. | Test |
| FR-117-AC-2 | With the caller's `integer_bits` limit L, equal retained domains continue and a completed unequal domain returns invalid type at the compared link. At L >= 1, every endpoint of L bits completes; an endpoint of L + 1 bits on either side stops with the kernel `ValueLimit` of `IntegerBits` naming L and the measured bits at the rooted locus, never unequal or supplied work-budget exhaustion. With L = 1, zero-valued endpoints (one bit) complete; with L = 0 they stop. | Test |
| FR-117-AC-3 | Pre-cancellation and cancellation during an admitted longest numeric comparison return the original cause at the link locus before another step/result; cumulative successful spend equals the independently enumerated prior events plus the one initiating event. A reachable kernel capacity or actual allocation denial retains its typed request and locus. | Test |
| FR-117-AC-4 | Without a configured caller B, a permitted paired numeric type link returns `UnsupportedHelper::NumericDomain` at its rooted locus after one type-link event, without equality work. Event denial and cancellation from the caller's original `Cancel` retain their established precedence; FSV's direct API introduces no numeric default. | Test |
| FR-117-AC-5 | Inspection verifies that the FSV call invokes the separate QExact FR-381 equality operation, applies one authentic B to all 4/8 endpoints, and neither falls through to unbounded `ValueType` equality nor copies borrowed-limb algorithms. | Inspection |

## Dependencies

- [FR-109](./FR-109-bound-supplied-value-traversal.md) owns the supplied
  logical event, phase budget, cancellation, locus and general failure rules.
- [QExact FR-381](ix://agent-ix/filament-exact/FR-381) owns the separate retained
  numeric type equality kernel. [QExact FR-380](ix://agent-ix/filament-exact/FR-380)
  qualifies numeric *value* membership, whose three/six operands do not cover
  these four/eight retained type endpoints.
- [QSpec FR-323](ix://agent-ix/filament-specification/FR-323) now owns the
  published `supplied.numeric_magnitude_bits` carrier, its 4096-bit omitted
  caller default, zero-as-one rule, charged `type-comparison` boundary and
  expected-first endpoint order. QSL-779 owns supplying that configured B to
  FSV and projecting the public result. Until FSL supplies B and the QExact
  helper is available, FSV's direct no-B type-link path stays NumericDomain
  unsupported.

## Status

SPEC CANDIDATE; implementation and acceptance tests are unrun.
