# RFD0006 - Liveness under fairness

- Feature Name: `liveness`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-11-29
- Updated: 2026-11-29

## Summary

The engine checks the liveness parts of temporal properties under the model's fairness:
`eventually`, `leads_to`, `always(eventually(..))` and the rest of RFD0001's formulas,
with `weakly_fair` and `strongly_fair` actions. After the safety search completes, it
checks each property on the graph the search found, in memory, with the standard method:
the product of the graph and an automaton for the property's negation, then a search for a
fair cycle. A violation is reported as a lasso, a path to a cycle that repeats forever,
as TLC reports one.

## Motivation

60 of the 151 paired models have temporal properties with a liveness part, and the engine
reports them unchecked (RFD0004, Temporal properties). The oracle (RFD0003) can only call
those pairs partial. Their answers are what a model checker is for: termination, progress,
starvation freedom, a refinement's fairness (RFD0005).

TLC checks liveness by writing the behavior graph to disk. One run here died with "No space
left on device", and its liveness runs are the slowest part of the oracle. everystate keeps
the graph in memory and checks the same properties. On the paired models most graphs are
small:

| Graph | Pairs |
|---|---|
| Under 100,000 states | 55 |
| coffee_can thousand_beans | 501,500 states, 2,000,002 steps |
| ewd998_chan three | 1,524,022 states, 11,906,499 steps |
| cf1s_folklore four_procs | 2,057,174 states, 22,438,432 steps |
| coffee_can three_thousand_beans | 4,504,500 states, 18,000,002 steps |
| aba_asyn_byz four | 5,843,977 states, 85,121,584 steps |

The largest graph is 85 million steps. Kept as 4-byte state ids, that is 340 MB.

## Goals

- **TLC's answers.** Every pair with liveness passes the oracle: the same verdict, and for
  a pass, the same distinct states and depth with nothing unchecked.
- **Every formula RFD0001 allows**, with weak and strong fairness, and fairness of an
  action with arguments under binders.
- **A lasso for a violation**, which `spock check` prints with each step's action, and
  `--json` reports as a trace and the state the cycle returns to.
- **In memory**, with no disk.
- **The safety search unchanged** for models without liveness: no graph is kept.

## Non-goals

- Symmetry or views with liveness. TLC's liveness under symmetry can miss violations.
  Spock rejects symmetry and views today, and liveness won't change that.
- Parallel cycle detection, in the first cut. The workers evaluate the predicates, and one
  thread searches the product.
- TLC's lasso. TLC's isn't the shortest, and the oracle doesn't compare lassos. Spock's is
  the shortest way to the nearest fair component, then a cycle in it.

## Guide-level explanation

A model's fairness and properties are checked together:

```rust
model two_procs_live {
    type Proc = {a, b};
    init = State::init;
    next = State::next;
    fairness = [all p: Proc { weakly_fair(|s: State| s.step(p)) }];
    properties = [State::termination];
}
```

`spock check` first explores every state, checking the invariants, as it does today. If
nothing is violated, it checks `State::termination` on every behavior that satisfies the
fairness. A violation prints a behavior that loops:

```console
$ spock check specs/termination.spock
error: temporal property State::termination is violated
 --> specs/termination.spock:12:5
a behavior that violates it, 3 states, then back to state 2 forever:
  1  State::init
       pc = {a: Start, b: Start}
  2  State::step(a)
       pc = {a: Waiting, b: Start}
  3  State::step(b)
       pc = {a: Waiting, b: Waiting}
two_procs_live: 9 distinct states, depth 4 (21 generated in 0.01 s)
```

(The output above illustrates the format; it isn't from a run.)

A behavior that ends by stuttering, staying in its last state forever, loops back to that
state. A behavior can stutter in any state: fairness is what rules out stuttering while an
action stays enabled.

## Reference-level explanation

### What is checked

RFD0001: the model is `Init /\ [][Next]_state /\ Fairness`, and a property must hold on
every behavior of it. A behavior is infinite, and may stutter at any step. The engine
checks, for each property `P` with a liveness part, that no behavior of the model
satisfies `Fairness /\ !P`.

- **The graph.** The states the safety search reached, without those the constraints
  exclude, and the steps between them that the step constraints allow, as TLC's liveness
  graph. Every state also steps to itself: a stutter.
- **Fairness.** `weakly_fair(a)`, for each combination of its binders' values, holds on a
  behavior unless, from some point on, `a` is always enabled and never taken. Enabled
  means `a` has a successor that changes the state, or the `changes` view. Taken means a
  step of the behavior is a step of `a` that changes it. `strongly_fair(a)` holds unless
  `a` is enabled infinitely often and taken finitely often.
- **Properties.** The parts RFD0004 checks as safety are checked as they are now. Each
  other part is checked here, against all of the model's fairness: a property is split at
  `&&` and `all`, as for safety, and each part is checked on its own, in order. The first
  part violated is the report.
- **Step predicates.** Under `always`, a step predicate `p` is TLA+'s `[p]_state`, which a
  stutter satisfies, as a step property is (RFD0004). Under `eventually` it is
  `<<p>>_state`, which a stutter doesn't. The operator that counts is the nearest once
  negations are pushed to the predicates, so `!eventually(p)` puts `p` under `always`. A
  step predicate under neither, such as `p ==> always(q)` with `p` of a step, is an error,
  as TLA+'s level check rejects it: whether the first step satisfies `p` would depend on
  whether it stutters. So every formula is insensitive to stuttering, and a step to the
  same state is a stutter (decided by Leo, 2026-11-29). The front end reports the error, and
  `Program::validate` makes the rule part of the IR's contract (RFD0001). `leads_to(p, q)`
  puts `p` under `always` and `q` under `eventually`.

### The method

For a property `P`:

1. **An automaton for `!P`.** The part's negation, in negation normal form with `always`
   and `eventually`, its binders expanded, becomes a generalized Büchi automaton by the
   tableau construction (Gerth, Peled, Vardi and Wolper). Its atoms are the property's
   state and step predicates, each with the values of the binders: the same predicate
   written twice in a property is one atom. A state predicate reads the state a transition
   leaves, a step predicate reads the step.
   The tableau is exponential in the `eventually`s that have to hold together, and no limit on
   states stops it, so one part may take at most 2^27 units of work (the formulas in the sets of
   each node it expands, counting a node waiting to be expanded as soon as it is made), past which
   the check is an error. So is an automaton with more than 2^27 acceptance flags, one for each
   state and `eventually`, which can be far more than the work that found them. `exists n in
   1..=k { always(eventually(..)) }` takes 99 million at `k = 9` (1 s, 90 MB) and passes the limit at
   10. The most in `specs/` is 4.1 million (`replicated_log`). (2026-12-24)
2. **The predicates' values.** A formula error on any reachable state or non-stuttering
   step takes precedence over a violation, even in a later property or an unused disjunct.
   The CPU workers check every potentially partial predicate in graph order and report
   the earliest error. Argument-free calls to a named predicate in properties without
   locals share one column, attributed to the first property that uses it.
   - **Direct reads.** The CPU product can read a label on demand if its entire compiled
     entry loads a single current or next state slot, compares it for word equality or
     inequality with a constant or bound argument, and returns that comparison. These
     instructions cannot fail. A stutter uses the literal's bracket without any read.
     VM coverage still runs every instruction. A different instruction sequence always
     falls back to the workers.
   - **Packed labels.** Workers store one bit per state or step. They claim neighbouring
     states, whose bits share words. Each keeps a word per predicate until it moves on to
     another word or ends a claim. An atomic per bit caused contention (2026-11-30).
3. **The product.** Nodes are pairs of a graph state and an automaton state, from the
   initial states with the automaton's initial states. It is built as it is searched, and
   stores only the nodes it visits. If the first root accepts a self-loop on the
   implicit stutter, meets every acceptance set, and has no fairness clauses, it is
   already the first shortest lasso. The CPU can report it after the error checks.
   Computing fair continuations still needs all qualifying components.
   - **A node's successors** are its state's steps that its automaton state's literals
     allow, to each next automaton state. The search reads them several times: to number
     the nodes, to find the components, and for each candidate's fairness. They used to be
     kept, all of them, and were most of a check's memory: 2.8 billion for one property of
     bcast_folklore's `four`, 22 GB for a graph of 501,552 states.
   - **Kept while few.** Now a product keeps them until an expansion takes them past 2^27
     (1 GiB, 8 bytes each; 2^21 in wasm), and then lets them all go and walks them again
     wherever it needs them, in the same order, so the nodes are numbered the same and the
     report is the same, to the lasso. How many there will be isn't known before they are
     made: the bound, the graph's steps times the automaton's, is far too high for an
     automaton of many states. The walks under way when it lets go, Tarjan's, go on from as
     many successors as each had passed. The product releases the buffer before the
     first insertion over the limit. On a walk, the previous target in the sorted row
     tells whether the cursor has passed the implicit stutter, even for filtered edges.
   - **What it costs.** A product under the limit is searched as before, within a few
     percent (aba_asyn_byz's `four`, 6%). Over it, the check takes a third to a half longer:
     bcast_folklore's `four` takes 1.4 GB and 67 s instead of 22 GB and 48 s on a Linux
     server, and 1.9 GB and about 35 s instead of 21 GB and 23 s on an M4 Pro. In wasm it
     now gives its report, in 1.1 GB, where it ran out of the module's memory. Past the
     limit each candidate's fairness looks through the component's steps and stops at the
     first it wants, instead of gathering them all first. `SPOCK_LIVE_KEPT_EDGES` sets the
     limit: more on a machine with memory to spare, 0 to walk always.
   - An index into the kept successors was 32 bits, which 2.8 billion of them nearly
     filled: a product of 4.3 billion would have wrapped it. Kept successors are now at
     most 2^27, and walked ones have no index.
   - The table from a pair to its node has an entry for every pair up to 2^28 (1 GiB; 2^22
     in wasm), and past that is a map of the pairs the search reaches.
   - `tests/live_edges.rs` checks that keeping, walking and letting go at several points
     report the same, with a violation only reachable through a successor still to come
     when the product lets go; `redteam/engine/live_edges_diff.py` compares the ways on
     every model.
4. **Fair cycles.** Tarjan's algorithm finds the product's strongly connected components.
   A component is a candidate when it has a cycle and meets each acceptance set. The
   workers evaluate model fairness on candidate states and internal non-stuttering
   edges only. Parts share both true and false results within one check. State and
   edge coverage are separate because two products can admit opposite edges between
   the same states. Fairness extracted from a formula uses that formula's labels.
   A candidate violates `P` when:
   - every `weakly_fair(a)` is satisfied in it: a node where `a` isn't enabled, or a step
     inside it that takes `a`;
   - every `strongly_fair(a)` is satisfied in it: a step inside it that takes `a`, or no
     node where `a` is enabled. A component that fails only this is searched again
     without its nodes where `a` is enabled, as in Emerson and Lei's method.
5. **The lasso.** A shortest path from an initial node to the nearest violating component,
   then a cycle in it through a node of each acceptance set and a step or node for each
   fairness it needs. The trace is the graph states of the path and the cycle without
   stutters, each with the action and arguments of a step to it, as traces are today. The
   cycle is cut to its shortest period, and starts as early as the path allows: the same
   behavior, as a shorter lasso.

The first draft planned fast paths for `eventually`, `leads_to` and `always(eventually)`,
skipping the automaton. The general method checks all 60 pairs, and the predicates, not
the automaton, are what costs, so there are none (2026-11-29).

### Predicates for fairness

Each fairness becomes predicates the engine compiles, as RFD0004's safety parts do:

- **Enabled:** `fn(self: State, args..) -> Bool`, `enabled` of a generated action that
  binds `a(args)` and requires the successor to change the state or the view.
- **Taken:** `fn(self: State, next: State, args..) -> Bool`, `enabled` of a generated action
  that binds `a(args)` and requires the successor to equal `next` and to change the state or
  the view. It is RFD0005's refinement step, for an action instead of a spec.

Both are evaluated only in the candidate components, so models whose properties hold pay
for them rarely: on cf1s_folklore four_procs, evaluating taken on all 22 million steps
made the check three times slower.

### Recording the graph

When a model has a liveness part, each worker records the steps it explores, as pairs of
state ids, to new states and to states seen before alike, but not to the states the
constraints exclude. After the search, the states are numbered in the order of the
frontiers, which doesn't depend on the number of workers, and the pairs become one sorted
array of successors per state. A step to the same state is dropped: every state stutters.
The states' words are already in the seen set, so predicates run on them directly.

### Reports

- The counts don't change: the graph is the safety search's.
- `Outcome::TemporalViolated { name, trace }` gains `ending`: `Ending::Prefix` for a
  violation by an initial state, as before, `Ending::Stutters` when the last state stutters
  forever, and `Ending::Back { to, step }` when it steps back to `trace[to]` and loops, with
  `step` that step as a trace entry: the action and arguments that yield `trace[to]`.
- `--json` (RFD0003) adds `back_to` next to `trace`, the last index when the behavior ends
  stuttering and left out when there is none, and `back_step`, the step's action and
  arguments, only for a loop back. The CLI prints "then back to state N forever", N counted
  from 1, or "then stutters forever", and ends a loop's trace with `back to N: action(args)`,
  as TLC's "Back to state N" (agreed with the syntax session, 2026-11-29).
- A safety violation found by the search is reported, and liveness isn't checked, as TLC
  does.
- `--max-distinct` stops before liveness, and the properties stay unchecked.

### Invariants

- **The same report with any number of workers.** The graph is numbered by frontier, its
  steps are sorted, an error is the first state's, Tarjan's algorithm runs in that order,
  and the lasso goes to the nearest component. Every test checks with 1 and 4 workers.
- **Every behavior counts.** A missed edge can only hide a violation. The tests check
  violations and lassos found by hand, so a missing step shows as a missing violation.
- **Fairness as RFD0001 says.** Each fairness kind has tests where the property holds only
  because of it, and fails without it, and strong fairness has one where only a cycle
  inside a component is fair.

### Rollout and validation

One slice, implemented 2026-11-29: the graph, the tableau, weak and strong fairness, and
lassos in the report. Engine tests check hand-found answers (`tests/liveness.rs`), and
mutation checks show they catch the faults they are for. On the 60 pairs, every verdict
matches the TLC answers known so far: no violation on the 40 pairs partial only for
liveness, and real_time_hour_clock mc's violation of ErrorTemporal. The oracle's run over
all of them, by the syntax session, is the acceptance check.

## Drawbacks

- Memory: a graph of 85 million steps takes about 340 MB, plus a node per product state
  visited. TLC uses disk instead, and can check graphs larger than memory.
- A second algorithm in the engine, with its own invariants and tests.

## Rationale and alternatives

- **TLC's method**: the tableau of Manna and Pnueli, with fairness split into promises, and
  the graph on disk. It handles more formulas than RFD0001 allows, and it needs the disk.
- **Only the special cases.** Most specs use them, but RFD0001 allows nesting such as
  `always(p ==> always(q))`, and a checker that rejects some properties isn't TLC's
  equivalent.
- **Nested depth-first search** (Courcoubetis, Vardi, Wolper and Yannakakis) instead of
  components. It finds a violation without all the components, but it doesn't handle strong
  fairness directly, and it doesn't parallelize across components later.
- **Labelling steps with their action while exploring**, instead of the taken predicate.
  The action that yields a state is the innermost one, while fairness is often of an outer
  action, such as `weakly_fair(State::next)`, so labels would need every action on the
  call path. The predicate costs only where a violation is near.

## Prior art

- TLC: `tlc2.tool.liveness`, the behavior graph on disk and its "Stuttering" step.
- everystate: liveness in memory, and the oracle's second reference (RFD0003).
- Gerth, Peled, Vardi and Wolper, "Simple on-the-fly automatic verification of linear
  temporal logic" (1995).
- Emerson and Lei, "Modalities for model checking" (1987): fair components under strong
  fairness.
- Lamport, "Specifying Systems", chapter 14: how TLC checks liveness.

## Unresolved questions

- Whether `--progress` reports the liveness phase.
- When a model has several properties with liveness, whether to report every one violated,
  or the first, as now.

## Future possibilities

- Parallel component search, for graphs of hundreds of millions of steps.
- Liveness with symmetry, if it can be made sound.
- Keeping the graph in the state-space cache (RFD0002, stage 2), so an edited property
  rechecks without exploring.
