# F0009 - Past properties and traces: write history as ghost fields; no trace monitor for now

- Feature Name: `past_properties_and_traces`
- Status: Decided, deferred (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-07
- Builds on: [RFD0008](RFD0008-trace-validation.md), [RFD0012](RFD0012-branching-and-bounded-properties.md)
  ("Asking about the past"), [RFD0015](RFD0015-continuous-trace-monitor.md)
- Examples: [`specs/history_idioms.spock`](../../specs/history_idioms.spock),
  [`specs/history_ghost_map.spock`](../../specs/history_ghost_map.spock)

## Summary

`spock trace` does not check past properties (`once`, `historically`, `since`,
`prev_distinct`), and this fork will not add a past monitor to it for now. A ghost field per
past operator, updated by RFD0012's table and read by an invariant or a step property, gives
the same verdict, and `spock trace` already checks it today, with the ghost fields absent from
the log. This document records why and gives the idioms to write history requirements with.

Facts here were measured at 8abb309 unless stated.

## Why no trace monitor

**A ghost field is the monitor.** A trace monitor would extend the trace frontier from states
to `(state, monitor bits)` pairs. A ghost field updated as a deterministic function of the
pre-state's bits and the post-state, and read by no guard, makes the model's own frontier that
set of pairs; conformance is unchanged, and the invariant is evaluated on the same pairs. So for
any trace and any observation profile (full, partial fields, hidden actions), the verdict of a
native monitor under the trace checker's existential rule equals the verdict `spock trace`
already gives for the ghost invariant. In `history_idioms.spock` the ghost invariant and the
native property agree on every model, clean and buggy, for each of the four operators.

**A conforming trace is a model behavior.** Under full observation, a trace-side safety check
finds no implementation bug that conformance misses: a violation is a fact about the model.
It adds evidence only where the run leaves what `spock check` covered (constraints, larger
constants, an incomplete search). A target built to show the opposite failed review: every
repair reduced its history properties to step properties, and the deep bug it seeded was
found by `spock check` one bound further out in about 10 s
(`research/reports/Past monitors eval target (design).md` and its review, in the project's
research files).

**The native fragment is the weaker form.** History predicates take only closed state
predicates: no binder (`all i: Item { .. once(..) }` is refused, `lower/history.rs:35`) and no
action as an operand. Past properties are refused with constraints (`past/product.rs:24`),
symmetry, views and fairness. Realistic requirements ("per term", "per slot", "since the last
reprice") need binders or events, and constraint-bounded specs are where trace-side checks
matter. Ghost fields have none of these limits.

**Bombadil is not a precedent.** It checks future LTL on runs because it has no model, so the
formula is its only oracle. It has no past operators.

## Idioms

Each idiom says when it is exact: the same verdict as the past property on every behavior.
`history_idioms.spock` checks the native, ghost and step forms against each other with `spock
test`.

1. **`prev_distinct` of a state predicate: a step property.** `always(c ==> prev_distinct(P))`,
   with `c` false initially, is the step property "every step that changes the state into a
   `c` state starts in `P`": `!(self.changed(t) && t.c()) || self.P()`, where `changed`
   compares every non-ghost field. Exact always. Example: `s_pd` for
   `held ==> prev_distinct(not_held)`, a held order stays as it is while held. The pitfall is
   dropping `t.c()`: a step that leaves `c` while changing the state is fine
   (`unhold_ship_*`).
2. **The state carries the evidence: a chain of step properties.** Write one "entered only
   from" per stage between the evidence and the trigger: Shipped only from Ready, Ready only
   from Signed (`s_ship_from_ready`, `s_ready_from_signed`). Exact iff no two histories with
   different monitor values reach the same state. Test: the model with the ghost field and the
   model without it have the same number of distinct states. Two traps: the one-step form "ship
   only from Signed" is wrong when the evidence is two steps back, and a chain is stricter than
   `once` when the evidence can be undone (a revision voids a signature). Say which one the
   requirement is.
3. **Merged paths: one ghost field per operator.** Initial value and update from RFD0012's
   table. At the initial state the bit is `P` for `once(P)` and `historically(P)`, `Q` for
   `since(P, Q)` and false for `prev_distinct`, each evaluated on the initial state; copying
   this model's constants instead silently misses bugs when an operand holds initially.
   Operands read the post-state; every action ends with the update (`.ghost(self)`); no
   guard reads a ghost. Exact always for `once`, `historically` and `since`. In the example,
   `REVISE_READY` lets a Ready order go back to Open and then be cancelled: the ghost for
   `historically(not_ready)` catches it, and the step property "Cancelled only from a non-Ready
   state" can't (`revise_ready_step` passes).

   ```
   fn ghost(self, p: State) -> State {          // self: post-state, old ghosts; p: pre-state
       Self { ..self,
           g_once:  p.g_once || self.signed(),                          // init: P(init)
           g_hist:  p.g_hist && self.not_ready(),                       // init: P(init)
           g_since: self.signed() || (self.not_open() && p.g_since) }   // init: Q(init)
   }
   fn i_since(self) -> Bool { !self.shipped() || self.g_since }        // an invariant
   ```

4. **Per element: a ghost map.** `fresh_sig: Map<Item, Bool>`, read under an ordinary binder.
   Exact as idiom 3, per key. This is the form for "each of a majority", "per term" and "per
   slot", which the native fragment refuses (`history_ghost_map.spock`).
5. **Events as operands or triggers.** An action is not a state predicate. Set or clear the
   ghost in the action (`reprice` clears every `fresh_sig`), and if the trigger is also an
   event, read the ghost in a step property (`ship_needs_fresh_sig`). There is no native form
   to compare with.
6. **`prev_distinct` over a past operand: gate the update on a change of user state.**
   `g_pd: if changed { p.not_held() } else { p.g_pd }`. Without the gate, an action that
   rebuilds an equal state overwrites the bit and the invariant fails a clean model
   (`naive_prev_distinct`). Needed only where idiom 1 doesn't apply.
7. **A requirement on the implementation over a loose model.** Move it into the model as a
   guard where you can: `spock trace` then stops at the offending step (exit 14), and probes
   and cover goals see it. Otherwise keep the model loose and put the ghost invariant on a
   trace-only model with `expect = invariant(..)`, so `spock test` stays green and the intent
   is written down. Under hidden actions, a violation names a possible behavior, not the actual
   one (RFD0015).

**On a trace.** With the ghost fields left out of the log:

    $ spock trace specs/history_idioms.spock unsigned.jsonl --model skip_ghost   # init; queue; ship
    error: invariant State::i_since is violated at line 3 of unsigned.jsonl       # exit 12

The same trace against `skip_native` exits 150 at 8abb309 ("trace checking does not check
past properties").

**What ghost fields cost.**

- They are state. The order model has 53 distinct states with its ghost bits and 24 without
  (`clean`, `clean_native`). The native check builds the same product, but ghost fields also
  enter walks, cover families and writes goals.
- `--require-all-fields` counts them as never observed, and RFD0015's checked-evidence profile
  ("fully observed model states") would reject a spec with them as it stands.
- A ghost field that changes on a stutter is itself a distinct state for a native
  `prev_distinct`, so keep native past properties on a ghost-free twin (`GHOST = false` in the
  example).

If the second point bites, the cheap engine change is a `ghost` field marker (excluded from
field coverage, `observe()` types and writes goals, rejected in guards), not a trace monitor.
That is a proposal, not built or costed.

## When to reopen

All three, in this order. None needs an eval target.

1. Binders are admitted in history predicates, and past properties are checked under
   constraints. Until then, the requirements a trace monitor would check can't be written
   natively for the specs that need it.
2. Past properties are used: the `unchecked` list in trace reports (spock PR 81, open on Dec 7) shows a past property in the
   trace runs of at least two specs that are not examples. On Dec 7, 2 of 822 `.spock` files in
   this tree used a past operator (`specs/shipping_history.spock`,
   `examples/signed_release.spock`, both demonstrations), and 0 of 27 in conformance-testbed.
3. Authoring evidence: a study with at least 10 authors per arm, writing the same requirements
   as past properties and as ghosts, graded by verdict equivalence on a model with merged paths,
   shows ghosts are wrong materially more often. This is a Spockular experiment.
