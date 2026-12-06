# RFD0017 - Action footprints

- Feature Name: `action_footprints`
- Status: Draft
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0004](RFD0004-compiled-engine.md) (`Fields`),
  [RFD0008](RFD0008-trace-validation.md) (its Slice 3), [RFD0016](RFD0016-test-generation.md)

## Summary

A footprint is what an action may read and write. One pure pass over a `spock_ir::Program`,
`spock_engine/src/footprint.rs` beside `requires.rs`, gives each action, and each of its `any`
branches, four may-sets:

- **G**, the fields its guards read, kept per `require` conjunct, indexed as `requires.rs`
  indexes them (require *k*, part *j*);
- **U**, the fields the values it writes read;
- **D**, the fields its argument domains and `any` domains read;
- **W**, the fields it may write.

A must-write set **W!** is optional, and under-approximated. The first grain is the top-level
field, the engine's `Fields` mask. Paths, map keys and a `dom(m)` location come later, if
measurements ask for them. Nothing in `spock_ir` changes.

Footprints are an interface, not a feature. Five consumers read them: partial-order
reduction (POR) in RFD0008's multi-log search, an online `enabled` query over several logs,
dependence between RFD0016's pinned inputs, refusal blame, and guard and write coverage. Each
is sound when the sets are too large, and loses only precision.

A dynamic checker validates the pass on every run of the tests. The reduction footprints
allow is stated here as two theorems under three conditions, with three counterexamples that
must become regression tests. The theorems are unreviewed (see "Status of the argument").
POR stays off by default until a reduced/total node counter shows it pays on Spock's own
models.

### Terms

*Read* and *write* are of the current state's fields. An *instance* is an action with its
arguments and an `any` branch fixed, so that it is deterministic. Two instances are
*independent* when neither writes what the other reads or writes. A *cone* is the set of
hidden instances that can affect an event's match. *Final closure* is the set of states
reachable from the final cut's states by hidden steps alone.

## Motivation

RFD0008 searches every order of several logs, over pairs of a state and a cut. Its own
Rollout names the next step: "a partial-order reduction, taking only a log's next event when
it is independent of every other log's, is the next step once actions' footprints say which
commute." The engine has no footprints. The only read analysis today is a side effect of
code generation: `Compiler::read` ORs field bits into `Predicate::reads` while an invariant
compiles, so the search can skip invariants on unchanged fields. Step predicates get
`Fields::ALL`, and actions get nothing: only `init` and `next` are compiled.

Other work needs the same sets and derives them ad hoc or not at all:

- RFD0016 defers blame "between environment and system" to a separate RFD. Abadi and Lamport
  attribute a step by the variables it changes [OS]; that needs W, and G per conjunct.
- RFD0016's strict mode is exact only without hidden actions. Whether a hidden step can
  enable a guard is a question about hidden W against G.
- A driver replaying pinned inputs needs to know which inputs can disable each other.
- Write coverage (branch `cover-writes`) computes write targets in its own `writes.rs`.

One sound pass, with coarser views derived from its finest split, serves all of them.

The literature says not to expect much from POR. ProB's POR reduced 3.2% of B machines for
invariant checking, and some models grew [KL]. LTSmin's stubborn sets reduced 101 of 277
BEEM models, by about 20% on average; a variant raised average runtime from 167.6 s to
219.5 s [PA]. Large wins come from models with disjoint per-process state. Spock's realistic
multi-log models are keyed (a map per acceptor, per node), so field-grain POR will likely
reduce little on them. The pass justifies itself through the other consumers; POR is an
experiment the counter can end.

## Goals

- One pure engine pass that gives sound may-footprints for every action reachable from
  `next`, including hidden ones.
- A dynamic checker that fails a test when an observed step reads or writes outside its
  footprint.
- A precise statement of when a singleton reduction in multi-log search preserves the
  answer, with the cases where it does not as fixed tests.
- A node counter, so POR and key grain are built only when Spock's models show they pay.

## Non-goals

- Changing `spock_ir` or what a model means. `spock check` and `spock prove` answer as before.
- Key-grain footprints in the first slices.
- Blame itself. Footprints are the input to that RFD, not its answer.
- POR for `spock check`'s state-space search. Only the cut graph of several logs is in scope,
  and that graph is a DAG.
- Liveness. The theorems are about finite paths.

## Guide-level explanation

Paxos's `phase1b` (`specs/paxos.spock`):

```rust
action phase1b(self, a: Acceptor) -> State {
    any b in self.phase1a {
        require b > self.max_bal[a];
        let promise = Phase1b { acc: a, bal: b, mbal: self.max_vbal[a], mval: self.max_val[a] };
        Self { ..self, max_bal: self.max_bal.update(a, b), phase1b: self.phase1b | {promise} }
    }
}
```

At field grain its footprint is:

| Set | Fields |
|---|---|
| D | `phase1a` (the `any` domain) |
| G, require 1 part 1 | `max_bal` |
| U | `max_bal`, `max_vbal`, `max_val`, `phase1b` |
| W | `max_bal`, `phase1b` |
| W! | `max_bal`, `phase1b` |

`phase1b` reads `max_bal` in its guard and writes it in its update; `phase1b | {promise}`
writes the whole `phase1b` field and reads it. `phase1a(b)` writes `phase1a`, which is in
`phase1b`'s D, so `phase1a` can enable `phase1b`: the two are dependent. `phase1b(a1)` and
`phase1b(a2)` both write `max_bal`, so at field grain they are dependent too, though they
touch different keys. That is the case key grain would fix, and the case the node counter
has to justify.

The engine exposes the sets to its own consumers:

```rust
pub(crate) fn footprints(program: &Program) -> Footprints;

impl Footprints {
    pub fn action(&self, a: ActionId) -> &Footprint;   // unions over branches
    pub fn branch(&self, a: ActionId, b: Branch) -> &Footprint;
    pub fn guard(&self, a: ActionId, require: u32, part: u32) -> FieldSet;
    pub fn independent(&self, a: ActionId, b: ActionId) -> bool;
}
```

`FieldSet` holds field indices. `Fields(u64)`'s sharing of bit 63 by every field past the
63rd stays internal: a consumer never sees two fields as one.

No command changes in Slice 1. Showing footprints in `spock check --ir`, or warnings built on
them, is a front-end change, announced to that session before it merges (AGENTS.md).

## Reference-level explanation

### The pass

An action is a `Step` tree: `If { cond, then, otherwise: Stop }` for a `require`, `OneOf`
for `any`, `Bind` for a call to another action, `Yield(Expr)` for a successor. A write is not
an IR node; it is the yielded expression, usually `Update { base: Local(self), updates }`
with nested updates flattened to one path such as `[Field(m), Index(p), Field(a)]`.

Reads are every `Field(Local self, i)` in guards, `let` values, `OneOf` and `Random` domains,
`Match` scrutinees, update values, path keys and bind arguments, and transitively the reads
of called functions and of actions named by `enabled`. Which set a read joins follows where
it occurs: a `require`'s condition joins that conjunct's G, a domain joins D, everything a
yield's value depends on joins U. A `let` used by both a guard and an update joins both.

Four constructs rule out a one-level scan:

- **Tail `Bind`.** The callee's footprint, plus the argument reads at the binding site.
- **Non-tail `Bind`.** The callee's successor flows into the continuation, and its final
  `Update` has base `Local(s)`, not `self`. R is the callee's R and the continuation's reads,
  where a read of `s.f` on a bound successor counts as a read of `f`. W is the callee's W and
  the continuation's update paths. A `let` that aliases `self` is tracked the same way. The
  front end rejects an action that binds itself, so binds need no fixpoint.
- **`fn` calls.** A guard calling a method lowers to an opaque `Call(FnId, [Local self])`.
  Each function gets a per-parameter summary (which fields of parameter 0 it reads),
  instantiated at the call site, as Quint's effects are polymorphic over arguments [Q].
  Functions may recurse, so summaries are a fixpoint. An unknown callee reads every field.
- **`enabled(a(args))`.** Reads G ∪ D of `a`, including the guards inside `a`'s binds.

A yield that is not `Update { base: self }` (a `Struct`, or any other expression) writes
every field. A write under a branch the action does not read the condition of cannot occur
in the IR, since every branch's condition is a read; the frame condition below still uses
partial updates so that this stays true by definition.

The analysis is keyed by the action's `self` type. Refinement adds `next_to(self, target)`
per refined action and `steps_to` per action (RFD0005, RFD0001); those act on other structs
and matter only through `enabled` inside step properties, which stay at `Fields::ALL` until
step predicates get two-state reads. Hidden actions are analysed like any other. `use`,
`..base` models, symmetry and views add no IR constructs. Symmetry does move map values
across keys, so key-grain footprints must be checked against it.

Step properties need pre and post read sets for the reduction's visibility condition.
`Compiler::read` already receives the source (`Src::Cur` or `Src::Next`); splitting the mask
by source replaces `Fields::ALL` for step predicates.

### Grain

Slice 1 is the top-level field. Key grain is a small location algebra: map cells `m[k]` and
`dom(m)`; insert and delete write `dom(m)`; membership, `len` and iteration read `dom(m)`;
iteration and whole-map equality read every cell. Sets and sequences get length and
membership locations. A path key fixed by an argument is instantiated per instance; a key
no argument fixes widens to the field. No surveyed tool does parameter-indexed key
dependence, so this part is open design [BL; KL]. It is built only if the counter shows
field-grain POR leaving reduction on the table.

### Consumers

| Consumer | Sets | Grain | Too large / too small |
|---|---|---|---|
| POR, multi-log search | R = G∪U∪D, W per instance; per event R_e adds the fields `args_match` and the line read; cones of hidden instances | Field now; key for keyed models | Less reduction / **unsound**: wrong `Matches` or `Diverges`, missed violations |
| Visibility for POR | Invariant reads (exist); step-property pre and post reads (missing) | As above | Less reduction / missed violations |
| Online multi-log `enabled` | G∪D of the queried action, the line's reads and its cone; W of pending events | Key: inputs carry ids | Fewer cuts skipped / wrong `enabled` answers |
| Pinned-input dependence (RFD0016) | G∪D against others' W; U, W for commutation; hidden cones | Key | More serialization / more `none` and `some` goals; no false pass, since `spock trace` judges the run |
| Refusal blame | G per conjunct; hidden W; W! for "could not have fired" | Conjunct × field | More inconclusive / **false blame** |
| Guard coverage | G per conjunct; hidden W ∩ G | Conjunct × path | Labelled noise / an ill-posed goal looks reachable |
| Write coverage | W per branch and location; W! optional | Branch × path | Unreachable targets, the gate fails closed / **false green** |

No consumer needs W! for soundness. Its safe direction is the opposite of the may-sets:
under-approximate, and fall back to W [ME]. Separating G from U follows LTSmin, whose POR
derives "can enable" from W against guard reads alone and needs full R and W only for
commutation [KA; PA].

### The reduction

States are S = Π_{x∈X} D_x over locations X (fields, or cells and `dom` locations at key
grain). An instance α denotes a partial function s ↦ s ⊕ δ_α(s), where δ_α(s) is a partial
update. H is the set of hidden instances.

- **D1, sound footprint.** (R_α, W_α) is sound iff **F1 (frame):** dom(δ_α(s)) ⊆ W_α
  whenever α is enabled at s; and **F2 (locality):** s|R_α = t|R_α implies α is enabled at s
  iff at t, and δ_α(s) = δ_α(t). The partial update matters: "the successor is s with W
  overwritten" is false for `if c then x := 1` when x is not read.
- **D2, independence.** α ∥ β iff W_α ∩ (R_β ∪ W_β) = ∅ and W_β ∩ R_α = ∅. **Lemma 1
  (diamond):** under D1, independent instances neither enable nor disable each other, and
  s·α·β = s·β·α.
- **D3, events.** Event e is matched by M_e: steps of some α ∈ cand(e) that satisfy
  `args_match` and whose post-state agrees with e's observed fields, plus a stutter if e
  names no action. R_e = ∪R_α ∪ reads(`args_match`) ∪ Obs(e), W_e = ∪W_α, over every
  candidate. The unions are what make existential matching safe.
- **D4.** The macro step is T_e = H*;M_e.
- **D5.** cone(e) is the least set containing cand(e) and closed under adding any hidden
  instance dependent on a member.
- **D6.** Clos(s) = H*(s), the hidden closure.
- **D7.** O(e, c) is the remaining events on other logs that are not causally after e.

At a node (s, c) the reduced graph either expands every ready event, or fires one event e
that meets:

- **P1, persistence.** Every f ∈ O(e, c) is independent of every member of cone(e).
- **P0, enabled head.** T_e(s) ≠ ∅. BFS takes a cut's states together in one `step_many`,
  so this holds for every state of the cut, or the cut is expanded in full.
- **P2, visibility.** W(cone(e)) misses every invariant's reads and every step property's
  pre and post reads, and every step property is stutter-closed on its reads:
  t|R_P = t'|R_P implies P(t, t').

No C3 proviso is needed: the cut graph is a DAG. It returns if hidden closure is ever
deferred, since hidden cycles then become reduced cycles.

**Theorem A (acceptance and final closure).** If every singleton meets P1, then from every
reachable node the end states of matching fine paths that consume every remaining event
equal ∪{Clos(t) : (t, ⊤) reachable in the reduced graph}. So `Matches` iff `Matches`, and the
final closures are equal. The raw final-cut states of the reduced graph are only a subset.

**Theorem B (violations).** If every singleton meets P0, P1 and P2, and a violation is a
state, or a changing step, on some matching fine prefix, *including hidden steps after the
last event*, then the reduced graph has an invariant or step-property violation iff the full
graph has one. The witness, which violation BFS finds first, the outcome when both an
invariant and a property can fail, and `matched`, `frontier` and `TooMany` are not preserved.

*Proof sketch of A:* induction on the remaining events. Take a matching path π·γ·e·ρ with γ
the maximal hidden block before e. Split both π and γ into cone and rest, and move the rest
right past the cone and past e by Lemma 1: rest hidden steps are independent of the cone by
D5, O-events by P1. The prefix π_c·γ_c·e is one T_e edge of the reduced graph. *Of B:* P0
gives a T_e step even when the violating prefix σ never reaches e. Delete σ's cone steps; by
P2 the endpoint agrees with σ's on invariant reads, and each deleted cone step satisfies
every step property by stutter-closure.

**Status of the argument.** The theorems, their conditions, the proof sketches and the three
counterexamples below were written by Claude research agents. A first agent wrote a sketch
claiming a singleton reduction was exact; a second checked it against the sources and found
it wrong in four places (it did not split γ; it treated a disabled head as a dead node; it
ignored hidden steps after the last event; it took invariant reads as enough for
visibility). No human has reviewed either. Nothing is mechanized, and the counterexamples
were built by hand, not run. Only the conditions they adapt are sourced: persistent sets
[FG], ample sets C0-C3 [CL], Baier and Katoen's A1-A4 [BK], and strong stubborn sets for goal
reachability [AL]. POR proofs have a record of failing: a stubborn-set stutter-trace theorem
was "invalid in the general case" [NVW], and mechanizing a DPOR proof "exposed an invalid
lemma" [BrL]. The validation below exists because of that record. No reduced verdict should
be relied on before the oracle passes, and preferably before the Lean proof exists.

### Counterexamples (required regression tests)

1. **Disabled head.** Logs A = [e], B = [f]. e requires q = 1, and nothing writes q. f sets
   x := 1; the invariant is x = 0. P1 and P2 hold. Unreduced, f fires and the run is
   `InvariantViolated`. Reduced, the disabled e is picked and the run `Diverges`. P0 fixes it.
2. **Trailing hidden step.** e writes z; f sets x := 1. Hidden h requires x = 1 and sets
   y := 1. The invariant is ¬(x = 1 ∧ y = 1). Unreduced, node (0, 1) is interior, its closure
   fires h, and the invariant fails. Reduced, e then f reaches ⊤, where no closure is taken,
   and the run `Matches`. Closing over hidden steps at ⊤ fixes it.
3. **Goal counts.** As 2, without the invariant. The unreduced raw final states include one
   where h fired before e; the reduced ones do not. "Holds in k of n" differs; the closures
   agree. Counting over closures fixes it.

A fourth fixed test covers the γ split: a hidden step outside the cone, before e, that
conflicts with an event of another log.

### Prerequisites in existing code

Checking the theorem against the engine found two issues that exist without any reduction.

1. **Multi-log BFS does not close at the final cut.** `trace/logs.rs` (from
   `rfd0008-slice3-merge`, 8338fb6; the same code on `test-generation`) returns `Matches`
   as soon as a layer holds the full cut, `layer.iter().find(|(cut, _)| shape.done(cut))`,
   without that node's hidden closure. Every interior node is closed by `step_many`, which
   checks invariants on the closure. So the unreduced engine's `InvariantViolated` already
   depends on the order: in counterexample 2, f·e checks h's state at an interior cut and
   e·f never does. The fix is one closure per accepting run. Whether single-log `spock trace`
   (Slice 1) has the same gap is unverified; if it does, shipped `spock trace` has it.
2. **Goal and `enabled` counts use raw candidate states.** On `goal-check` (5a19498), goal
   counts are over the post-match candidate states without their closure (`trace.rs`
   L785-812), and `Session::enabled` uses the same raw set as its denominator (L620-635,
   L740-782). The states a run could be in after the last event include any hidden steps
   since. Under reduction only closures are preserved, so raw counts would also differ
   between reduced and unreduced runs. The fix is to count over Clos(final states), or to
   turn reduction off for `--goal`. The decision belongs to RFD0016 or RFD0008; Theorem A
   depends on it.

### The dynamic checker

The pass is the link no proof covers, so a debug-mode checker runs it against the engine
over `specs/`, the examples and the oracle's random models.

- **Writes:** `layout.changed(cur, succ) ⊆ W(site.action)` in the emit callback. It compares
  states only, so it runs unchanged on machine code and the wasm VM loop. The emit's `Site`
  names the outermost naming frame, so it checks the composed footprint, non-tail callees
  included, which is what consumers use.
- **Reads, on the VM loop only:** slots touched by `LoadCur`, and by `GetSlot`, `HasSlot`
  and `LoadField` with `src == Cur`; `CopyField` and the emit's copy mask are frame copies,
  not reads. Machine code inlines `LoadCur` and `GetSlot` with no hook, and adding one would
  change the bytecode-to-native contract AGENTS.md requires to stay equal. The pass is over
  backend-independent IR and backend equality is tested on its own, so the VM suffices.
  Reads before `next`'s `any` belong to every branch; the first check is the weaker
  "observed ⊆ ∪R over the actions whose sites emitted".
- **Perturbation (both backends):** at a sampled reachable state, randomize locations
  outside R(α), and assert enabledness and δ_α are unchanged. This checks F2 directly and
  catches reads tracing misses, such as whole-`self` equality.
- **Diamonds (both backends):** run independent pairs in both orders and compare successor
  sets. This is what POR consumes.
- **Cross-checks:** the pass's invariant reads ⊇ the compiled `Predicate::reads`; if W! is
  emitted, every must-write path is assigned.

### The oracle

As RFD0008 validated Slice 3, a brute-force oracle decides whether reduction is right.

- **Models:** two to four fields over {0, 1, 2} and an optional two-key map; two to five
  actions with random guards and partial updates, footprints known by construction; zero to
  three hidden actions (local, shared, enabling chains); invariants and an `[A]_v` step
  property. Logs projected from a random run, with names, arguments or fields dropped,
  stutters inserted, lines split over two or three logs, and half mutated. At least one
  model has disjoint per-log state: `lost_update` conflicts everywhere and shows no
  reduction.
- **Three answers per case:** every linearization through the single-log checker, the
  unreduced engine, the reduced engine.
- **Assertions:** `Matches` iff `Matches`; equal final closures; equal *existence* of a
  violation under ⊤-closure semantics, not equal outcome kinds; every reported witness
  replays; reduced node counts at most unreduced. With one log, reduction is a byte-identical
  no-op (`spock_oracle --baseline`).
- **Mutants**, each of which must be caught: drop P0; drop the γ split; skip the ⊤ closure;
  drop Obs(e); drop cones; treat unnamed lines as independent; mix field-grain writes with
  key-grain reads; skip P2 for step properties.

Optionally, Theorems A and B in Lean 4 under `formal/`, zero-Mathlib like
`formal/TypedTLA`. They are about finite paths over a DAG: one permutation-swap lemma and
induction on remaining events, no coinduction. Isabelle's POR entry took about 13k lines,
7k of them a language and its analysis [BrL]; this would be far smaller, a guess of 1.5-3k
lines, not a measurement. A mechanization would have rejected the first sketch. No option
proves the pass meets F1 and F2; that is the dynamic checker's job.

## Drawbacks

- Field grain is coarse on keyed models: every `phase1b(a)` conflicts with every other. The
  reduction may never pay, and the counter may end it.
- Function summaries and non-tail binds are where the pass is most likely wrong; the
  perturbation test is the backstop, and it samples.
- The theorem is unreviewed. A wrong condition gives wrong verdicts, not slow ones.
- Two analyses of reads exist side by side, the pass and `Compiler::read`, held together only
  by a cross-check.

## Rationale and alternatives

- **A per-action accumulator in the compiler.** Extend `Compiler::read` into frames. Inlined
  callees' reads would merge into the caller unless frames separate them, writes from the
  copy mask are exact only for `Update { base: self }`, and the result is tied to codegen.
  Rejected; the hook stays as a cross-check.
- **Footprints in `spock_ir`.** The IR is the front-end session's contract (AGENTS.md). A
  pass that only reads `&Program` stays in the engine, as `hoist.rs`, `requires.rs` and
  `conditions.rs` do. The IR changes only if footprints must cross the contract.
- **Semantic writes** (only locations a step can change). Smaller, but must be proved per
  case; syntactic writes are the safe superset.
- **Key grain first.** Most of the expected gain, most of the design risk, and no
  measurement yet saying it pays [KL; PA].
- **Reduction without footprints** (dynamic POR). It discovers dependence by running steps,
  which the batch cut search does not do, and it still needs the same theorem.

## Prior art

- **Static dependence by shared variables:** "pairs of transitions that share a variable,
  which is changed by at least one of them, are dependent" [CL].
- **LTSmin's dependency matrix:** "it is always safe to assume that groups/labels do depend
  on a state slot" [KA]; separate guard reads for "can enable"; may- and must-writes [ME].
- **ProB:** read and write sets per B operation; `f(X) := E` makes an operation depend on all
  of `f`, and such high-level constructs are named the root cause of POR failing on B [BL;
  KL]. ProB treats a branch-only write as a read, the issue F1's partial update handles.
- **Quint's effect system:** effects polymorphic over arguments, invisible to users [Q].
- **Strong stubborn sets** for goal reachability, which may include disabled operators [AL];
  Theorem A has their shape, stated for final closures, which they do not claim.
- **Isabelle AFP Partial Order Reduction** [BrL]: ample sets, LTL-X, infinite words.

## Unresolved questions

### Before acceptance (for Leo)

1. **Grain.**
   - (a) field now, key later behind the node counter;
   - (b) key from the start.

   Recommendation (a).
2. **Placement.**
   - (a) a pure engine pass, `footprint.rs`, no IR change;
   - (b) a footprint field in `spock_ir`, filled by the front end.

   Recommendation (a).
3. **Writes.**
   - (a) syntactic writes, the safe superset;
   - (b) semantic writes, locations a step can change.

   Recommendation (a).
4. **Goal and `enabled` counts.**
   - (a) count over the hidden closure of the final states, reduced or not;
   - (b) keep raw counts, and turn reduction off for `--goal`.

   Recommendation (a): raw counts are already wrong under hidden actions.
5. **POR default.**
   - (a) off until the counter shows reductions on Spock's models;
   - (b) on once the oracle passes.

   Recommendation (a).
6. **The ⊤ closure in single-log `spock trace`.**
   - (a) check Slice 1's path, and close at the last event if it does not, as a fix before
     this RFD;
   - (b) close only in multi-log search.

   Recommendation (a): an invariant a hidden step breaks after the last line is a violation
   either way.
7. **Lean proof.**
   - (a) required before POR is on by default;
   - (b) optional; the oracle suffices.

   Recommendation (a).

### During implementation

- How per-branch attribution of reads in the VM checker handles reads before `next`'s `any`.
- Whether `Footprints` is cached with the compiled program or recomputed per command.

## Rollout

1. **Slice 1:** `footprint.rs` at field grain, with G per conjunct, U, D, W, function
   summaries, binds and `enabled`; the dynamic checker over `specs/` and the examples;
   `spock_oracle --baseline` shows no answer changes.
2. **Slice 2:** the prerequisites: the ⊤ closure in multi-log BFS (and single-log if
   needed), and closure-based goal and `enabled` counts. The brute-force oracle with the
   three counterexamples, the γ-split test and the mutants.
3. **Slice 3:** POR in `trace/logs.rs`, default off, with the reduced/total node counter in
   the report. Turned on only if the counter shows reductions on Spock's own multi-log
   models and Unresolved question 7 is met.
4. **Slice 4:** RFD0016's consumers: pinned-input dependence, environment and system
   ownership and hidden-guard lints, per-conjunct guard reads for blame and coverage.
5. **Slice 5:** key grain, if the counter justifies it, checked against symmetry.

## Future possibilities

- Footprints in `spock check --ir`, and lints: a guard no action's W touches is constant; a
  hidden action whose W meets a guard's G can satisfy it behind the driver's back.
- A cone-of-influence refinement of RFD0002's cache key. Low value: every edit to `next`
  already changes the key.
- Reduction in `spock check` itself, which needs C3 and is a different theorem.
- Online multi-log `Session`s (#28), whose `enabled` answers "some", not "all" or counts, at
  interior cuts.

## References

- [R] Research report "Spock action read and write footprints" and its notes; it supersedes
  the Slice 3 limits and write-coverage reports where they disagree.
- [FG] C. Flanagan, P. Godefroid. Dynamic Partial-Order Reduction for Model Checking
  Software. POPL 2005 (Def. 2, persistent sets).
- [CL] E. Clarke. CMU 15-820A, lecture 7, partial order reduction (C0-C3).
- [BK] C. Baier, J.-P. Katoen. Principles of Model Checking; RWTH lecture 17 (A1-A4).
- [AL] Y. Alkhazraji, M. Wehrle, R. Mattmüller, M. Helmert. A Stubborn Set Algorithm for
  Optimal Planning. ECAI 2012.
- [NVW] T. Neele, A. Valmari, T. Willemse. The Inconsistent Labelling Problem of
  Stutter-Preserving Partial-Order Reduction. arXiv:1910.09829.
- [BrL] J. Brunner, P. Lammich. Formal Verification of an Executable LTL Model Checker with
  Partial Order Reduction. JAR 2018; AFP entry Partial_Order_Reduction.
- [KA] G. Kant et al. LTSmin: High-Performance Language-Independent Model Checking. TACAS
  2015.
- [PA] E. Pater. Partial Order Reduction for PINS. MSc thesis, Twente, 2011.
- [ME] J. Meijer. Efficient Learning and Analysis of System Behavior. PhD thesis, Twente
  (may- and must-write).
- [BL] J. Bendisposto, M. Leuschel et al. Partial order reduction in ProB. arXiv:1603.04401.
- [KL] P. Körner, M. Leuschel. Towards Practical Partial Order Reduction for High-Level
  Formalisms (analysis of POR in ProB). VSTTE 2022.
- [Q] Quint ADR004, the effect system.
- [OS] M. Abadi, L. Lamport. Open Systems in TLA. PODC 1994.
