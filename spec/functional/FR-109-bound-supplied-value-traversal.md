---
id: FR-109
title: "Bound supplied-value membership with its own traversal budget"
type: FR
relationships: []
---
# FR-109: Bound supplied-value membership with its own traversal budget

## Description

When a caller checks a supplied runtime value against its expected type,
`filament-semantic-value` SHALL use a caller-owned cumulative supplied-membership
budget and return a typed admission-phase result, distinct from authored
declaration admission and semantic evaluation.

## Inputs

- A borrowed admitted `TypeEnvironment`, expected type, and supplied value.
- The caller's already-spent supplied-membership budget, configured logical-work
  ceiling, and original cancellation handle.
- Source-backed input and cost bounds for each indivisible helper reached by
  that membership path.

## Outputs

- Completed membership, with the cumulative successful work retained.
- Or a typed supplied-admission failure: invalid value/type, reached traversal
  ceiling, cancellation, measured worklist allocation denial, or capacity/size
  failure.

## Behavior

1. The supplied-membership interface SHALL borrow the expected type and value
   and accept the caller's mutable budget and cancellation handle without an
   evaluation context. Nested calls and subsequent arguments in the same
   supplied-admission invocation SHALL reuse that budget and handle. The traversal SHALL NOT instantiate a replacement budget or cancellation handle.
2. When a logical event below is requested, the traversal SHALL poll the original
   cancellation handle and request one unit from its supplied-membership
   budget. Successful work SHALL increase cumulative spend once. A denied
   event SHALL retain successful spend without performing the event or
   consuming its requested unit. Zero SHALL mean no available units.

| Event | Unit and boundary | Ownership |
| --- | --- | --- |
| Value visit | One actual occurrence visited to check its runtime kind and supplied membership. Repeated occurrences are separate visits. | Supplied membership. |
| Type comparison | One compared pair of type-chain links, including the initial expected/actual pair. An entry that compares that pair is this event, not an additional entry charge. | The phase that initiates the comparison. |
| Child scheduling | One actual child/payload occurrence scheduled for a required membership visit. No event exists for an unvisited child whose construction custody is trusted. | Supplied membership. |
| Descriptor query | One logical lookup in the admitted environment or ranked member shape, before its helper runs. Its internal comparison cost is governed by the helper bounds below. | The phase that initiates the lookup. |

3. The traversal SHALL charge the same logical event when a cache supplies its
   result. A cache SHALL NOT change the event count or first denied event for
   identical input, type environment and initial budget. Helper-internal limb
   and search comparisons SHALL NOT become semantic evaluation charges.
4. Membership SHALL retain the released construction-custody boundary:
   admitted Option, Composite and Collection values are checked against their
   retained type/declaration without inventing a complete descendant
   revalidation walk. Where the owning union contract requires payload
   membership or reference visits, the traversal SHALL perform those visits
   through the same cumulative budget. This requirement SHALL NOT create a
   union declaration shape or member API absent from its owning contract.
5. When an indivisible helper is requested, the supplied-membership path SHALL
   establish its actual input-size bound, finite comparison/arithmetic and
   temporary-storage bound, and cancellation-response boundary from the
   authoritative helper implementation. The supplied-membership interface SHALL NOT invoke an input-unbounded helper
   behind a nominal one-unit descriptor or scalar check. The implementation SHALL qualify those premises for the helper families in the table below
   before claiming that path satisfies this requirement. The implementation SHALL treat missing qualification as an implementation
   dependency without manufacturing an invalid-value or limit result.
6. A helper used by both conversion and supplied membership SHALL receive one
   explicit initiating phase owner. A membership-triggered type comparison or
   query SHALL consume the supplied-membership budget once; a
   conversion-triggered operation SHALL consume the conversion owner's
   budget once. Passing through the helper SHALL NOT debit both. Replay's final
   supplied-membership check SHALL use the same admission budget as its other
   admission checks. FSL owns conversion-node accounting, phase ceilings and
   consumer projection.
7. A traversal-limit failure SHALL preserve typed supplied-admission phase,
   configured ceiling, successful cumulative spend, next requested amount and
   logical event/locus. Cancellation SHALL have its own typed classification.
   Invalid input SHALL retain its membership cause and locus. The supplied-membership interface SHALL NOT project these results as an
   evaluated `FunctionCall`, authored-declaration failure, or fabricated semantic result.
8. When traversal-worklist storage growth is requested, the traversal SHALL use fallible
   reservation and checked size arithmetic. An actual allocator denial SHALL
   retain the request and its native byte/additional-element unit; overflow SHALL have a distinct capacity/size classification. A stopped traversal SHALL publish no partial admission result.
   When an attempt is retried with its denied next unit available or its storage
   denial removed, the traversal SHALL use the same membership rules.
9. The supplied-membership API SHALL preserve the crate's `no_std` and unsafe
   prohibition. It SHALL NOT copy kernel/container algorithms to simulate
   hidden helper counters, change semantic evaluation accounting, raise a
   consumer allowance, reset successful counters, or bypass admission.
10. When a supplied run is constructed, its path arena SHALL take a distinct process-local
    identifier. If that identifier space is exhausted, construction SHALL return
    an admission-phase capacity stop requesting one `ArenaIdentifiers` unit,
    with zero work consumed and no parameter, event, locus, arena or token.
    This is separate from traversal-worklist storage denial and checked-size
    overflow. A scoped, nonescaping path walk SHALL use its reserved identifier
    without consuming the process counter or sharing tokens with issued arenas.
11. When a supplied argument is walked, the supplied walk SHALL admit an
    unavailable sequence occurrence (a position that was observed but carries
    no value) as an element of a `Sequence` collection at any position without
    comparison with the declared element type. In every other collection kind, in any other
    position and at the root, the supplied walk SHALL refuse it with the
    existing wrong-kind cause at that locus. Ordinary elements of a sequence are
    still compared with the declared element type. This rule is limited to the
    supplied-argument route; object-closure attribute admission still refuses
    the marker (FR-106-AC-15).
12. When a value is checked under the caller's kernel bounds against a declared
    numeric domain (a Decimal domain in the supplied walk, an integer or rational
    carried-quantity carrier in the ordinary walk, or an equality operand's
    integer interval), the check SHALL charge
    only the checked value's own parts (the integer, the
    rational numerator and denominator, the Decimal authored and normalized
    coefficients) to the caller's kernel `integer_bits` limit.
13. The declared domain endpoints SHALL NOT be checked against the caller's
    kernel value limits (FSpec TC-185 D15, D16, D20): they belong to the
    admitted declaration. After the value's parts pass, the comparison's bit
    ceiling SHALL be the larger of the caller's `integer_bits` and the
    endpoints' own bits, and the check SHALL keep every other caller limit, the
    storage budget and the original cancellation handle unchanged. B still bounds the value and
    every endpoint as the helper table states.

### Helper qualification table

These are cost premises, not extra logical-work charges or new input ceilings.
`B` denotes the largest admitted magnitude bit length of the involved integers;
`E` denotes admitted enum variants; `T` denotes compared type links; `R` denotes
registry entries; `A` denotes retained ancestors. Each premise must identify the applicable
caller/admission input bound and the helper operation it constrains.

| Helper family | Released source behavior and finite-cost premise | Cancellation/storage qualification |
| --- | --- | --- |
| Fixed identity/kind | Boolean/Integer kind, Float width, Quantity unit, Composite key and reference identity compare fixed-size retained data. | Poll before and after the helper; no input-sized temporary materialization. |
| Integer interval | At most two integer comparisons. The BigInt comparison checks signs/lengths then at most the larger operand limb count, bounded conservatively by B. | Establish the bound for value and both interval endpoints; poll before and after. No numeric semantic charge. |
| Rational domain | At most four integer comparisons over numerator/denominator and interval endpoints; this released membership path does not cross-multiply rationals. | Bound every operand's magnitude, not merely the supplied numerator; poll before and after. |
| Enum member | Ranked lookup scans at most E retained variants and compares fixed-size variant identities. | Establish E from the admitted shape; a cache hit retains the logical query event. Poll around the bounded helper. |
| Nested retained type | At most T type-chain link comparisons; leaf comparisons include any input-sized retained enum/numeric data. | Charge type links through the bounded interface; bound leaf data separately. No outer one-event substitution for an entire unbounded type chain. |
| Reference conformance | The retained ancestry path uses registry lookups and a binary search over at most A ancestor positions; registry size is R. | Establish finite lookup-comparison bounds from the authoritative container implementation and actual admitted R/A. Poll around each bounded helper. A nominal query does not prove internal cost or cancellation latency. |
| Decimal domain | The authoritative `DecimalType::try_contains` helper borrows the normalized coefficient `c` and interval endpoints `lo,hi`. On a scale-admissible path, let `b = max(bits(c), bits(lo), bits(hi))`, counting zero as one bit, and let `k` be the actual nonnegative coefficient-alignment shift. The caller SHALL establish admitted `B >= b` and `S >= k` before invoking it. With `L_B = ceil(B / 32)`, [exact-kernel FR-372](ix://agent-ix/filament-exact/FR-372) bounds the two endpoint comparisons by `2 × (min(S,B) + 2) × L_B` limb steps and one live fallible scratch request of at most `4 × L_B` bytes. A scale refusal completes without scratch. | The helper polls the original cancellation handle before allocation, after successful allocation, before each limb step and before completion; allocation/release are indivisible calls with no wall-clock guarantee. Checked layout capacity, actual scratch-allocation denial and cancellation retain distinct typed causes. The FSV caller SHALL preserve those causes and the supplied-admission locus, with no additional logical event or evaluator debit. The caller SHALL NOT infer `B` or `S` from a default or substitute a smaller bound for `c`, either endpoint or the actual shift. |
| Sealed union payload/descriptor | The public union declaration/member shape and supplied walk are implemented. The retained member position count bounds payload visits and worklist scheduling. A finite descriptor-lookup cost bound is not yet established: the shape, final-key and member ordered-index lookups and `UnionMember` equality over the member identifier still need inspection against admitted registry and identifier bounds. | Poll at the descriptor event and after the lookup; reserve worklist capacity before scheduling payloads. The 10,000-link Tree N/N-1 test verifies logical event accounting, not the remaining helper premises or FSL consumer limits. |

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-109-AC-1 | A source-enumerated supported membership fixture requiring N logical events completes at N and fails at N-1 before the last event, retaining supplied-admission phase, configured N-1, successful spend N-1, next amount one and the actual denied event/locus. Zero denies the first event. No denied event is performed or spent. | Test |
| FR-109-AC-2 | Two arguments and a nested comparison share one already-spent budget. The second argument's denial identifies cumulative spend including the first and nesting; neither argument nor helper resets the budget. Warm and cold caches have identical logical counts and first-denial records. | Test |
| FR-109-AC-3 | Cancellation through the caller's original handle stops the next permitted response boundary with typed cancellation, no further traversal events and no replacement handle. Cancellation is not reported as work exhaustion or invalid input. | Test |
| FR-109-AC-4 | Invalid kind/type and member/payload failures permitted by the owning supported-family contracts return their typed membership cause and locus, never a partial admission. Released nested construction custody is preserved; a helper cannot manufacture extra payload visits. | Test |
| FR-109-AC-5 | An actual fallible supplied-worklist reservation denial reports its measured request and native unit; checked-size overflow has its own classification. Neither becomes a traversal limit, declaration-storage failure or invalid value. Retry after removing the denial yields the same membership outcome. | Test |
| FR-109-AC-6 | The supplied-membership path in `src/supplied_membership.rs` charges each reachable logical event once to the caller's cumulative supplied-admission budget and passes the original budget and cancellation handle through shared helpers. It neither debits a conversion budget nor constructs an evaluation context or evaluated `FunctionCall` result. A denied event retains the successful supplied spend and its typed admission locus. | Test |
| FR-109-AC-7 | Each claimed supported helper path has a source-backed input bound, finite comparison/arithmetic and temporary-storage bound, cancellation response boundary and fallible storage route where needed. Decimal caller qualification establishes admitted `B >= max(bits(c), bits(lo), bits(hi))` and `S >=` the actual alignment shift and uses the authoritative fallible kernel helper; the implemented union path still requires inspection of its helper premises. Logical-event totals alone do not establish helper premises. | Inspection |
| FR-109-AC-8 | An integrated Decimal membership call at its owning value-visit event preserves one cumulative supplied budget and original cancellation handle. With source-backed `B,S`, reachable inclusive membership, nonmembership, N/N-1 and cancellation retain the owning phase/locus without a fifth helper event, per-limb debit or partial admission. A separate FSV projection test passes constructed typed kernel capacity and allocation failures through the same production error mapping and checks their distinct supplied-admission causes and rooted locus; actual kernel failure mechanisms are verified by exact-kernel TC-920, not claimed reachable through the public FSV call. A caller lacking either admitted bound does not claim Decimal support or choose a numeric default. | Test |
| FR-109-AC-9 | At the process arena-ID boundary, the last issuable identifier creates one ordinary arena and the next and later requests return the same one-unit `ArenaIdentifiers` capacity error without reusing an ID. The supplied-run constructor maps that error to admission phase with zero consumed work and no parameter, event or locus; no run, arena or token escapes. An internal counter-controlled test exercises the production construction and mapping paths without mutating the process counter or claiming a public exhaustion trigger. | Test |
| FR-109-AC-10 | A supplied argument whose `Sequence` holds an unavailable occurrence at the first, a middle, the last or several positions, or only that occurrence, is admitted. The same occurrence as an element of a Set, as an Option payload or as the root value is refused with the wrong-kind cause at its locus. A sequence also holding an element of the wrong kind is refused at that element. Walked as an object-closure attribute, the same sequence is still refused. | Test |
| FR-109-AC-11 | A `MembershipPathArena` leases the capacity of its retained nodes from the invocation's storage budget before each growth, and the lease outlives the admitting call: the budget's live bytes equal the arena's retained bytes after the call returns, a second admission on the same budget respects them, a denied growth publishes no node and keeps the admitted prior capacity, and dropping the arena releases the lease. | Test |
| FR-109-AC-12 | Under `integer_bits` L, a value of at most L bits checked against a domain whose endpoints need more than L bits is admitted when inside the domain and refused as out of domain otherwise, and never stops on an endpoint under `integer_bits`, on each route that checks it under the caller's kernel bounds: a Decimal domain in the supplied walk, integer and rational carried-quantity carriers in the ordinary walk, an integer carried-quantity carrier in the supplied walk, and an equality operand's integer interval. A value part of L + 1 bits on those routes stops with the kernel `IntegerBits` value limit naming L and L + 1. The ordinary walk's Decimal domain never stops on an endpoint under `integer_bits` either. B bounds both rational numerator and denominator endpoints in the supplied walk, reporting the corresponding typed operand in numerator-then-denominator endpoint order. | Test |

## Dependencies

- [FR-108](./FR-108-report-registry-allocation-failure.md) owns authored
  declaration/registry storage failure. This supplied-runtime carrier does not
  revise that requirement or its implementation.
- [FSL FR-321](ix://agent-ix/filament-spec-language/FR-321) owns public supplied
  union admission; [FSL FR-322](ix://agent-ix/filament-spec-language/FR-322) owns
  semantic evaluation. The event/API contract must align with QSL-681 before
  consumer implementation.
- [FSL FR-098](ix://agent-ix/filament-spec-language/FR-098) retains ownership of
  per-argument converted-node and occurrence bounds, without evaluator debit.
  This requirement does not reinterpret converted nodes as membership events.
- [FSL FR-486](ix://agent-ix/filament-spec-language/FR-486) owns the evaluator
  evaluation-context control, conversion phase allocation, and
  `FunctionCall` projection formerly combined in FR-109-AC-6. FSV retains the supplied-budget and typed-projection portions.
- FSL owns `supplied.admission_work_units`,
  `supplied.conversion_work_units`, defaults and public typed phase projection.
  The authoritative runtime request/result envelope is owned by
  [QSpec FR-323](ix://agent-ix/filament-specification/FR-323). FSL owns consumer
  projection and QSL-675 sequencing. Any needed phase-carrier amendment
  remains pending; no wire/transport declaration is created here.
- FSV's existing `TypeEnvironment::admits` is bool-only; its authored-declaration
  work budget is distinct from the supplied traversal contract. The exact-kernel
  [FR-372](ix://agent-ix/filament-exact/FR-372) fallible Decimal helper is available;
  IR-719 delivered the FSV bounded Decimal caller with an explicit magnitude
  bound, a declared-minimum-scale-derived alignment bound, typed cause/locus
  projection and integrated controls. The caller introduces no fifth
  helper-entry event or numeric default. The public union declaration/member
  API and supplied walk are implemented; helper qualification remains subject
  to the source-backed bounds above.
- QSL-681 owns the paired authoritative carrier amendment and consumer phase
  contract. Implementation awaits their merge and confirmation of the resulting
  public behavior; this requirement does not assume those amendments are delivered.

## Status

SPEC DRAFT; the fallible exact-kernel Decimal helper and FSV bounded-numeric
supplied-admission caller are implemented. Non-ignored FSV tests traced to
FR-109-AC-1 through FR-109-AC-5 execute in the default run;
`supplied_path_arena_growth_probe_10k` is an ignored resource probe outside
that run. The integrated Decimal controls traced to
FR-109-AC-8 for cumulative N/N-1 and zero budgets, membership and size
outcomes, cancellation and typed resource-error projection also execute. Exact-kernel
TC-920 owns the actual scratch-denial and checked-capacity mechanisms. The
union descriptor helper premises still need inspection under FR-109-AC-7.
FR-109-AC-6 is PLANNED for a direct FSV test of the newly narrowed supplied-caller contract; no existing tag is credited to that complete criterion. No numerical default is selected by this FSV requirement. Research predictions
are not qualified defaults, event-table evidence or runtime acceptance results.
FR-109-AC-9 has FSV-internal constructor and mapping controls in
`src/supplied_membership.rs` and `src/supplied_stop.rs`. They use a private
counter to exercise the final issuable ID, repeated capacity failure, scoped
token separation and the admission-phase supplied-run stop without changing
the process counter. Exhaustion still requires that process-local counter to
reach its limit; no public injection seam or downstream FSL→IR→RT trigger is
claimed.
