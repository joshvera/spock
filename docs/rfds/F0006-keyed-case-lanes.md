# F0006 - Guard cases in lanes on separate keys (exploration)

- Feature Name: `keyed_case_lanes`
- Status: Exploration, staged. Stage 1 needs nothing new and may close it; nothing is built
  unless stage 2's pre-registered rule passes.
- Number: F0006 (fork-only)
- Author: Josh Vera (drafted with Claude; nothing here is measured beyond what F0004's
  Evidence reports)
- Start Date: 2026-12-06
- Builds on: [F0004](F0004-concurrent-drivers.md) (lanes, clocks, the barrier, probes),
  [F0001](F0001-fork-extensions.md) (guard cases). Related:
  [F0002](F0002-action-footprints.md) (static footprints), which this exploration does not
  need.

## Summary

F0004 runs random walks in lanes and keeps the generated guard cases at `k = 1`, because a
guard case aims at a state its prefix builds and other lanes change that state: on the bank
store the balance-dependent guard cases were as expected in 0-6% of runs at `k = 4`.

This document asks whether guard cases can come back into lanes if each run puts together
only cases on separate keys, so each case keeps its state and its last input, given after
the barrier, is judged where it aims. The question is not whether that can be built but
whether it finds anything F0004 doesn't. It is answered in two stages, set out here before
anything is built. Stage 1 runs F0004 as specified on a model and implementation chosen to
favour this idea; if walks already catch the bugs, the document closes there.

It was first drafted to wait for F0002's static footprints, bound to argument values. That
binding is a non-goal of F0002, and its other consumers don't need it, so this exploration
takes the keys from the cases themselves instead (Grouping), and no longer waits on F0002.

## What it could catch, and what it can't

Separate keys remove every conflict the model knows about. The bugs F0004's walks caught
(lost update, overdraft, torn transfer) need two inputs on the same account, so a grouping
by key never shows them; walks stay the tool for those.

What is left is the class where inputs the model calls independent interfere in the
implementation:

- **Shared structure under independent keys.** A lock-striped table whose stripe holds
  state of its own (a count, a free list), a hash map that resizes while two keys are
  written, a record sharing a page with another.
- **Global state the model doesn't have.** An id allocator, a total cache, a quota, a pool
  of holds, read by a guard.
- **Guard-only interference.** The bank store's `leaked_hold`, moved off the account: a
  `pending` counter per stripe instead of per account, so a transfer on A can leak a hold
  that refuses a transfer on C.

For such a bug a guard case adds something walks don't: it brings a key to the exact state
where one require decides, and its last input tests that decision after other keys'
prefixes ran beside it. A walk reaches those boundary states only by chance, and its
barrier probes run from wherever the walk ended.

These are ordinary data races, so implementation-level tools (ThreadSanitizer, `loom`, a
stress test with assertions) are the baseline any arm must beat, not just F0004.

**The non-interference oracle.** With keys truly separate, a case that is as expected alone
(`1 fresh`) and missed in a group shows the implementation coupling keys the model keeps
apart, even when `spock trace` passes every run. If the grouping is right, a miss is a
finding; if not, it is a grouping bug, which the run record must let a reader tell apart
(each case's keys are in it).

## Grouping

A case is concrete: its inputs are fixed values. Its *keys* are the values of the
arguments the rig declares as keys (`Account` for the bank), over all its inputs, plus
every key whose value changes along its witness in the model, plus every key if any input's
guard or update ranges over the whole domain (the bank's `audit()` reads every account, so
it conflicts with every case). Two cases conflict if their keys meet. A run takes a set of
pairwise non-conflicting cases, deals them to `k` lanes, gives the prefixes under F0004's
clocks, and after the barrier gives each last input alone, refused ones first, then F0004's
probes. Cases with an empty prefix aim at the initial state and are left out.

The declaration is the rig's claim, as the driver contract is: a wrong one shows as misses,
never as a wrong verdict, since `spock trace` judges the run as F0004 does whatever was
grouped.

## Stage 1: does F0004 already catch the class?

On a model and implementation meeting the conditions below, with the class bugs seeded,
run F0004 as specified (walks plus probes, cases at `k = 1`) and the implementation-level
baseline, at `k` = 2 and 4, 100 seeds each.

- **Model and implementation:** at least four keys, at least two balance-dependent guard
  cases per key whose keys are that key alone, and an implementation with one of the shared
  structures above. The bank store at four accounts over a striped store is the candidate;
  its two-account version doesn't qualify, since every one of its seven cases touches A
  (`audit()` reads both accounts).
- **Bugs:** three of the class (one stripe-state bug, one global-counter guard, one
  guard-only leak), each written by someone other than the author of the grouping (another
  thread, given only the store and the class description), or taken from a real report of a
  striped or sharded store. F0004's four seeded bugs on the same keys are controls.

**Rule, set before the run.** If F0004 catches every class bug in at least 5 of 100 seeds at
`k = 4`, in each of two reruns, this document closes: walks suffice. Otherwise stage 2.

## Stage 2: arms against F0004

Each arm runs at `k` = 2 and 4, 100 seeds, two reruns, with the same budget of driver calls
per run as arm A (its walk inputs plus probes), cutting groups or walks to fit:

- **A:** F0004 as specified.
- **B:** cases grouped by key, as above, then probes.
- **C:** one guard case in lane 1, and in the other lanes walks restricted to inputs whose
  declared keys are not the case's. Needs no grouping, only the key declaration.
- **D:** A with walks biased toward guard boundaries: each lane draws, with probability 1/2,
  among inputs whose require holds by at most one unit in the state the lane last saw (its
  own line's `Shown` and the barrier's), else uniformly. Needs no keys at all.

A catch is a failed run (a line no behavior matches, or a failed refusal), attributed to a
case's last input, a probe, or a lane line. For B and C a *miss* of a case that is as
expected in its own `1 fresh` runs also counts, as the non-interference oracle, reported
apart.

**Rule, set before the run.** An arm passes if, for at least one class bug, it catches it in
at least 5 more of 100 seeds at `k = 4` than A does, in each rerun, without any control bug
or correct run failing more often than under A. Of the arms that pass, the cheapest (D, then
C, then B) is specified in a feature RFD that replaces this document; the baseline's result
is reported beside it, and if the baseline catches the same bug in every seed, the feature
RFD has to say what Spock adds (the model's verdict, a shrinkable case) or not be written.
If no arm passes, this document closes and F0004's choice stands.

A positive result shows the arm catches bugs of a class chosen to suit it, on one store;
the feature RFD names that limit. A negative one closes the question for the class.

## Costs, if B were built

- A grouping step in the harness (greedy colouring of the conflict graph), and the aim
  outcome and refused-first ordering F0004 dropped.
- A key declaration per rig, and the rule that a wrong one shows only as misses.
- Fewer cases per run as models share state: a guard over a whole map conflicts with every
  case.

## Alternatives already rejected

- **Cases in lanes on a shared store** (F0004's earlier draft): measured; aim falls to
  0-6% for balance-dependent guards.
- **A store per case:** nothing overlaps, so nothing is tested beyond `k = 1`.
- **Static key-grain footprints** (F0002 bound to arguments): sound where the declaration is
  a claim, but F0002 lists the binding as a non-goal, no other consumer needs it, and a
  concrete case can give its keys directly.
- **Partial-order reduction from footprints** in Slice 3's search: dropped from F0002 by
  measurement (the ideal saving on the widest testbed run was 4.55x).

## Open questions

1. Who writes the striped four-account store and the class bugs, so the bugs are blind to
   the arms.
2. Whether D's "holds by at most one unit" generalizes past integer guards; if not, D is a
   bank-store heuristic and is reported as such.
