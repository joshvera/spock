# RFD0027 - Per-slot footprints and exact BFS sleep sets

- Feature Name: `bfs-sleep-sets`
- Status: Draft, for cross-model review. Nothing here is implemented.
- Author: Josh Vera
- Start Date: 2026-12-23
- Crates affected: `spock_engine`; `formal/TypedTLA`

## Summary

When two actions don't touch the same data, a breadth-first search reaches the same state by
both orders, and the second time is wasted work. A **sleep set** is a mask on each frontier
state of the action instances whose successor is already known to be found elsewhere. The search
skips them.

Unlike the ample sets in `por.rs`, this drops no state. The search finds the same states at the
same depths with the same parents, so `distinct`, `generated`, `depth` and every trace stay
exact.

This RFD makes three decisions:

1. **Footprints are per slot and per action instance**, not per field and per arm.
2. **A state's mask is computed at the level barrier from its final mark.** The mark already
   names the arrival whose mask is right, so workers merge nothing and `seen.rs` doesn't change.
3. **Footprints may use a proven bound on each slot's values.** Philosophers7's best result
   needs this. Its source alone doesn't justify the footprints the prototype hard-coded.

## Motivation

On Philosophers7, 82% of successors are duplicates (14,267,241 distinct of 81,295,747
generated). Each is evaluated, packed, hashed and probed before it is dropped.

Commit `2dc42e50` hard-coded that model's 35 action instances, for one worker and with the
intersection rule. It skipped 63.8 million successors (78.5%), for 1.89x fewer cycles and 1.80x
less user CPU, with identical `--json` output. Those figures are the prototype's; they were not
rerun for this RFD.

An earlier standalone checker compared footprints and merge rules, as a share of successors
skipped:

| Model | Footprints | Lowest-mark rule | Intersection rule |
|---|---|--:|--:|
| Philosophers7 | `finish` touches its own two forks | 81.7% | 78.5% |
| Philosophers7 | `finish` touches every fork | 70.3% | 41.4% |
| MCLamportMutex | per slot and queue | 34.4% | 13.0% |

The rule matters most where footprints are coarse, which is where a general analysis starts.

## Goals

- The same report as today, byte for byte apart from timing, on any number of workers and on
  both backends.
- Footprints derived from the IR, with no knowledge of any model.
- No cost to a model that can't benefit.
- One footprint analysis, reused for patching packed states.

## Non-goals

- Storing fewer states. The same states are stored.
- Combining sleep sets with ample sets. A model uses one or the other.
- Symmetry, views, liveness or step checks (see Preconditions).

## Guide-level explanation

Take two philosophers who don't share a fork. From state `p`, instance `a` makes one hungry and
instance `c` makes the other hungry. The search runs `a` first, then `c`:

```text
        p
   a  /   \  c
    a(p)   s = c(p)      s sleeps {a}
   c  \   /  a
        t                t is found from a(p), which comes before s
```

`s` doesn't need to run `a`. Its successor `t` is also `c(a(p))`, and `a(p)` is earlier in the
frontier than `s`. The search skips `a` at `s`, and adds one to `generated`, because a search
without sleep sets would have generated `t` there.

An instance goes to sleep in the child that `c` finds from `p` if it:

- slept at `p`, or was enabled at `p` and comes before `c`; and
- is independent of `c`; and
- may sleep at all: it writes nothing a state constraint reads.

```text
mask(child by c) = (sleep[p] | (enabled[p] & below(c))) & can_sleep & !dep[c]
```

There is nothing to configure. `SPOCK_NO_SLEEP=1` turns it off for differential tests, as
`SPOCK_NO_REWRITES=1` does for rewrites. `--exact` keeps it on, since it is exact.

## Reference-level explanation

### Why it is exact

Give every transition of the plain search a **position**: its level, its parent's place in the
frontier, and its index among the parent's successors, compared in that order. Let `first(t)` be
the least position that reaches `t`; initial states come before every position. A frontier is
sorted by `first`, which is the mark `seen.rs` keeps.

**Lemma (sleepers are covered).** If `a` sleeps at `s`, then `a` is enabled at `s`, and
`first(a(s))` comes before every position whose parent is `s`.

*Proof*, by induction on `s` in frontier order. Let `first(s) = (p, c)`, so the mask at `s` is the
one passed along that arrival. Then `a` is independent of `c`, and there are two cases.

- `a` slept at `p`. By induction `first(a(p))` comes before every position of `p`, so before
  `(p, c)`.
- `a` was enabled at `p` and precedes `c`. Then `first(a(p)) <= (p, a) < (p, c)`.

Either way `a(p)` precedes `s` in the search order. By independence `a` is enabled at `s`, `c` is
enabled at `a(p)`, and `a(s) = c(a(p))`. So `first(a(s)) <= (a(p), c)`, which is before every
position of `s`. ∎

**Theorem.** The transition at `first(t)` is never skipped. If it were `(s, a)` with `a` asleep at
`s`, the lemma would put `first(t)` before it. So by induction on levels every state is found at
the same level, with the same mark, and so in the same order.

Three consequences shape the design:

- **Any subset of the lowest-mark mask is also sound.** The search may drop masks whenever it
  likes. The intersection of all arrivals is such a subset, because it includes the lowest one.
- **The proof needs `a(p)` to be in the model.** If a constraint excludes it, it is never
  expanded and `c` never runs there. An instance that writes nothing a constraint reads can't
  change the constraint's answer, so `a(p)` is in the model because `p` is.
- **Independence is needed only at reachable states.** Value bounds (below) rely on this.

### Preconditions

The whole model runs without sleep sets if any of these hold:

| Condition | Why |
|---|---|
| Step properties, including refinement checks | They are checked on every step, and a skipped step isn't seen |
| Step constraints | They can exclude the step `c` from `a(p)` while allowing `a` from `s` |
| Liveness, fairness, branching or past checks (`shared.record`) | They need every edge of the graph |
| Symmetry | A mask names instances of the stored state, and renaming changes which they are |
| A view | The stored state may differ from the one the mask was computed for |
| Coverage, or per-arm hit counts | They count instances as they run |
| Probability | Every weighted edge is needed |
| `--max-distinct`, `--max-generated` | A limit stops partway through a level, at a point counted in successors run |
| Active ample-set candidates (`por.rs`) | The two reductions together have no proof here |
| More than 64 instances | The mask is a `u64` |
| An instance with more than one successor in some state | A successor's index would no longer identify its instance, nor a sleeper stand for one successor |
| No independent pair where one may sleep | Nothing would ever be skipped |

One condition is per instance: **an instance that writes a slot some state constraint reads never
sleeps.** It still runs, and others may still sleep across it.

A violation under ample sets already reruns with `por: false`. That rerun can use sleep sets.

### Action instances

An instance is one path through the choices of `next` with its binders fixed, such as
`pick(seat = 2, fork = 3)`. The compiler unrolls `any` arms and binders over constant domains, in
the order `next` runs them. `If` and `match` stay inside an instance, since they pick at most one
successor. A choice over a set that depends on the state isn't unrolled, and it turns sleep sets
off.

Order is part of correctness. Marks hold successor indices, and `step_of` rebuilds a trace by
running the ordinary `next` and counting to that index. So the unrolled entry must emit the same
successors in the same order as `next`.

### Footprints

A footprint is two sets of layout slots, `reads` and `writes`. A map field with few finite keys
has a slot per key (RFD0004); any other field is one slot. The sets are bitsets of any length, so
the 64 limit applies to instances and not to slots. Two instances are dependent if either writes
a slot the other reads or writes. Every instance counts as dependent on itself.

The analysis walks an instance as `MaskAnalyzer` in `por.rs` does, with these changes:

- **It carries constants.** Parameters and unrolled binders have known values, so
  `self.owner[fork]` reads one slot. An index that isn't constant touches the whole field.
- **It memoizes on arguments.** `step_rw` and `expr_reads` visit each action and function once, by
  id. With constant arguments that would give `pick(2, 3)` the footprint of `pick(2, 2)`. The key
  must be the callee with its abstract arguments, and recursion widens to whole fields.
- **`update(k, v)` with a constant `k` writes one slot** and reads only what `k` and `v` read.
- **A map comprehension is taken key by key.** A key whose value is `self.f[key]` unchanged isn't
  written.
- **Reading a map's keys, length or whole value reads all its slots**, including whether each key
  is present.
- **Reads cover whatever can decide an error.** Then a sleeping instance can't be hiding an error
  or a range violation: it gave none when it ran at `p`, and it reads the same values at `s`.

Writes are *may*-writes, since a branch can leave a slot alone. `FieldMaskSystem.read_det` in
`POR.lean` says that states agreeing on the reads get equal values in the written slots, which is
false for a write that may not happen. Counting every written slot as read too repairs this. It
costs nothing: two instances that write the same slot are dependent already.

### Value bounds

This is the one place where the prototype can't simply be generalized. In Philosophers7,

```tla
Finish(seat) == ... owner' = [fork \in Seats |->
                       IF owner[fork] = seat THEN Count ELSE owner[fork]]
```

reads every fork and may write every fork. The prototype gave it only its left and right forks.
That is right in every reachable state, because nobody holds a distant fork, but it is a fact
about the model and not about this action. Read literally, `finish` conflicts with every `pick`,
which is the 70.3% row above and not the 81.7% one.

The compiler can prove the fact with a small fixpoint. Let `V[slot]` be the set of values the slot
may hold:

1. Start from the values the initial states give it.
2. Evaluate each instance with every slot it reads ranging over `V`, and add what it writes.
3. Repeat until nothing changes. Past a small limit (32 values, say), a slot becomes "anything".

Here `owner[f]` only ever receives `Count` from `finish`, and `f` or `f - 1` from the two `pick`
instances for that fork. So for any other seat `owner[f] = seat` is false, the branch is
`owner[f]` unchanged, and `finish` neither writes nor depends on that fork.

The product of the `V` sets contains the initial states and is closed under every instance, so it
holds in every reachable state, which is where independence is needed. The analysis must evaluate
exactly as the engine does or give up on the slot. It ships as its own phase, because a mistake in
it is a wrong answer.

### Choosing the mask

A state can be reached several times in one level, with a different mask each time.

| Rule | Sound? | Shared work per duplicate | Extra memory | Skips |
|---|---|---|---|---|
| First to arrive | **No** with several workers | none | mask per state | |
| Intersection | Yes | atomic AND beside the mark's `fetch_min` | mask per state, set before the entry is published | fewest |
| Lowest mark, stored with the mark | Yes | 128-bit compare-and-swap, or a lock | mask per state, entries aligned to 16 bytes | most |
| **Lowest mark, computed at the barrier** | Yes | none beyond today's `fetch_min` | two words per frontier state, for one level | most |

**The last one is the design.** `lower_mark` already keeps the least position under any
interleaving. At the barrier the final mark gives the parent `p` and the index `j`. The parent's
enabled instances are known by then, and the `j`th of them is `c`. The mask follows from the
formula above.

- **Intersection** is simple, and right for a first prototype. Kept in the entry, its mask costs
  8 bytes for every state ever stored, about 114 MB on Philosophers7, where a packed entry is 16
  bytes. Kept beside the arenas, it is another shared array to size and index. It also gives up
  the most on coarse footprints: 41.4% against 70.3%.
- **Storing the pair** must be one atomic step. If the mark is lowered first and the mask stored
  second, two workers can leave one's mark with the other's mask. Stable Rust has no 128-bit
  atomic.

With one worker the first arrival always has the lowest mark. The same barrier pass serves that
case, so there is one code path.

### Data layout

`seen.rs` doesn't change. In `compile.rs` and `code.rs`:

```rust
struct SleepPlan {
    entry: Entry,               // `next`, unrolled, with a gate before each instance
    dep: Box<[u64]>,            // dep[a] has bit b if a and b are dependent, and bit a
    can_sleep: u64,             // the instances that write nothing a constraint reads
}

Inst::SleepGate { bit: u8, to: Label }   // records `bit` as current; jumps if it is asleep
```

In `search.rs`:

```rust
struct Level {
    // ..
    sleep: Vec<u64>,            // by place in the frontier; read-only during the level
    enabled: Vec<AtomicU64>,    // written once, by the worker that expands the state
}
```

- **Expanding `p`.** The worker runs `entry` with `sleep[p]`. The gate says which instance emitted,
  and the worker sets its bit in a local `enabled`, which starts as `sleep[p]`. That
  start is right because, by the lemma, sleepers are enabled. The successor's index is the count of `enabled` bits below
  the instance.
- **After `p`.** It stores `enabled[p]` (`Relaxed`; the barrier orders it) and counts
  `enabled.count_ones()` successors. `counts[p]` is the same number, so in this mode `enabled`
  replaces it.
- **At the barrier.** The new states are sorted by mark already. One pass over them reads
  `sleep` and `enabled` in frontier order and writes the next level's `sleep`. With one worker
  they are found in mark order, and the pass reads their marks from the arena.

The inline worker for small frontiers and growth of the table need nothing special, since masks
are never indexed by worker or arena.

### Counts, stops and traces

- **`generated`** counts sleepers through `enabled`. So does the deadlock test: a state whose
  every enabled instance sleeps isn't a deadlock.
- **Indices** count sleepers before the instance, so marks equal the plain search's and
  `step_of` works unchanged.
- **Violations.** The least violating position is some state's `first`, so it isn't skipped.
  `problem` sums `counts` over the parents before it, which are complete.
- **Errors.** The position of an evaluation error is the number of successors before it: the
  `enabled` bits below the *current instance*, which is why the gate records it. The prototype
  adds every sleeper at `p`, including those after the failing instance, so it would report a
  `generated` that is too high. Philosophers7 has no errors, so its parity run couldn't show this.
- **Backends.** The gate is a bit test and a branch in both the VM and Cranelift. Everything else
  is in the search, which they share.

### Turning it off at run time

Any subset of a mask is sound, and the empty mask is a subset. So if few successors are being
skipped after the first million or so, the search can clear the masks at a barrier and return to
`next`, with the same answer. The decision must use only counts from finished levels, so that it
doesn't depend on timing.

## Patching packed states (follow-on)

Today `StatePacker::pack` re-encodes every slot of every successor. A successor differs from its
parent only in `writes(a)`, and the parent's packed words are in the seen set. So each instance
gets a list of packed words with a mask for each, and the slots to encode into them:

```text
child[w] = (parent[w] & !mask[w]) | encode(written slots in w)
```

May-writes are safe here, since an unchanged slot encodes to the same bits. Four cases need care:

- If the parent's entry is `INTERNED` it holds a tuple's id and not codes. Pack in full.
- If a new value is outside its slot's runs, use `pack_interned`, as now.
- A code can straddle two words, so a slot can contribute to two masks.
- If most slots are written, a full pack is cheaper. Choose per instance when compiling.

A write missing from a footprint would silently merge two states. Debug builds pack in full as
well and compare. This phase needs only `writes` and instances, so it also helps models that
sleep sets exclude. Packing is about 13 of 90 ns per successor on Philosophers7, which bounds the
gain there at about 1.17x, and less once most successors are skipped. MCbtree, where packing
costs about 91 ns, is the better target.

## The Spock model

`sleep_sets_model.spock` models the search itself: workers claiming frontier states and inserting
successors in every order, beside a plain one-worker BFS as the reference. At each barrier the two
must agree on states, depths, `generated` and marks. It lives outside the repository for now, at
`spock-bench/work/sleep_sets_model.spock`, and phase 1 moves it to `specs/`.

It covers all 46,656 systems of three one-guard, one-write actions over three slots, and two
witnesses with every one-action variation of them. All 21 models give the expected result with
`spock` 0.18.0 and `--exact`.

| Models | Result |
|---|---|
| Barrier, pair and intersection rules; 2 workers; with and without a constraint | exact |
| The same three rules on the arrival witness (2 workers) and the race witness (3 workers) | exact |
| Control: first arrival's mask, 2 workers | **wrong trace** |
| Control: mark and mask stored in two steps, 3 workers | **wrong trace** |
| Control: a constraint's writer sleeps | **states lost** |
| Control: a guard's reads left out of the footprint | **states lost** |
| Control: sleepers not counted | **wrong `generated`** |
| First arrival's mask, 1 worker | exact |

**A wrong merge rule passes every count.** On these targets both merge controls find the right
states, depths and `generated`, and only a state's parent is wrong. In a separate fuzz run of
about 30,000 larger random systems, the first-arrival rule broke traces in 154 and nothing else.
So a gate that compares counts can't catch this bug; it has to compare marks or traces.

The same fuzzer found no mismatch for the three sound rules, on 60,000 to 72,000 systems each with
2 and 4 workers.

The model doesn't cover stops on a violation or error, memory ordering, the footprint analysis on
real IR, or the preconditions that turn the feature off.

## Lean obligations

These extend `formal/TypedTLA/TypedTLA/POR.lean`. None is proved yet; the argument above is on
paper.

1. **`mayWrite_normalize`.** A system whose writes are may-writes satisfies `FieldMaskSystem` once
   `reads` includes `writes`, and `DisjointRW` is unchanged by adding them. Then
   `disjoint_rw_implies_indep` applies with `F` as slots and `A` as instances.
2. **`IndepOn R`.** `Indep` limited to a region `R` that contains `Init` and is closed under
   `step`, with disjointness of the footprints computed under `R` implying it.
3. **`valueBounds_closed`.** The product of the `V` sets is such a region.
4. **`sleep_covered`.** The lemma, for deterministic instances (`step a s t → step a s u → t = u`)
   and a constraint whose reads are disjoint from the sleeper's writes.
5. **`sleep_bfs_exact`.** The theorem: equal levels, order and marks, for any mask contained in the
   lowest-mark mask. The intersection rule is a corollary.
6. **`sleep_generated_exact`.** Instances run plus sleepers equals enabled instances, at every state.
7. **`mask_from_mark`.** The `j`th set bit of `enabled[p]` is the instance at index `j`, so the
   barrier's mask is the lowest arrival's.
8. **Sharpness.** The arrival witness gives a wrong mark under the first-arrival rule, and a
   two-action system loses a state when a constraint's writer sleeps.
9. **`patch_eq_pack`** (follow-on). Patching the parent's words over `writes a` equals packing the
   child, given in-range values. It builds on `packBitFields_roundtrip`.

Obligations 4 to 7 come before the feature is on by default. Obligations 2 and 3 come before
value bounds are.

## Implementation plan

Each phase is separate, and off by default until its gate passes.

1. **Footprints.** Unroll instances, compute per-slot footprints, and print the plan in a debug
   dump. Nothing in the search changes. *Gate:* the checks below on every port in `specs/`.
2. **Sleep sets, any number of workers.** Gates in both backends, `Level`'s two arrays, the
   barrier pass, the opt-outs and `SPOCK_NO_SLEEP`. *Gate:* parity and speed, below.
3. **Value bounds.** *Gate:* Philosophers7 skips about 81.7%, and the bounds hold on every
   state of every port.
4. **On by default**, with the run-time cutoff, once Lean obligations 4 to 7 are proved.
5. **Packed-word patching.** *Gate:* the debug comparison, and MCbtree no slower than unpacked.

### Correctness gates

- **Parity.** `--json` equal, apart from time, with and without `SPOCK_NO_SLEEP=1`, at 1, 2, 4 and
  12 workers, on the VM and on machine code. On every port, on `spock_oracle --baseline`, and on
  the fuzzers in `redteam/engine`.
- **Marks.** In tests, a digest of every state's mark, compared the same way. Passing models print
  no trace, so `--json` alone would miss a wrong merge.
- **Footprints, writes.** Under `SPOCK_CHECK_FOOTPRINTS=1`, every successor equals its parent
  outside `writes(a)`.
- **Footprints, reads.** Under the same switch, change a slot outside `reads(a)` to another value
  from its bounds, and run `a` again. It must be enabled or not as before, and write the same
  values.
- **Order.** The unrolled entry emits exactly what `next` does, on every state of the ports.
- **Stops.** Models that end in a violation, deadlock, range violation and evaluation error, each
  with sleepers both before and after the instance that stops the search.

### Negative controls

Each is a test-only mutation, and must make a named test fail:

| Mutation | Must be caught by |
|---|---|
| Keep the first arrival's mask | Mark digest, at 2 or more workers |
| Let a constraint's writer sleep | `distinct` |
| Leave a guard's reads out | Read check; `distinct` |
| Memoize footprints without arguments | Write check |
| Don't count sleepers | `generated` |
| Count every sleeper before an error | `generated` in the error report |
| Drop a value from a slot's bounds | Bounds check on every state |
| Swap two unrolled instances | Order check |

### Benchmark gates

Serialized runs on a quiet machine, copied binaries, medians of at least 5, user CPU and cycles
reported beside wall time.

| Model | Gate |
|---|---|
| Philosophers7, 1 worker, phase 2 | At least 1.3x less user CPU |
| Philosophers7, 1 worker, phase 3 | At least 1.7x less user CPU |
| Philosophers7, 12 workers | Scaling no worse than with `SPOCK_NO_SLEEP=1` |
| MCLamportMutex | No slower; 1.1x hoped for |
| GameOfLife, and other models without a plan | Within 1% |
| Every port, with a plan | No more than 2% slower, or the cutoff must catch it |
| Peak memory | Within 2% |
| Start-up, small models | Within 1 ms |

The unrolled entry is also timed with every mask empty. That separates the cost of unrolling,
which repeats guards that arms used to share, from the gain of skipping.

## Drawbacks

- An error in a footprint is a wrong answer, and both backends would agree on it. The checks above
  exist for that reason.
- There are two compiled forms of `next`, whose order must match.
- Many models won't benefit: those with one action, more than 64 instances, or state-dependent
  choices.

## Rationale and alternatives

- **Extend ample sets instead.** They skip states, so counts and trace lengths change, and they
  force one worker. They suit a different goal.
- **Store the instance in the mark.** `rank << 6 | instance` in the low bits sorts the same and
  avoids finding the `j`th bit. It would change every reader of `SUCC_MASK`. Worth trying only if
  the barrier pass shows up in a profile.
- **Take footprints from the bytecode.** It sees slots directly, but loses constants through
  registers and loops, and would come after the rewrites it has to be checked against.
- **Ask the author to declare independence.** An unchecked claim could lose states.

## Prior art

Sleep sets are Godefroid's, for depth-first search, where a mask follows one path. The
breadth-first difficulty is that a state has several arrivals, and the mark solves it here. Blood's
concurrency tester (`pkg/verify/conc.blood`) uses them over schedules and prompted this work.

## Unresolved questions

### Before acceptance

1. Is the lemma right, above all where `a(p)` was found in an earlier level than `s`, or is an
   initial state?
2. Should value bounds be in scope, or should phase 2's coarse footprints be measured first and
   phase 3 decided on the result?
3. Should more than 64 instances disable the feature, or should the mask become `[u64; N]`?
4. How should an instance with several successors be handled later? Storing the instance in the
   mark would let such an instance run normally and never sleep.
5. When a model qualifies for both, should ample sets keep priority?

### During implementation

- The limit on values per slot, and on the size of the unrolled entry.
- The threshold for the run-time cutoff.
- Whether guards shared by several instances should be evaluated once, before their gates.

## Future possibilities

- Unrolling a choice over a state-dependent set, as its type's values with a membership guard.
- Recording edges for skipped instances, so that liveness checks can use sleep sets. The target
  state is known to exist, but would have to be looked up.
