# RFD0027 - Per-slot footprints and exact BFS sleep sets

- Feature Name: `bfs-sleep-sets`
- Status: Draft, for cross-model review. Phases 1 to 3 are implemented: the analysis in
  `spock_engine::footprint`, value bounds included, and the search in `search/sleep.rs`. The search
  uses them by default, ahead of phase 4's Lean obligations (see the plan).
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
| An instance that may emit more than once from a state, even the same successor twice | An index would no longer identify its instance, nor a sleeper stand for one emission |
| Fallible work that can't be kept in order when unrolling | An error could be lost, or found at another point |
| No independent pair where one may sleep | Nothing would ever be skipped |

One condition is per instance: **an instance that writes a slot some state constraint reads never
sleeps.** It still runs, and others may still sleep across it.

A violation under ample sets already reruns with `por: false`. That rerun can use sleep sets.

### Action instances

An instance is one path through the choices of `next` with its binders fixed, such as
`pick(seat = 2, fork = 3)`. The compiler unrolls `any` arms and binders over constant domains, in
the order `next` runs them, through the actions it calls. `If` and `match` stay inside an
instance. A choice over a set that depends on the state isn't unrolled, and it turns sleep sets
off.

**Each gate guards at most one raw emission.** A raw emission is a successor as `next` yields it,
before constraints, the seen set or anything else drops it. Determinism isn't enough:
`any i in 0..2 { Self { ..self, x: true } }` yields one state twice, and plain BFS counts both and
gives the next instance index 2. Unrolled, it is two instances with equal successors, which is
fine. The compiler proves the bound on each unrolled body: a yield counts one, a branch the most
of its arms, and a choice the sum of its arms. If a body may count more than one, the model runs
without sleep sets. Debug builds also check that no gate emits twice.

**The unrolled entry must behave as `next` does, run from the same state.** With no mask, it has:

- the same raw emissions in the same order, repeats included. Marks hold their indices, and
  `step_of` rebuilds a trace by running the ordinary `next` and counting to that index.
- the same first error, if there is one, after the same emissions.

Equal lists of successors don't give the second. Two shapes need care:

- **A shared prefix.** Work before a choice runs once in `next` and once per instance when
  unrolled. The copies read the same state, so if one fails they all do, and the first is where
  `next` failed. Its reads belong to the footprint of every instance that repeats it.
- **An empty choice.** In `require 1 / self.z > 0; any i in 0..N { .. }` with `N = 0`, unrolling
  leaves no instance, but `next` still divides by `z`. The prefix is kept in its place as an
  **ungated segment**, which emits nothing and never sleeps. The same goes for a choice nested in
  another, and for any instance dropped because it can't emit.

Work may be dropped only if it is proved unable to fail, including the choice's domain itself. If
the compiler can neither prove that nor keep the work in order, sleep sets are off for the model.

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
- **Assigning a map field is taken slot by slot, against the field assigned.** See the next
  section.
- **Reading a map's keys, length or whole value reads all its slots**, including whether each key
  is present.
- **Reads cover whatever can decide an error.** Then a sleeping instance can't be hiding an error
  or a range violation: it gave none when it ran at `p`, and it reads the same values at `s`.

Writes are *may*-writes, since a branch can leave a slot alone. `FieldMaskSystem.read_det` in
`POR.lean` says that states agreeing on the reads get equal values in the written slots, which is
false for a write that may not happen. Counting every written slot as read too repairs this. It
costs nothing: two instances that write the same slot are dependent already.

### Assigning a map

`m = E` replaces the whole of `m`. A slot of `m` is left out of `writes` only if `E` is proved to
leave it as it was, in **both its value and whether its key is present**. Every other slot of `m` is
written. The rules, where `m` is the field assigned:

| `E` | Written slots of `m` | Read |
|---|---|---|
| `self.m` | none | nothing |
| `E'.update(k, v)`, `k` a constant key of the layout | `k`, and all `E'` writes | what `E'`, `k` and `v` read |
| `E'.remove(k)`, `k` as above | `k`, and all `E'` writes | what `E'` and `k` read |
| `self.other`, for any other field | all | all of `other`, including presence |
| `{ k -> e for k in D }`, `D` constant | each `k` in `D`, unless `e` is `self.m[k]`; **and each key not in `D`** | what each `e` reads |
| Anything else, or a key that isn't constant | all | all of `m`, and what `E` reads |

Here `self` is the parent state. When an action builds its successor in steps, as with
`let s = self.other_action()`, reading `s.m` means what the earlier step assigned to `m`, and the
steps' footprints add up.

So `self.m.update(0, v)` writes one slot, but `m = self.other.update(0, v)` writes them all: it may
change or remove key 1. Three cases are easy to miss:

- **Omitted keys.** `{ k -> self.m[k] for k in {0} }` changes no value and still removes key 1. A
  key outside `D` is unwritten only if it is proved absent already.
- **Copied lookups.** `self.m[k]` fails if `k` is absent. So copying a slot doesn't write it but
  does read it, and the read can be dropped only with a proof that `k` is present.
- **Keys outside the layout.** An `update` or comprehension with a key that has no slot, or that
  might not, overflows the field. It reads and writes the whole field, and the instance never
  sleeps.

Getting this wrong loses answers. Take `m` with keys 0 and 1, `other` with key 0, an instance
`a` that needs key 1 in `m`, and a later `c` that sets `m = self.other.update(0, v)`. If `c` were
charged only with slot 0, the two would look independent and `a` would sleep at `c(p)`. But `a`
isn't enabled there, and nothing else is: the sleeper would add a successor that doesn't exist and
hide a deadlock.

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
may hold, where **absent** is one of the values of a map's slot:

1. Start from the values the initial states give it, absent included.
2. Evaluate each instance with every slot ranging over `V`, and add what each slot may hold after
   it. This uses the full rules above: every slot not proved unchanged gets every value the
   assignment can give it, including absent for an omitted or removed key.
3. Repeat until nothing changes. Past a small limit (32 values, say), a slot becomes "anything",
   which includes absent.
4. Only then, with `V` fixed, simplify the footprints: drop branches `V` rules out, then the reads
   and writes only they had.

The order matters. Bounds computed from footprints that had already lost a read or a write could
justify that loss with itself. The read behind a copied lookup goes only if absent isn't in `V` of
that slot.

Here `owner[f]` only ever receives `Count` from `finish`, and `f` or `f - 1` from the two `pick`
instances for that fork. It is never absent: `Init` and `finish` give every key, and `pick`
removes none. So for any other seat `owner[f] = seat` is false, the branch is `owner[f]` unchanged,
the lookup can't fail, and `finish` neither writes nor depends on that fork.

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
struct SleepSets {
    code: Code,                 // its own, made at a barrier once the search is long enough
    entry: Entry,               // `next`, unrolled, with a gate before each instance
    dep: Box<[u64]>,            // dep[a] has bit b if a and b are dependent, and bit a
    can_sleep: u64,             // the instances that write nothing a constraint reads
}

Inst::SleepGate { bit: u8, to: Label }   // records `bit` as current; jumps if it is asleep

struct Vm {
    // ..
    sleep: u64,                 // the instances to skip
    gates: u64,                 // the bits up to and including the current gate, or none
}
```

In `search.rs`:

```rust
struct Level {
    // ..
    asleep: Option<Vec<u64>>,   // by place in the frontier; read-only during the level
    counts: Vec<AtomicU64>,     // with sleep sets, `enabled`: written once, by the worker that
                                // expands the state
}
```

- **Expanding `p`.** The worker runs `entry` with `sleep[p]`. A local `enabled` starts as
  `sleep[p]`, which is right because, by the lemma, sleepers are enabled. On each raw emission the
  worker sets the current gate's bit, before it looks at the successor. The successor's index is
  the count of `enabled` bits below that gate.
- **After `p`.** It stores `enabled[p]` and counts
  `enabled.count_ones()` successors. `counts[p]` is the same number, so in this mode `enabled`
  replaces it.
- **At the barrier.** The new states are sorted by mark already. One pass over them reads
  `sleep` and `enabled` in frontier order and writes the next level's `sleep`. With one worker
  they are found in mark order, and the pass reads their marks from the arena.
- **Ordering.** The stores to `enabled` can be `Relaxed` only because the pass runs after every
  worker has reached the level's barrier, or on the same thread when the level ran inline. Any new
  way to hand a level to workers has to synchronize in the same way.

The inline worker for small frontiers and growth of the table need nothing special, since masks
are never indexed by worker or arena.

### Counts, stops and traces

- **`generated`** counts sleepers through `enabled`. So does the deadlock test: a state whose
  every enabled instance sleeps isn't a deadlock.
- **Indices** count sleepers before the instance, so marks equal the plain search's and
  `step_of` works unchanged.
- **Violations.** The least violating position is some state's `first`, so it isn't skipped.
  `problem` sums `counts` over the parents before it, which are complete.
- **Other stops** (errors, range violations, violations in a state the constraints exclude) come
  from an instance that ran. A sleeper can't be hiding one, since it reads what it read at `p`,
  and writes nothing a constraint reads. Their positions are below.
- **Backends.** The gate is a bit test and a branch in both the VM and Cranelift. Everything else
  is in the search, which they share.

### Where an error is counted

`problem` adds an event's index to `generated`, and adds one more for the successor itself except
for an error or a deadlock. So an error's index must already include the failing successor if it
was emitted. Plain BFS gets this from `k`, which it increments as soon as `next` emits. The sites,
and what each must report:

| Error found | Index in plain BFS |
|---|---|
| In `next`, before the instance emits | emissions before it |
| By a constraint, on a successor that overflows a map (`?` in the emit callback) | emissions before it, **plus one** |
| By a constraint or a check, on a batched successor (`flush`) | that successor's own index, plus one |
| In `next`, after the instance emits | emissions before it, plus one |

With sleep sets the first, second and fourth are one rule. The index is the count of `enabled`
bits **up to and including the current gate**. An instance's bit is set when it emits, so it counts
itself after emitting and not before. The bit must therefore be set where `k` is incremented today,
before the overflow path evaluates a constraint. The third already has its index from the batch,
and must keep it: by the time the batch is flushed, later gates may have run.

The gate records itself as current even when it skips, so an ungated segment after it counts every
sleeper up to there. Before the first gate the count is zero. An overflow that isn't an error keeps
its own index, as today, and `problem` adds the one.

The prototype uses one count for all of these: emissions so far plus every sleeper at `p`, even
those after the failing instance. So it would report too high a `generated`. Philosophers7 has no
errors, and its parity run couldn't show this.

### Turning it on late

The analysis takes a few milliseconds, and machine code for the unrolled entry some tens more, which
a short search never earns back. So a search starts without sleep sets, and makes them at the first
barrier after 2^19 successors. No state of the frontier sleeps then: the empty mask is sound, and the
masks after it are subsets of the ones it would have had. `SPOCK_SLEEP_AFTER=0` starts with them, for
differential tests.

### Turning it off at run time

Any subset of a mask is sound, and the empty mask is a subset. So if few successors are being
skipped after the first million or so, the search can clear the masks at a barrier and return to
`next`, with the same answer. The decision must use only counts from finished levels, so that it
doesn't depend on timing. It is made at every barrier once 2^20 successors are generated with
sleep sets: they go on while they have skipped at least one in 16. `SPOCK_SLEEP_STATS=1` prints what
they skipped.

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

A write missing from a footprint, such as a key that an assignment removes, would silently merge
two states. Debug builds pack in full as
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

These extend `formal/TypedTLA/TypedTLA/POR.lean`. Obligations 4 to 6 are proved there, for one
search in frontier order: `sleep_covered` and `sleep_bfs_exact`, whose equal counts are 6. So is the
constraint's half of 8, `sleep_constraint_writer_unsound`. The rest is on paper. In particular, that
the barrier computes this search's masks with several workers is 7, and isn't proved.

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
6. **`sleep_generated_exact`.** With at most one raw emission per instance, instances that emit
   plus sleepers equals the raw emissions of `next`, at every state.
7. **`mask_from_mark`.** The `j`th set bit of `enabled[p]` is the instance at index `j`, so the
   barrier's mask is the lowest arrival's.
8. **Sharpness.** The arrival witness gives a wrong mark under the first-arrival rule, and a
   two-action system loses a state when a constraint's writer sleeps.
9. **`patch_eq_pack`** (follow-on). Patching the parent's words over `writes a` equals packing the
   child, given in-range values. It builds on `packBitFields_roundtrip`.

The plan was for obligations 4 to 7 to come before the feature is on by default, and 2 and 3 before
value bounds are. The implementation went ahead of both: it is on by default, with value bounds, on
the evidence of the differential tests and the negative controls. Obligations 1, 2, 3 and 7,
and the first-arrival half of 8, are still to be proved in Lean.

## Implementation plan

Each phase is separate, and off by default until its gate passes.

1. **Footprints.** Unroll instances, prove one emission per gate, compute per-slot footprints, and
   print the plan in a debug dump. Nothing in the search changes. *Gate:* the checks below on every
   port in `specs/`. A model with fallible work before an empty choice is declined for now: there is
   no ungated segment yet.
2. **Sleep sets, any number of workers.** Gates in both backends, `Level`'s two arrays, the
   barrier pass, the opt-outs and `SPOCK_NO_SLEEP`. *Gate:* parity and speed, below.
3. **Value bounds.** *Gate:* Philosophers7 skips about 81.7%, and the bounds hold on every
   state of every port.
4. **On by default**, with the run-time cutoff, once Lean obligations 4 to 7 are proved. It is on
   already, with the cutoff, and obligation 7 is open, as is 1, which its footprints rest on. To wait for the proof, change the default in
   `CompileOptions::default_sleep`.
5. **Packed-word patching.** *Gate:* the debug comparison, and MCbtree no slower than unpacked.

### Correctness gates

- **Parity.** `--json` equal, apart from time, with and without `SPOCK_NO_SLEEP=1`, at 1, 2, 4 and
  12 workers, on the VM and on machine code. On every port, on `spock_oracle --baseline`, and on
  the fuzzers in `redteam/engine`.
- **Marks.** In tests, a digest of every state's mark, compared the same way. Passing models print
  no trace, so `--json` alone would miss a wrong merge.
- **Footprints, writes.** Under `SPOCK_CHECK_FOOTPRINTS=1`, every successor equals its parent
  outside `writes(a)`, comparing whether each key is present as well as its value.
- **Footprints, reads.** Under the same switch, change a slot outside `reads(a)` to another value
  from its bounds, and run `a` again. It must be enabled or not as before, and give each slot in
  `writes(a)` the same value as before, or leave it alone both times: a write may be one that only
  some states make.
- **Order.** With an empty mask, the unrolled entry gives the same raw emissions as `next`, in
  order and with repeats, and then the same error or none. On every state of the ports.
- **Stops.** Models that end in a violation, deadlock, range violation and evaluation error, each
  with sleepers both before and after the instance that stops the search. Compare whole reports.

Phase 1's tests make the footprint and order checks in the engine's VM, each instance compiled alone,
in `src/footprint/tests.rs`. They stop at 120 states a port, and change slots in at most 24 of
those, so they don't cover every state of the larger ports. They print which ports they finished,
capped and declined, with `--nocapture`, and `SPOCK_FOOTPRINT_STATES` raises the cap.

### Regression cases

Each is a small model whose whole report must match plain BFS on both backends. The answers are
from `spock` 0.18.0 with `--exact` and one worker, the same on the VM and on machine code. For
the maps, `m` starts as `{0 -> 0, 1 -> 0}` and `other` as `{0 -> 0}`. Instance `a` needs key 1 in
`m` and sets its own flag; `c` comes later, sets its own flag and assigns `m`.

| Case | Plain BFS | A wrong plan |
|---|---|---|
| `c` sets `m = self.other.update(0, 1)` | deadlock at `c(p)`; depth 3, `generated` 4 | `a` sleeps at `c(p)`, hiding the deadlock |
| `c` sets `m = { k -> self.m[k] for k in {0} }` | the same | the same |
| Constraint error on a map overflow, after the emission | error; `generated` 10 | 9 if the emission isn't counted |
| The same instance failing in its guard, before emitting | error; `generated` 9 | 10 if it is |
| `any i in 0..2 { Self { ..self, x: true } }`, then an instance with another successor | ok; 4 distinct, `generated` 7 | the second child's index and `generated` too low |
| `require 1 / self.z > 0; any i in 0..N { .. }`, with `N = 0` and `z = 0` | error; `generated` 2 | ok, with the error lost |

- **The footprint tests** also assert the plan for the first two: `c` writes both slots of `m`, and
  `a` and `c` are dependent. The same goes for `remove`, a key outside the layout, and a copied
  lookup of a key that may be absent.
- **The two error cases** run `any { a0, bad, a1, go }`, where `bad` needs `go`'s flag. So at the
  state `go` finds, `a0` sleeps before the failing gate and `a1` after it. The constraint is
  `self.m.len() == 1 || 1 / self.z > 0`, and `bad` writes key 2 of a `Map<0..2, Int>`.
- **The last two** pass either by unrolling as described or by turning sleep sets off.

### Negative controls

Each is a test-only mutation, and must make a named test fail:

| Mutation | Must be caught by |
|---|---|
| Keep the first arrival's mask | Mark digest, at 2 or more workers |
| Let a constraint's writer sleep | `distinct` |
| Leave a guard's reads out | Read check; `distinct` |
| Memoize footprints without arguments | Write check |
| Don't count sleepers | `generated` |
| Count every sleeper before an error | `generated` in both error cases |
| Set the gate's bit after the overflow path's constraints | `generated` in the overflow case |
| Charge every `update(k, v)` with slot `k` alone | Write check; both replacement cases |
| Ignore keys a comprehension omits | Write check; the omitted-key case |
| Drop a copied lookup's read without proof of presence | Read check; the copied-lookup plan test |
| Let a gate emit twice | One-emission check; the repeated-successor case |
| Drop the prefix of an empty choice | Order check; the empty-choice case |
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
4. How should an instance with several emissions be handled later? Storing the instance in the
   mark would let such an instance run normally and never sleep.
5. When a model qualifies for both, should ample sets keep priority?

### During implementation

- The limit on values per slot. The unrolled entry's is 8,192 instructions. If it is too large
  for machine code and the model's own code isn't, the search goes on without sleep sets.
- The limits on size: the analysis gives up on a value made of over 2^14, and each part of it after
  copying 2^20. A value held twice counts twice, since the engine shares it and the analysis
  doesn't: a few nested `let`s can make a value of millions.
- When to start using them: after 2^19 successors, for now.
- Whether the run-time cutoff's threshold, one successor in 16, is the right one.
- Whether guards shared by several instances should be evaluated once, before their gates.

## Future possibilities

- Unrolling a choice over a state-dependent set, as its type's values with a membership guard.
- Recording edges for skipped instances, so that liveness checks can use sleep sets. The target
  state is known to exist, but would have to be looked up.
