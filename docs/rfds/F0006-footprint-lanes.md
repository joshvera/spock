# F0006 - Guard cases in lanes, grouped by footprint (exploration)

- Feature Name: `footprint_lanes`
- Status: Exploration, not to be built. It runs only after [F0002](F0002-action-footprints.md)
  merges, and only if its entry conditions below hold.
- Number: F0006 (fork-only)
- Author: Josh Vera (drafted with Claude; nothing here is measured beyond what F0004's
  Evidence reports)
- Start Date: 2026-12-06
- Builds on: [F0004](F0004-concurrent-drivers.md) (lanes, clocks, the barrier, probes),
  [F0002](F0002-action-footprints.md) (read and write sets), [F0001](F0001-fork-extensions.md)
  (guard cases)

## Summary

F0004 runs random walks in lanes and keeps the generated guard cases at `k = 1`, because a
guard case aims at a state its prefix builds and other lanes change that state: on the bank
store the balance-dependent guard cases were as expected in 0-6% of runs at `k = 4`.

This document asks whether guard cases can come back into lanes if each run puts together
only cases whose footprints are disjoint: no case writes what another reads or writes. Each
case then keeps its state, and its last input, given after the barrier, is judged where it
aims. The question is not whether that can be built (F0002 gives the sets) but whether it
finds anything F0004 doesn't. It answers with one experiment, set out here before anything
is built, whose result either specifies the feature or closes it.

## What it could catch, and what it can't

Disjoint footprints remove every conflict the model knows about. The bugs F0004's walks
caught (lost update, overdraft, torn transfer) need two inputs on the same account, so a
footprint grouping never shows them; walks stay the tool for those.

What is left is the class where inputs the model calls independent interfere in the
implementation:

- **Shared structure under independent keys.** A lock-striped table whose stripe holds
  state of its own (a count, a free list), a hash map that resizes while two keys are
  written, a cache line or page shared by two records.
- **Global counters the model doesn't have.** An id allocator, a total-balance cache, a
  sequence number, a quota, a pool of connections or holds, read by a guard.
- **Guard-only interference.** The bank store's `leaked_hold`, moved off the account: a
  `pending` counter per stripe instead of per account, so a transfer on A can leak a hold
  that refuses a transfer on C.

For such a bug a guard case adds something walks don't: it brings a key to the exact state
where one require decides, and the probe after the barrier tests that decision with other
keys' prefixes having run beside it. A walk reaches those boundary states only by chance,
and its barrier probes run from wherever the walk ended.

## Entry conditions

The experiment starts only when all three hold. If any doesn't within the fork's current
plan, this document is closed as not pursued, with the reason.

1. **F0002 has merged with a consumer of its own** (its rule: the pass merges only beside a
   shipped consumer; guard lints were chosen first). F0006 is not a reason to build F0002.
2. **Key-level sets.** F0002 gives field-level sets with each write's update path. Grouping
   needs them per input, with the argument values bound: `deposit(A, 1)` writes `bal[A]`,
   not `bal`. That is evaluating each path's key under the input's arguments, plus the
   domains a guard quantifies over (an `any` or a `forall` over accounts reads every key).
   If a model's guard cases mostly read whole fields, no two are disjoint, and the
   experiment can't run on it.
3. **A model where it could work:** at least four keys, at least two balance-dependent
   guard cases per key whose case footprints stay within that key, and an implementation
   with one of the shared structures above. The bank store's two accounts don't qualify:
   all seven of its cases touch A. Candidates: the bank spec at four accounts with a striped
   store, or a key-value store with per-key guards (compare-and-set, a per-key quota) over
   a resizing map.

## The grouping

A case's footprint is the union, over its inputs, of each input's bound read and write
sets, plus its last input's guard reads (F0002's G). Two cases conflict if either writes
what the other reads or writes. A run takes a set of pairwise non-conflicting cases, deals
them to `k` lanes, gives the prefixes in lanes under F0004's clocks, and after the barrier
gives each last input alone, refused ones first, then F0004's probes. Cases with an empty
prefix aim at the initial state, which only `k = 1` keeps, and are left out.

The previous F0004 draft's aim outcome comes back for these runs: a case whose last input
didn't get its expected outcome is *missed*, never green, reported apart from verdict
failures. With disjoint footprints a miss is itself a finding: either the footprint was
wrong (a soundness bug in F0002) or the implementation coupled independent keys.

That second reading is a cheap oracle worth stating on its own: if F0002's sets are sound,
a case that is as expected at `1 fresh` and missed in a disjoint group shows interference
the model forbids, even when `spock trace` passes.

## The experiment

Arms, at `k` = 2 and 4, 100 seeds each, one model meeting entry condition 3:

- **A:** F0004 as specified: walks in lanes, probes after the barrier, cases at `k = 1`.
- **B:** footprint-grouped cases in lanes, as above, with probes.
- **C:** a cheaper alternative needing no grouping algorithm: one guard case in lane 1 and
  a background walk in the other lanes, restricted to inputs whose bound footprints are
  disjoint from that case's. It needs only the per-input sets.
- **D:** A, with walks biased toward guard boundaries (each draw prefers an input the
  model enables in the current state with a require one step from false). Also needs no
  grouping, and no footprints at all.

Seeded bugs, written down before the run: three from the class above (one stripe-state
bug, one global-counter guard, one guard-only leak), plus F0004's four on the same keys as
a control that B should not catch.

**Rule, set before the run.** B is specified (a feature RFD replaces this document) only if,
for at least one class bug, B catches it in at least 5 of 100 seeds where each of A, C and
D catches it at most once, and B's guard cases are as expected in at least 80% of runs at
`k = 2` and no more than 5 points below their own `1 fresh` rate. If C or D meets the same
bar, the cheapest arm that does is specified instead. If none does, this document closes,
and F0004's choice stands.

## Costs, if it were built

- A grouping step in the harness (greedy colouring of the conflict graph), and the aim
  table and refused-first ordering F0004 dropped.
- Footprint soundness becomes part of the verdict: an unsound set makes a correct run miss,
  and an unsound set the other way hides a conflict. F0002's sets are may-sets, sound when
  too large, which here means fewer cases per group, never a wrong verdict.
- Fewer cases per run as models share fields: a guard over a whole map conflicts with
  every case.

## Alternatives already rejected

- **Cases in lanes on a shared store** (F0004's previous draft): measured; aim falls to
  0-6% for balance-dependent guards.
- **A store per case:** nothing overlaps, so nothing is tested beyond `k = 1`.
- **Partial-order reduction from footprints** in Slice 3's search: dropped from F0002 by
  measurement (the ideal saving on the widest testbed run was 4.55x).

## Open questions

1. Whether the key-level binding belongs in F0002's pass or in the harness.
2. Whether a guard over a quantified domain (every account) should make a case conflict
   with all others, or be split per key where the require allows.
3. Which candidate model, and who writes its striped implementation.
