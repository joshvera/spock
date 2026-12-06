# Footprint-based partial-order reduction for multi-log search: a sketch

> Unreviewed; written by Claude research agents; not part of any accepted design.

This note holds the partial-order reduction (POR) material that was cut from
[RFD0017](../rfds/RFD0017-action-footprints.md) when that RFD was rescoped to coverage, strict
refusals and lints. It is kept so the work is not lost, not because anyone plans to build it.
RFD0017's Future possibilities says when it would be worth reopening: only if the
`multilog-counters` measurement shows real cost that barriers, bounded in-flight work, more
edges and partitioning by correlation id cannot fix. Partitioning comes first.

It uses RFD0017's definitions: D1 (sound footprint: frame F1 and locality F2), D2
(independence) and Lemma 1 (diamond). Nothing here is mechanized, and the counterexamples
were built by hand, not run.

## Terms

An *instance* is an action with its arguments and an `any` branch fixed, so that it is
deterministic. A *cone* is the set of hidden instances that can affect an event's match.
*Final closure* is the set of states reachable from the final cut's states by hidden steps
alone. H is the set of hidden instances.

## Definitions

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

## Theorems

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

Theorem B depends on hidden steps after the last event counting as part of the run. Whether
they do is RFD0017's first unresolved question; the branch `final-closure-test` holds the
failing test for today's unreduced engine.

## Status of the argument

A first agent wrote a sketch claiming a singleton reduction was exact; a second checked it
against the sources and found it wrong in four places (it did not split γ; it treated a
disabled head as a dead node; it ignored hidden steps after the last event; it took invariant
reads as enough for visibility). No human has reviewed either. Only the conditions they adapt
are sourced: persistent sets [FG], ample sets C0-C3 [CL], Baier and Katoen's A1-A4 [BK], and
strong stubborn sets for goal reachability [AL]. POR proofs have a record of failing: a
stubborn-set stutter-trace theorem was "invalid in the general case" [NVW], and mechanizing
a DPOR proof "exposed an invalid lemma" [BrL].

## Counterexamples

Each would be a regression test if POR were ever built.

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

A fourth test covers the γ split: a hidden step outside the cone, before e, that conflicts
with an event of another log.

## Validation it would need

- **Diamonds** (both backends): run independent pairs in both orders and compare successor
  sets. This is what POR consumes, and only POR.
- **A brute-force oracle**, as RFD0008 validated Slice 3.
  - Models: two to four fields over {0, 1, 2} and an optional two-key map; two to five
    actions with random guards and partial updates, footprints known by construction; zero
    to three hidden actions (local, shared, enabling chains); invariants and an `[A]_v` step
    property. Logs projected from a random run, with names, arguments or fields dropped,
    stutters inserted, lines split over two or three logs, and half mutated. At least one
    model has disjoint per-log state: `lost_update` conflicts everywhere and shows no
    reduction.
  - Three answers per case: every linearization through the single-log checker, the
    unreduced engine, the reduced engine.
  - Assertions: `Matches` iff `Matches`; equal final closures; equal *existence* of a
    violation under ⊤-closure semantics, not equal outcome kinds; every reported witness
    replays; reduced node counts at most unreduced. With one log, reduction is a
    byte-identical no-op (`spock_oracle --baseline`).
- **Mutants**, each of which must be caught: drop P0; drop the γ split; skip the ⊤ closure;
  drop Obs(e); drop cones; treat unnamed lines as independent; mix field-grain writes with
  key-grain reads; skip P2 for step properties.

## Why it is parked

- Slice 3 already keeps each (state, cut) once, so the exponential cost in interleavings is
  gone. What remains is the number of consistent cuts, which is FPT in the number of logs
  [LM].
- Where the cut count bites, models are keyed (`max_bal[a]`), and field-grain P1 fails on
  every pair. Key grain is open design no surveyed tool has done [BL; KL].
- Theorem B does not preserve the witness, the outcome kind, `matched`, `frontier` or
  `TooMany`, which are RFD0008's report.
- No surveyed trace or history checker uses POR (TLA+ trace validation, TraceLink, Porcupine,
  Knossos, Pine); they rely on memoization, ordering hints and partitioning.
- On realistic models POR reduces 5-90% where it works at all [PE]; ProB reduced 3.2% of B
  machines [KL]; LTSmin's stubborn sets reduced 101 of 277 BEEM models, about 20% on average
  [PA].

## References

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
- [BL] J. Bendisposto, M. Leuschel et al. Partial order reduction in ProB. arXiv:1603.04401.
- [KL] P. Körner, M. Leuschel. Towards Practical Partial Order Reduction for High-Level
  Formalisms. VSTTE 2022.
- [PA] E. Pater. Partial Order Reduction for PINS. MSc thesis, Twente, 2011.
- [PE] R. Pelánek. Fighting State Space Explosion: Review and Evaluation. FMICS 2008.
- [LM] Lee Zheng Han, U. Mathur. Fixed Parameter Tractable Linearizability Monitoring.
  doi:10.1145/3808315; arXiv:2509.05586.
