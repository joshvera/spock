# RFD0017 - Action footprints: read and write sets for coverage, strict refusals and lints

- Feature Name: `action_footprints`
- Status: Draft, not built (open questions settled 2026-12-06; reviewed against the code at
  test-generation 7d601a1 on 2026-12-06, see "State of the code")
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0004](RFD0004-compiled-engine.md) (`Fields`),
  [RFD0008](RFD0008-trace-validation.md), [RFD0016](RFD0016-test-generation.md) (fork: [extensions](RFD0016-fork-extensions.md))

## Summary

A footprint is what an action may read and write. One pure pass over a `spock_ir::Program`,
`spock_engine/src/footprint.rs` beside `requires.rs`, gives each action, and each of its `any`
branches, three may-sets:

- **G**, the fields that decide whether it is enabled: its guards, kept per `require`
  conjunct and indexed as `requires.rs` indexes them (require *k*, part *j*), and the
  domains of its arguments and `any`s;
- **U**, the fields the values it writes read;
- **W**, the fields it may write, with the update path of each write recorded as the IR
  already flattens it.

R = G ∪ U. Nothing in `spock_ir` changes. Every consumer is sound when the sets are too
large, and loses only precision.

The consumers are RFD0016's: strict refusals under hidden actions, guard lints, and write and
guard coverage, with `writes.rs` moved onto the pass's site walk and paths. **The pass does
not merge without one of them shipped beside it.**

Partial-order reduction (POR) in multi-log search is out of scope; Future possibilities says
when it could return, and the earlier sketch is an unreviewed
[note](../notes/footprint-por-sketch.md).

## State of the code

Reviewed against test-generation 7d601a1 (2026-12-06):

- No slice is built. There is no `footprint.rs`; `Compiler::read` still records reads only
  for current-state predicates and gives step predicates `Fields::ALL` (slice a).
- Question 1 is built and merged: the final states and cuts are closed under hidden steps
  (RFD0008, "one closure"; `crates/spock_engine/tests/trace_final_closure.rs`). The two
  counts it also asked for were removed by the trace cleanup (Phase 4): `--goal` is gone, and
  `Session::enabled`, behind `spock trace --strict`, counts over the closure only.
- Slice d is built, as the `multilog_stats` bench in `spock_engine`, not a `trace` flag.
- Generated cases (RFD0016) don't drive hidden steps: a goal whose witness takes one marks it
  `either` and the case is not drivable. Strict refusals under hidden actions are
  `spock trace --strict`'s job, so that consumer below is a pre-check at most.
- Guard and write coverage are on trial: eval run 3b decides whether each family stays on the
  trunk (Josh, 2026-12-06, by the pre-registered rule). If a family moves to `exp/`, its
  consumer row and slice c go with it, and guard lints remain the shipped consumer.

## Motivation

The engine has no footprints. Its only read analysis is `Compiler::read`, which ORs field
bits into `Predicate::reads` while an invariant compiles; step predicates get `Fields::ALL`
and actions get nothing. Work in flight needs the sets and derives them ad hoc or not at all:

- **Strict refusals.** RFD0016's strict mode is exact only without hidden actions.
  `Session::enabled`, behind `spock trace --strict`, answers whether an input is enabled in
  all, some or none of the states the run could be in, closed under hidden steps; a static fact is cheaper and known before the
  run: if no hidden action's W meets an action's G, hidden steps cannot change whether that
  action is enabled, and a refusal of it is the implementation's.
- **Guard lints.** A guard whose G no action writes is constant. A goal reachable only
  through a hidden action's writes is ill-posed as a test target. Both are cheap and fail
  soft.
- **Write coverage.** `writes.rs` is a mutant generator, not a write-set analysis. The pass
  can give it its walk over `let`s and yields, its update paths, and which sites reach the
  successor: a mutant of a `let` only guards read can't change a state.

## Goals

- Sound may-footprints, with write paths, for every action reachable from `next`, hidden
  ones included, from one pure engine pass.
- A write check and a perturbation test that fail when a step escapes its footprint.
- One shipped consumer in the same change.

## Non-goals

- Changing `spock_ir` or what a model means: every command answers as before.
- Argument-instantiated keys (`max_bal[a]` as one location per `a`). Paths keep their key
  expressions; instantiating them waits for a consumer.
- POR, blame and pinned-input dependence. See Future possibilities.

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

Its footprint:

| Set | Fields | Paths |
|---|---|---|
| G, domain | `phase1a` | `phase1a` |
| G, require 1 part 1 | `max_bal` | `max_bal[a]` |
| U | `max_bal`, `max_vbal`, `max_val`, `phase1b` | |
| W | `max_bal`, `phase1b` | `max_bal[a]`, `phase1b` |

`phase1b | {promise}` writes the whole `phase1b` field and reads it. `phase1a(b)` writes
`phase1a`, which is in `phase1b`'s G, so `phase1a` can enable `phase1b`. If `phase1a` were
hidden, a driver's strict refusal of `phase1b` would be inconclusive; since it is not, a
refusal in a state the model enables is the implementation's.

The engine exposes the sets to its own consumers:

```rust
pub(crate) fn footprints(program: &Program) -> Footprints;

impl Footprints {
    pub fn action(&self, a: ActionId) -> &Footprint;   // unions over branches
    pub fn branch(&self, a: ActionId, b: Branch) -> &Footprint;
    pub fn guard(&self, a: ActionId, require: u32, part: u32) -> FieldSet;
    pub fn writes(&self, a: ActionId, b: Branch) -> &[Path];
    pub fn independent(&self, a: ActionId, b: ActionId) -> bool;
}
```

`FieldSet` holds field indices, so `Fields(u64)`'s shared bit 63 never shows.

Lints are a front-end change, announced to that session before they merge (AGENTS.md).

## Reference-level explanation

### The pass

An action is a `Step` tree: `If { cond, then, otherwise: Stop }` for a `require`, `OneOf`
for `any`, `Bind` for a call to another action, `Yield(Expr)` for a successor. A write is not
an IR node; it is the yielded expression, usually `Update { base: Local(self), updates }`
with nested updates flattened to one path such as `[Field(m), Index(p), Field(a)]`. Slice b
keeps paths for G as well as W, per action, branch and site (each `let` and yield); a field
chain in a guard is a path too. Field grain, action unions and the union of hidden W are
cached projections: the path's first step, and unions.

Reads are every `Field(Local self, i)` in guards, `let` values, `OneOf` and `Random` domains,
`Match` scrutinees, update values, path keys and bind arguments, and transitively the reads
of called functions and of actions named by `enabled`. A `require`'s condition joins that
conjunct's G, a domain joins G's domain part, everything a yield's value depends on joins U.
A `let` used by both a guard and an update joins both.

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
- **`enabled(a(args))`.** Reads G of `a`, including the guards inside `a`'s binds.

A yield that is not `Update { base: self }` writes every field. Hidden actions are analysed
like any other; `use`, `..base` models, symmetry and views add no IR constructs.

The pass runs on the model's `Program`, never on `writes.rs`'s copy with goal actions. A
goal copy `a!k` has G(a), R(a) and the mutated expression's reads, and an empty W, since it
yields `self` or nothing.

### The contract

States are S = Π_{x∈X} D_x over fields X. An instance α (an action with its arguments and
`any` branch fixed) denotes a partial function s ↦ s ⊕ δ_α(s), where δ_α(s) is a partial
update.

- **D1, sound footprint.** (R_α, W_α) is sound iff **F1 (frame):** dom(δ_α(s)) ⊆ W_α
  whenever α is enabled at s; and **F2 (locality):** s|R_α = t|R_α implies α is enabled at s
  iff at t, and δ_α(s) = δ_α(t). The partial update matters: "the successor is s with W
  overwritten" is false for `if c then x := 1` when x is not read.
- **D2, independence.** α ∥ β iff W_α ∩ (R_β ∪ W_β) = ∅ and W_β ∩ R_α = ∅. **Lemma 1
  (diamond):** under D1, independent instances neither enable nor disable each other, and
  s·α·β = s·β·α.

Strict refusals use F2 restricted to G: a hidden step that leaves G alone leaves α's
enabledness alone.

### Checking the pass

The pass is the link no proof covers, so a debug-mode check runs it against the engine over
`specs/`, the examples and the oracle's random models.

- **Writes:** `layout.changed(cur, succ) ⊆ W(site.action)` in the emit callback. It compares
  states only, so it runs on both backends, and the emit's `Site` names the outermost naming
  frame, so it checks the composed footprint consumers use.
- **Perturbation (both backends):** at a sampled reachable state, randomize fields outside
  R(α) and assert enabledness and δ_α are unchanged. This checks F2 directly.
- **Cross-check:** the pass's invariant reads ⊇ the compiled `Predicate::reads`.

### Consumers

| Consumer | Sets | Grain | Too large / too small |
|---|---|---|---|
| Strict refusals under hidden actions | G of the input's action; W of hidden actions | Field | More inconclusive refusals / a refusal blamed on the implementation that a hidden step caused |
| Guard lints | G per conjunct; W of all actions; hidden W | Conjunct × path | Fewer lints / a constant guard reported as live, or the reverse |
| Guard coverage | G per conjunct; hidden W ∩ G | Conjunct × path | Labelled noise / an ill-posed goal looks reachable |
| Write coverage | Sites, update paths per yield, which `let`s reach U or W | Branch × site × path | Mutants searched in vain / **false green** |
| Step-property reads | Pre and post reads, from `Compiler::read` | Field | Skips fewer checks / misses a violation |

### Related issues found

The earlier draft found two issues that exist without footprints, tracked apart from this RFD.
Both are closed on the trunk: the first by the final closure (question 1), the second by the
trace cleanup, which keeps one count over the closure. The text below is kept as it was found.

1. **Hidden steps after the last event.** `breadth` in `trace/logs.rs` (RFD0008 Slice 3,
   branch `rfd0008-slice3-merge`) returns `Matches` as soon as a layer holds the full cut,
   without that node's hidden closure, while `step_many` closes and checks every interior
   cut. BFS explores every order, so the verdict is not order-dependent; the wart is that a
   trailing hidden step is checked only if an unrelated event is still pending on another
   log. Single-log `spock trace` has the same gap: `step_many` closes only before an event
   (read from the code at ba2895c, untested). Interior closure checks dead-end hidden
   branches too, so verdicts aren't prefix-monotone: a trace can match while it and any one
   more line fail on a state reachable before that line. A failing multi-log test is on
   branch `final-closure-test`. Whether this is a bug is question 1.
2. **Goal and `enabled` counts use raw states.** On branch `goal-check` (5a19498),
   `Progress::goal`, behind `Session::goal`, counts over the post-match candidate states
   without their hidden closure, and `Progress::enabled`, behind `Session::enabled`, uses the
   same raw set as its denominator (`crates/spock_engine/src/trace.rs`). That raw set is
   where the run was at its last line, the one point the log pins, so question 1's
   recommendation keeps both on it and shows the closure's answer only when it differs.

## Drawbacks

- Function summaries and non-tail binds are where the pass is most likely wrong; the
  perturbation test, which samples, is the backstop.
- Two read analyses, the pass and `Compiler::read`, held together only by a cross-check.
- Field grain is coarse on keyed models (every `phase1b(a)` writes `max_bal`): consumers lose
  precision, not soundness.

## Rationale and alternatives

- **A per-action accumulator in `Compiler::read`.** Inlined callees' reads merge into the
  caller, copy-mask writes are exact only for `Update { base: self }`, and it is tied to
  codegen. Rejected; the hook stays as a cross-check.
- **Footprints in `spock_ir`.** The IR is the front-end session's contract (AGENTS.md); a
  pass that only reads `&Program` stays in the engine, as `requires.rs` does.
- **Semantic writes** (only locations a step can change). Smaller, but must be proved per
  case; syntactic writes are the safe superset.
- **Each consumer its own scan**, as `writes.rs` does today. The scans drift apart.
  Question 2 decides this.
- **POR as the headline consumer**, as the earlier draft had it. It carried the whole
  soundness burden, for a gain the draft itself did not expect. Parked.

## Prior art

- **Static dependence by shared variables:** "pairs of transitions that share a variable,
  which is changed by at least one of them, are dependent" [CL].
- **LTSmin's dependency matrix:** "it is always safe to assume that groups/labels do depend
  on a state slot" [KA]; separate guard reads for "can enable" [PA].
- **ProB:** read and write sets per B operation; `f(X) := E` depends on all of `f` [BL; KL].
  It treats a branch-only write as a read, the issue F1's partial update handles.
- **Quint's effect system:** effects polymorphic over arguments [Q].
- **Trace and history checkers** use no POR: TLA+ trace validation [TV], TraceLink [TL],
  Porcupine, Knossos [KN] and Pine [PI] rely on memoization, ordering hints and heuristics;
  Pine reports 180-370x from ordering hints alone.
- **POR on realistic models** reduces 5-90% where it works at all, no more than dead-variable
  reduction [PE]; ProB's reduced 3.2% of B machines [KL], LTSmin's about 20% on 101 of 277
  BEEM models [PA].

## Unresolved questions

### Settled (by Josh Vera, 2026-12-06; the literature is in [OQ])

1. **Does a trace vouch for hidden steps after its last event?** Settled, (a): close the final
   set and the final cut under hidden steps and check invariants there, for one trace and for
   several logs alike. This keeps RFD0008's settled Q2(b), "every state a matching behavior can
   reach", and makes verdicts prefix-monotone; some traces that pass today will fail. Whether a
   trace matches is unchanged. The closure is built and on the trunk, and RFD0008 states it. The two counts this
   answer also asked for (at the last line and over the closure) were built, then removed by
   the trace cleanup: `--goal` is gone and `Session::enabled` counts over the closure only.
   The refusals testbed [RT] showed the closure count alone kept only 2 of the 4 refusal bugs
   catchable right after a logged line; that loss was accepted for one semantics.
2. **One engine pass at path grain for every consumer?** Settled, (a): one pass, per action,
   branch and site, with function summaries, not cloning, keeping paths for G as well as W.
   `writes.rs` stays a mutant generator and takes the pass's site walk, its update paths and a
   reaches-successor bit that prunes mutants which can't matter. LTSmin [KA] and ProB [BL; KL]
   share one analysis among clients the same way.
3. **Which consumer ships with the pass?** Settled, (b), guard lints, by the refusals testbed
   [RT] (lossy Paxos with hidden `lose_1a`, `resend_1a`, `lose_2a`; 5 seeded refusal bugs,
   3 correct fault policies). The static rule ("no hidden W meets G") never disagreed with the
   truth (1,272 of 1,272 records under `lossy`, 6,671 of 6,671 under `lossy_retransmit`) and
   cost about a fifth of today's strict trick in `spock trace` calls, but it decided only 20%
   of refused probes under `lossy`, below the 25% bar; under `lossy_retransmit` it decided 78%
   but missed a bug the closure caught. Today's strict trick blamed correct implementations
   (13 at the line, 43 after hidden steps), so the harness is right to refuse it under
   `hidden`. Strict refusals under hidden actions go through `spock trace --strict`
   (`Session::enabled` over the closure) instead, and generated cases don't drive hidden
   steps (RFD0016); the static rule stays a cheap pre-check to revisit when a model has few hidden
   writes.

## Rollout

1. **Slice a:** step-property reads via `Compiler::read` split by `Src` (`Src::Cur`,
   `Src::Next`), replacing `Fields::ALL` for step predicates. Independent of the pass.
2. **Slice b:** `footprint.rs` at path grain for G and W, per action, branch and site, with
   field grain as a projection; G per conjunct and domain, U, W, function summaries, binds
   and `enabled`; the write check and perturbation over `specs/` and the examples;
   `spock_oracle --baseline` shows no answer changes; and one shipped consumer, guard lints
   as warnings (question 3).
3. **Slice c, only for the families eval 3b keeps:** write and guard coverage on the pass; `writes.rs` skips mutants at sites
   that reach no successor, tested against what `specs/` killed before.
4. **Slice d:** cut and width counters for multi-log search. Built, as the
   `multilog_stats` bench in `spock_engine` (not a report field or a `trace` flag).

## Future possibilities

- **POR in multi-log search, only if the `multilog_stats` measurement shows real cost that
  barriers, bounded in-flight work, more edges and partitioning by correlation id cannot fix;
  try partitioning first.** Slice 3 already keeps each (state, cut) once, so the interleaving
  blow-up is gone and what remains is the cut count, which is FPT in the number of logs:
  O(c^k·poly(n)), with at most 1 + n·2^(k−1) frontier nodes [LM]. The measurement counts
  cuts, states, the widest layer, cuts with two or more ready heads, and the best-case
  saving, from whether some ready head commutes with all others, on EWD998 split into 5 node
  logs, Paxos with 3-5 acceptor logs, and the inbox example. If the best case is under 2x or
  the wall time under 1 s, POR is dropped. Partitioning [HK] needs the same footprints, at key
  grain, and far less proof. The earlier draft's theorems, counterexamples and mutants are in
  [footprint-por-sketch.md](../notes/footprint-por-sketch.md), unreviewed.
- **Frame conditions for the prover.** Whether `spock prove` (RFD0009) wants W as a frame
  condition, discharging consecution for an invariant whose reads miss an action's W without
  encoding the action, is open. It would need F1 proved, not tested.
- **Argument-instantiated keys**, for partitioning, pinned-input dependence (RFD0016) and an
  online multi-log `enabled` (#28). Symmetry moves map values across keys, so key-grain
  footprints must be checked against it.
- **Refusal blame**, once an RFD defines environment and system ownership; Abadi and Lamport
  attribute a step by the variables it changes [OS].

## References

- [R] Research notes "Spock action read and write footprints", incl. `por_alternatives.md`.
- [OQ] Report "RFD0017 open questions literature", 2026-12-06.
- [CL] E. Clarke. CMU 15-820A, lecture 7, partial order reduction.
- [KA] G. Kant et al. LTSmin. TACAS 2015.
- [PA] E. Pater. Partial Order Reduction for PINS. MSc thesis, Twente, 2011.
- [BL] J. Bendisposto, M. Leuschel et al. Partial order reduction in ProB. arXiv:1603.04401.
- [KL] P. Körner, M. Leuschel. Towards Practical Partial Order Reduction for High-Level
  Formalisms. VSTTE 2022.
- [Q] Quint ADR004, the effect system.
- [OS] M. Abadi, L. Lamport. Open Systems in TLA. PODC 1994.
- [PE] R. Pelánek. Fighting State Space Explosion: Review and Evaluation. FMICS 2008.
- [HK] A. Horn, D. Kroening. Faster Linearizability Checking via P-Compositionality.
  arXiv:1504.00204. Porcupine partitions the same way.
- [LM] Lee Zheng Han, U. Mathur. Fixed Parameter Tractable Linearizability Monitoring.
  doi:10.1145/3808315; arXiv:2509.05586. Earlier project notes list it as PLDI 2026 (PACMPL
  10, art. 237); the arXiv version names no venue.
- [TV] H. Cirstea, M. Kuppe, S. Merz et al. Validating Traces of Distributed Programs Against
  TLA+ Specifications. arXiv:2404.16075.
- [TL] TraceLink. OOPSLA 2025.
- [KN] K. Kingsbury. Computational techniques in Knossos.
- [PI] Pine. arXiv:2608.17388.
- [RT] Refusals testbed: joshvera/conformance-testbed, branch claude/project-thread-5qvhiz,
  `cargo xtask refusals`; results in specs/lossy and crates/drivers/lossy.
