# F0006 - Guard cases in lanes on separate keys (exploration)

- Feature Name: `keyed_case_lanes`
- Status: **Stage 1b met its rule; a feature RFD for (b) is warranted, as a complement to
  walks** (2026-12-07, Stage 1b result). Not built yet.
- Number: F0006 (fork-only)
- Author: Josh Vera (drafted with Claude; nothing here is measured beyond what F0004's
  Evidence reports)
- Start Date: 2026-12-06
- Builds on: [F0004](F0004-concurrent-drivers.md) (lanes, clocks, the barrier, probes),
  [F0001](F0001-fork-extensions.md) (guard cases). Related:
  [F0002](F0002-action-footprints.md) (static footprints), which this exploration does not
  need.

## Outcome so far

Stage 1 ran in conformance-testbed's `crates/drivers/striped`. Its `PREREG.md` was
committed before any class bug existed, and another agent wrote the bugs from `store.rs`
alone. Caught at `k = 4`, out of 100 seeds, in two reruns:

| Bug | F0004 (walks + probes) | Same walks + internal assertions |
|---|---|---|
| `stale_row` (shared stripe state) | 71, 72 | 98, 99 |
| `total_guard` (guard reading a stripe total) | 14, 19 | 100, 100 |
| `held_leak` (leaked reservation, same key) | 5, 6 | 90, 89 |

The rule's letter was met, but only through the baseline. An adversarial review (Fable,
2026-12-06) found that stage 1 does not test (b):

- **(b) was never run.** The two arms share one input strategy (walks) and differ only in
  oracle, so the baseline's win belongs to its assertions, which could run under (b) too.
- **The concurrent budget was unequal.** The baseline put 64 calls in lanes, against 24 for
  F0004, whose 41 probes run alone.
- **`total_guard`'s 100/100 is not a catch of a wrong decision.** The check sees a stripe
  total that lags its balances mid-operation.
- **`held_leak` is a same-key bug, which (b) can't catch by construction.**
- **The model's guards are shallow.** With `CAP = 4`, every guard boundary is two steps
  from init, and a 24-input walk reaches most of them. That erases the gap between walks
  and guard cases that (b) depends on, so the model doesn't meet the "favour this idea"
  condition.
- **Deviations from the pre-registration:**
  - No guard cases were generated, so the per-key case condition wasn't checked.
  - The baseline gate's clause about controls was dropped.
  - The `k = 1` cases were omitted.

What stage 1 does show: assertions on implementation state F0004 can't see catch a lot of
this class. That is an oracle question, on a separate axis from (b); see F0004's Future
possibilities.

## Stage 1b result

Stage 1b ran as pre-registered in conformance-testbed's `crates/drivers/striped`
(`PREREG_1B.md`). An adversarial review followed, then a second, pre-registered check on
fresh seeds, both described below.

**Setup.**
- **Model:** four accounts, `CAP = 8`. Walks reached the deposit cap in 1-2% of runs.
- **Arm B's cases:** 32, the 5 guard cases with a prefix and every renaming of their
  accounts, each confirmed by `spock cases check`.
- **Bugs:** three class bugs, written blind, each coupling accounts the model keeps apart
  and doing harm only near a limit:
  - `hot_mask`: a store-wide "half full" bitmask lets deposits skip the cap check;
  - `floor_cache`: a per-stripe cache of available funds;
  - `slack_cache`: a per-stripe cache of cap headroom.
- **Gates:** on the correct store, every arm had 0 trace failures, 0 misses and 0 assertion
  failures.

**First run** (seeds 1-100, two reruns, `k = 4`):
- B caught `hot_mask` in 10 and 12 seeds, against 0 and 0 for A.
- That met the bar, only just.
- The review found:
  - the reruns share seeds, so they aren't independent;
  - B's packer stopped at the first conflicting case, so most groups ran alone;
  - A is the weakest reasonable walk, since it spreads its inputs over every account.

**Check 2** (seeds 101-200, `k = 4`). B's packer now skips conflicts. A2 is new: walks
confined to a seeded pair of accounts. Seeds caught out of 100, trace column (the
assertions added nothing for the class bugs):

| Bug | A (walks) | A2 (walks on two accounts) | B (keyed guard cases) | C (case + other-key walks) |
|---|---|---|---|---|
| `hot_mask` | 0 | 5 | 21 | 4 |
| `slack_cache` | 0 | 24 | 7 | 9 |
| `floor_cache` | 7 | 1 | 0 | 1 |
| `lost_update` (control) | 69 | 98 | 0 | 92 |
| `overdraft` (control) | 40 | 27 | 0 | 18 |
| `held_leak` (control) | 7 | 13 | 0 | 5 |

**Verdict.** B beats A and A2 by at least 10 on `hot_mask` (21 against 0 and 5). That
meets the rule, so (b) earns a feature RFD. The strategies catch different bugs:

- **Keyed guard cases** reach guard-boundary states that walks rarely reach. `hot_mask` needs
  an account above half the cap while another stripe changes; B's catches are all its
  aimed last inputs, and all came from groups with more than one lane.
- **Concentrated walks** make the same-key overlaps that guard cases on separate keys never
  make. They also catch `slack_cache` best.
- **Uniform walks** (F0004 as specified) are the weakest arm here on everything but
  `floor_cache`.

**What the feature RFD must say.**
- (b) complements walks and never replaces them. B caught nothing that needs two
  operations on one account.
- Its yield is low: about 1 seed in 5 on the one bug it wins.
- It pays only where guards are deep relative to walk length and the implementation shares
  state across keys.
- Grouping is capped by the number of keys.
- One store, and bugs written by an agent of the same model told what class to write:
  real-system evidence (raft-rs, a sharded store) should come before it merges.

**For F0004.** Walks confined to fewer keys beat uniform walks on most bugs here. Weighting
or confining walks is a cheap change to F0004's walks, independent of (b).

## Stage 1b: the deciding test (as pre-registered)

This test is built on the striped crate, as Fable proposed.

- **Model.** Four accounts over two stripes, `CAP = 8`, `n` in 1..=2.
  - The guard boundaries must be rare for walks: on the correct store, at least two guards
    must be reached in under 5% of 24-input walks.
  - A sequential simulation of the walk (2026-12-06, 20,000 runs per configuration) puts
    CAP = 8 inside that bar:
    - a deposit refused at the cap in 1.0% of walks;
    - a transfer refused because the destination is full in 0.9%;
    - any account within one of the cap in 10%.

    The insufficient-funds guard stays common.
  - At `CAP = 16` the walks never reached a boundary, at four or eight accounts.
  - Eight accounts at `CAP = 16` were dropped: about 7·10⁹ states is too many for
    `--cover guards`. Four accounts at `CAP = 8` is 6,561.
  - The rate is measured again on the store before any bug exists.
- **Bugs.** Three, written blind. Each must couple keys the model calls independent, and
  at least two must do harm only at a guard boundary (a fast path, quota, pool or threshold
  consulted near a limit). `stale_row`, `lost_update` and `held_leak` stay as controls.
- **Arms.** Each arm runs twice: with the model oracle alone, and with `check.rs`'s
  assertions added.
  - **A:** walks plus probes.
  - **B:** keyed guard cases with per-key copies, last inputs after the barrier, then probes.
  - **C:** one guard case, with walks on other keys.
- **Budget.** The same total driver calls per seed and the same number of concurrent calls.
  B and C fill their budget with further runs on fresh stores.
- **Gates.**
  - Zero failures on the correct store.
  - For B and C, zero misses on the correct store. B's aim rate is reported; about 100% is
    expected.
- **Rule.**
  - (b) earns a feature RFD if B or C beats A, in the same oracle column, by at least 10 of
    100 seeds at `k = 4`, in both reruns, on at least one class bug.
  - If A with assertions catches every class bug in at least 90 of 100 seeds, and B adds
    nothing in the model-only column, F0006 closes, recording that the oracle matters and
    the input strategy doesn't.
  - Otherwise, the result is reported as inconclusive and F0006 stays open.

## Summary

F0004 runs random walks in lanes and keeps the generated guard cases at `k = 1`, because a
guard case aims at a state its prefix builds and other lanes change that state: on the bank
store the balance-dependent guard cases were as expected in 0-6% of runs at `k = 4`.

This document asks whether guard cases can come back into lanes if each run puts together
only cases on separate keys, so each case keeps its state and its last input, given after
the barrier, is judged where it aims. The question is not whether that can be built but
whether it finds anything F0004 doesn't. It is answered in two stages, set out here before
anything is built. Stage 1 runs F0004 as specified, and an implementation-level baseline,
on a model and implementation chosen to favour this idea; if either already catches the
bugs, the document closes there.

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

In a store written in safe Rust these are atomicity violations, not data races: every
access is synchronised (a `Mutex`, an atomic), and the bug is a check and an update in
separate critical sections. Race detectors such as ThreadSanitizer report none of them. The
baseline any arm must beat is therefore a stress test with invariant assertions, not a race
detector (Stage 1).

**The non-interference oracle.** With keys truly separate, a case that is as expected alone
(`1 fresh`) and missed in a group shows the implementation coupling keys the model keeps
apart, even when `spock trace` passes every run. If the grouping is right, a miss is a
finding; if not, it is a grouping bug, which the run record must let a reader tell apart
(each case's keys are in it).

## Grouping

A case is concrete: its inputs are fixed values. Its *keys* are the values of the
arguments the rig declares as keys (`Account` for the bank), over all its inputs, plus
every key whose value changes along its witness in the model, plus the keys the rig
declares an action reads beyond its arguments: all of them for an action that reads the
whole domain (the bank's `audit()` reads every account, so it conflicts with every case),
or a fixed key a guard names. The rig declares these, as it declares key arguments; F0002's
action-level read sets could check the declaration but are not needed for it. Two cases conflict if their keys meet. A run takes a set of
pairwise non-conflicting cases, deals them to `k` lanes, gives the prefixes under F0004's
clocks, and after the barrier gives each last input alone, refused ones first, then F0004's
probes. Cases with an empty prefix aim at the initial state and are left out.

The declaration is the rig's claim, as the driver contract is: a wrong one shows as misses,
never as a wrong verdict, since `spock trace` judges the run as F0004 does whatever was
grouped. Hence the miss gate below: on the correct store, an arm's grouping must give no
misses at all before its misses count as catches.

**Cases per key.** `--cover guards` gives one case per guard conjunct, on whichever key its
shortest witness picked, so a four-account model still yields about seven cases. When the
model is symmetric in the key type, a case with its key values permuted is again a
behavior of the model; the harness makes one copy per permutation onto unused keys and
checks each with `spock cases check` before use. A model that isn't symmetric in its keys
doesn't qualify.

## Stage 1: does F0004, or a stress test, already catch the class?

On a model and implementation meeting the conditions below, with the class bugs seeded,
run F0004 as specified (walks plus probes, cases at `k = 1`) and the baseline, at `k` = 2
and 4, 100 seeds each, two reruns.

- **Model and implementation:** at least four keys, symmetric in them, at least two
  balance-dependent guard cases whose keys are one key alone (after copying per key, above),
  and an implementation with one of the shared structures above. The bank store at four
  accounts over a striped store is the candidate; its two-account version doesn't qualify,
  since every one of its seven cases touches A (`audit()` reads both accounts).
- **Bugs:** three of the class (one stripe-state bug, one global-counter guard, one
  guard-only leak), each written by someone other than the author of the grouping (another
  thread, given only the store and the class description), or taken from a real report of a
  striped or sharded store. F0004's four seeded bugs on the same keys are controls.
- **Baseline:** the same walks, the same driver-call budget, as `k` threads on the store,
  with invariant assertions in the store (conservation of the total, no negative balance or
  hold, each stripe's counts equal to the sum over its keys, checked after every operation
  on a consistent snapshot: the check holds every store lock, so no operation is mid-flight).
  The store's author writes them with the store, before and blind to the bugs. A catch is a
  failed assertion, and counts only if the baseline failed no run on the correct store and
  none on a control where its bug didn't show (the baseline's gate, as the miss gate is the
  arms'). Class bugs must stay
  in safe Rust (no unsynchronised memory), so the baseline and the arms see the same bug;
  a data race would be ThreadSanitizer's to find, not this document's.

**Rule, set before the run.** The document closes if, for every class bug, F0004 or the
baseline catches it in at least 50 of 100 seeds at `k = 4`, in both reruns: the class is
already served, and a feature for it would add cost for a margin no one needs. Otherwise
stage 2, for the bugs neither catches that often.

## Stage 2: arms against F0004

Each arm runs at `k` = 2 and 4, 100 seeds, two reruns. Each seed gets the same budget of
driver calls as one arm-A run (its walk inputs in lanes plus its probes). An arm whose one
run uses less fills the budget with further runs, each on a fresh store, and the last is
cut to fit. The `k = 1` cases run in every arm and are not counted.

- **A:** F0004 as specified.
- **B:** cases grouped by key, as above, then probes. Each run takes the next group in a
  seeded order, so every qualifying case runs about equally often over the seeds.
- **C:** one guard case in lane 1, and in the other lanes walks restricted to inputs whose
  declared keys are not the case's, then probes. Each run takes the next qualifying case in
  a seeded order. Needs no grouping, only the key declaration.

A catch is a failed run (a line no behavior matches, or a failed refusal), attributed to a
case's last input, a probe, or a lane line. For B and C a *miss* of a case that is as
expected in its own `1 fresh` runs also counts, as the non-interference oracle, reported
apart, and only if the arm's runs on the correct store had no miss at all (the miss gate:
a miss there means the grouping, not the store, is wrong, and the arm's misses are void).

**Rule, set before the run.** An arm passes if, for at least one class bug left by stage 1,
it catches it in at least 10 more of 100 seeds at `k = 4` than the better of A and the
baseline does, in each rerun, with
misses counted only under the gate, and without any control bug or correct run failing more
often than under A. Of the arms that pass, the cheaper (C, then B) is specified in a feature
RFD that replaces this document, which reports the baseline beside it and says what else
Spock adds for that bug (the model's verdict, a case a person can replay). If no arm
passes, this document closes and F0004's choice stands.

A positive result shows the arm catches bugs of a class chosen to suit it, on one store;
the feature RFD names that limit. A negative one closes the question for the class.

## Costs, if B were built

- A grouping step in the harness (greedy colouring of the conflict graph), the per-key
  copies, and the aim outcome and refused-first ordering F0004 dropped.
- A key declaration per rig, with the miss gate as its only check.
- Fewer cases per run as models share state: a guard over a whole map conflicts with every
  case.

## Alternatives already rejected

- **Cases in lanes on a shared store** (F0004's earlier draft): measured; aim falls to
  0-6% for balance-dependent guards.
- **A store per case:** nothing overlaps, so nothing is tested beyond `k = 1`.
- **Static key-grain footprints** (F0002 bound to arguments): F0002 lists the binding as a
  non-goal, no other consumer needs it, and a concrete case can give its keys directly.
- **Walks biased toward guard boundaries:** needs each lane to know how far a guard is from
  false, in a state it sees only partly (its own `Shown`) while other lanes run; no API
  gives that. Revisit only if stage 2's arms all fail and walks miss the boundary states.
- **Partial-order reduction from footprints** in Slice 3's search: dropped from F0002 by
  measurement (the ideal saving on the widest testbed run was 4.55x).

## Open questions

1. Stage 1b needs `--cover guards` cases for the deeper model, and a check that its
   guards are symmetric in the key type before cases are copied per key.
