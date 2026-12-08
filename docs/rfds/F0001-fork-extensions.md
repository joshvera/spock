# F0001 - Test generation from guards: fork extensions to RFD0016

- Feature Name: `test_generation`
- Status: Draft (fork: joshvera/spock `test-generation`)
- Author: Josh Vera
- Start Date: 2026-12-05
- Builds on: [RFD0008](RFD0008-trace-validation.md) (its Slice 4),
  [RFD0009](RFD0009-contracts-and-proofs.md), [RFD0013](RFD0013-test-runner-integrations.md)

## Summary

Generate the `seek_*` searches of `examples/README.md` from a model's guards, replay their
inputs against an implementation, and check what it did with `spock trace`, so the spec
stays the single oracle. A test replays only each step's action and arguments, observes the
implementation's real state after each step, and never copies a state the model predicts.

Three pieces, none of which changes what a model means:

1. **Goals from guards and writes.** `spock check --cover actions` gives a shortest behavior
   ending in each action. `--cover guards` adds, for each `require` of an action `next`
   reaches (directly, or through the actions it tail-calls), a reachable state and arguments where that guard alone is false; a `require a &&
   b` counts as one guard per conjunct. `--cover conditions` gives the conditions of a
   require with `||` pairs of rows that show each decides it alone, and `--cover writes` a
   state where each plausible wrong write would write something else. Every goal has a
   stable `id`, and `--cases DIR` writes each reached goal as a case file: its inputs, each
   expected taken or refused. `spock cases check DIR` re-checks the cases against the spec.
2. **Inputs the model disables.** The test also tries the input a guard disables (a
   *probe*). If the implementation takes the step, it must be a step of the model; if it
   doesn't, its state must not change. In strict mode, an input the implementation doesn't
   take must also be one the model disables.
3. **Drivers.** `spock types --lang rust`, and `spock types --driver` for TypeScript, emit
   the model's types, an `Action` type, a `Driver` with a method per action, and
   `Action::all()` (`Action.all()`), which lists a model's inputs.

Strict mode needs no new engine call or trace format: a line with only an action and its
arguments asks `spock trace` whether the model enables that input. It is exact for fully
observed runs without hidden actions. Deciding which guards the environment owns, and
strict mode beyond that case, are left to a later RFD; see Future possibilities.

### Terms

This RFD uses Spock's words where it has them: a *guard* is a `require` (RFD0001), a
*witness* is a behavior `spock check` returns, a *search* is what a `seek_*` model does. A
guard's search with the action's own witness is a unique-cause MC/DC pair [MCDC]: the
condition alone decides the outcome. *Refuse* here means the implementation did not take
a step, not Spock refusing to run a check (RFD0013, RFD0015).

## Motivation

RFD0008 checks a run a system already made. It says nothing about which runs to make, and
its own drawback is that a trace that says little matches too much [TV §4.5]. The trace
validation literature leaves the same gap: TV's future work is to "steer executions towards
interesting parts of the state space", and CCF's fuzzing prototype "failed to generate
interesting behaviors" [CCF]. MongoDB's eXtreme Modelling is the counterpoint: trace
checking the server was abandoned, while 4,913 tests generated from a TLA+ model of one
function covered 86 of its 86 branches [XM].

Spock's own examples already work this way by hand. Each bug-hunting example in
`examples/README.md` (RxJS `share`, lru-cache writes, a snapshot reader) writes `seek_*`
models whose invariant or step property picks the inputs, pins them with spock-pin, replays
them through a small observer, and checks the observations with `spock trace
--require-all-actions --require-all-fields --max-stutters 0`. Its rule for a case is "the
smallest input that still shows the discrepancy, a nearby input that still passes, and the
read that tells them apart", and the lru-cache pairs "change just one argument". That pair
is a unique-cause MC/DC pair; this RFD generates the `seek_*` goals and their neighbors
from the guards.

[conformance-testbed](https://github.com/joshvera/conformance-testbed) is the evidence for
this design. It drives a sans-IO Paxos from `specs/paxos.spock` (three acceptors) with nine
seeded bugs:

| Tests | Bugs caught |
|---|---|
| Shortest behavior per action (`--cover actions`) | 1 of 9 |
| + hand-written `seek_*` searches, every input tried after every step | 8 of 9 |
| + strict | 9 of 9 |
| `--cover actions` + `--cover guards`, each search trying only its disabled input | 8 of 9 |
| + every input tried, strict | 9 of 9 |

The generated searches catch the same eight bugs as the hand-written ones (testbed
042b25a).

The ninth bug is an acceptor refusing a prepare that skips a ballot: a refusal the model
forbids. Every shortest behavior uses ballots in order, so no replayed step is refused,
and a guard's search only tries inputs the model disables; strict mode over every input
catches it. The correct implementation passes
strict mode with no false alarms.

## Goals

- Tests that drive an implementation with inputs only, and check it with `spock trace`.
- Coverage goals derived from the spec's own guards, with no hand-written traps.
- Catch implementations that allow more than the model (probes) and, opt in, less
  (strict refusals, for fully observed runs).
- No change to what a model means: `spock check` and `spock prove` ignore every setting
  here.

## Non-goals

- Logs in a system's own terms, or several logs (RFD0008's Slices 2 and 3). A driven test
  calls the spec's actions by name and observes one total order, RFD0008's easy case.
- Open-system specifications (`E -+-> M`). See Rationale.
- Liveness. A finite test is a safety check; fairness stays RFD0006's.
- Changing the trace format. Refusals stay out of traces.
- Blame between environment and system, and strict refusals under hidden actions or
  partial observation.

## Guide-level explanation

Paxos's `phase1b` has two requires, and `next` calls it on the ballots of sent 1a messages:

```rust
action phase1b(self, a: Acceptor, b: Ballot) -> State {
    require b in self.phase1a;
    require b > self.max_bal[a];
    ...
}
```

`spock check --cover guards --model three_acceptors` on the testbed's
`specs/paxos/paxos.spock` reports, for each require, a state and arguments where that
require alone keeps the action disabled, and the shortest behavior reaching it:

```text
coverage: 5 of 7 guards have a goal
  State::phase1b require 1 (b in self.phase1a): unreachable from next's calls
  State::phase1b require 2 (b > self.max_bal[a]): 2 steps, then State::phase1b(a1, 0)
  ...
```

The trailing input is the probe: the model disables it there. The first require is
unreachable because `next` only calls `phase1b` on ballots in `self.phase1a`. A Rust test
writes the goals as case files, replays each through the generated `Driver`, and probes:

```sh
spock types specs/paxos.spock --model three_acceptors --lang rust > src/generated.rs
spock check specs/paxos.spock --model three_acceptors --cover guards --cases cases/
cargo test   # replays each case in cases/, then runs spock trace on what it observed
```

An acceptor that promises again in the ballot it joined (`>=` for `>`) takes the
probe; the test fails because no behavior of the model has the step `phase1b(a1, 0)` there.

## Reference-level explanation

### Goals

`--cover actions` (built in 1060a8a): for each step action, a shortest behavior whose last
step takes it, in the order TLC would find it; actions no behavior takes are listed as
unreachable. Under a symmetry the search keeps, for each key, a real successor of a real
parent, so every witness is a behavior of the model, with its atoms; and a goal can't name an
atom of a symmetric type, so a goal no kept state reaches is reached by no state. State and
step constraints only prune: witnesses stay behaviors of the model, but a goal they leave
unreached may be reachable past them, so it is `unreachable_within_constraints`, never
`unreachable`.

Guard, condition and write goals are stutters, and a step constraint can't judge a stutter,
so a model with step constraints gets none of them: `coverage.unsupported` lists each family
asked for, with reason `step_constraints`, and the report has no entry for it (Josh,
2026-12-06, as upstream's `spock generate` does). Actions coverage still runs, and drops the
steps the constraints exclude.

Every criterion gives each goal one status: `reached`, `unreachable` (the search explored
every reachable state), `unreachable_within_constraints` (it explored every state the
constraints allow), or `budget_exhausted` with `searched_depth: d` when `--max-distinct`
stopped it first. The engine checks the budget only after expanding a whole BFS level, so
`d` is exact: the goal has no witness of `d` inputs or fewer, counting its own (the action's
step, or the probe), and a goal the cut search did reach has the same witness a full search
finds, on any number of workers (tested on Paxos `three_acceptors` at three budgets). The
run's own invariants are checked one step less deep, `d - 1` steps, since the last level's
successors are looked at only for goals.

`--cover guards`: an action's path conditions, the conjunction of its `require`s along
each branch after `let` and `match` are resolved, are what RFD0009's prover already builds.
For a branch with requires `c1 .. cn`, and each `ci`, there are two goals, searched
together:

- **unique cause**: a state and arguments where `ci` is false, every other `cj` is true,
  and no other branch or `any` witness enables the action for those arguments
  (unique-cause MC/DC). With `--cover actions`' witness, where all hold, `ci` is shown to
  decide the guard. Under `any q in QUORUMS { ... }` the condition is that the action is
  disabled for every `q` and some `q` fails on `ci` alone; otherwise the probe is legally
  taken and shows nothing.
- **short circuit**: only the requires before `ci` hold. It is weaker, since it can't catch
  an implementation that drops `ci` when a later require also blocks, and it is the only
  form a require has when a later one is undefined once `ci` fails (`m[k]` after `require k
  in m`).

The report has one entry per require, with `form` naming the witness it got: the unique
cause one when reached, else the short circuit one, but only after a complete search. A
search the budget stopped might not have reached the unique cause goal yet, so there the
require is `budget_exhausted`; a larger budget then only adds cases. Each goal is the
action's body with every other require kept and require `i` negated, keeping only the paths
through it (so another branch of a `match` can't enable it), and yielding `self`: a stutter,
so the model's states don't change.

- a require that is a conjunction is one condition per conjunct: `require a && b;` gets
  the goals of `require a; require b;`, reported as parts 1 and 2 of the require.
- a require (or conjunct) with `||` is a decision of several conditions, and
  `--cover conditions` gives it rows: the leaves of its
  `&&`, `||`, `==>` and `!` are its conditions (a comparison, call or quantifier is one),
  and it gets N+1 rows of their values, the count Robin's Rule (Lee and Nam, arXiv
  2507.14687) shows is the least unique-cause MC/DC allows, so that each condition has a
  pair of rows differing only in it and in the outcome. Each row is a goal: a state and
  arguments where the conditions take the row's values and the other requires hold. A row
  whose outcome is true ends in an input the implementation must take; false, one it must
  refuse, with the action disabled for every `any` choice. The rows are built from the
  expression's tree: for `l && r`, `l`'s rows with a true row of `r`, then `r`'s other rows
  with a true row of `l` (`||` the same with false rows). Conditions share state (`x == 0`
  and `x == 1` can't both hold), so a planned row can be unreachable; for up to 6
  conditions every row is searched for at once, and a condition whose planned pair is
  unreachable takes another reachable pair. One with no reachable pair after a complete
  search is reported: no test the model allows shows it matters alone. When `--max-distinct`
  stops the search first, a row without a witness is `budget_exhausted` with the depth
  searched, no replacement pair is taken, and nothing is said about the condition. Each decision also
  gets masking rows, which leave out a condition the short circuit skips, searched in the
  same search; after a complete search the form with more pairs is kept (a unique-cause row
  can be undefined where a skipped condition is).
  MC/DC shows each condition matters but never varies a masked one, so a condition added to
  or dropped from a term can pass it: `a || (b && c)` implemented as `(a && c) || (b && c)`
  differs only where `a` alone holds and `c` is false. For up to 6 conditions the rows also
  meet MUMCUT's points (Chen and Lau, 2001), over the decision's DNF: for each term, a
  unique true point (it alone holds) and near false points (one of its literals flipped,
  the decision false), each with every condition outside the term at both values (MUTP,
  MNFP, CUTPNFP). Each is met by a reachable row, added greedily, or reported as unreached.
- conditions inside a quantifier are decisions too. A record in a set, `S { f: x, g: y }
  in s`, is unfolded to `any v in s { v.f == x && v.g == y }`, one condition per field; and
  each quantifier body of several conditions gets rows as a decision of its own, where a
  row is a state with some binding of the quantifiers that lead to it taking the row's
  values, once with the require true and once false. In `become_leader`'s
  `all s in q { s == i || Granted { from: s, to: i, term: t } in granted }`, that asks for
  a vote from `s` to `i` in another term: a stale vote, which a candidate must not count.
- an action that `next` reaches only through another's tail call (a PlusCal port's labels,
  which a `process` action calls) has guards too: a trace names the step by that innermost
  action, as TLC does. Its goal is met along the path of any action that calls it, with that
  caller's requires holding, and its probe names it, with the arguments the caller gives it.
- the domains `next` calls an action on (`any b in self.phase1a { self.phase1b(a, b) }`)
  get no goal of their own: an input outside its domain is one `next` never offers, and the
  driver decides whether the implementation can be asked it. (Not built; a future family.)
- with state constraints, goals are looked for only at the states the search expands, the
  ones the constraints let in. An invariant is also checked at a state the constraints
  exclude (RFD0001), so a goal met only there is `unreachable_within_constraints`, while an
  invariant `!goal` fails.

**Undefined values.** Every goal is evaluated inside `Builtin::Defined` (RFD0004's try
regions): a value a goal can't compute in some state (a missing key, a `choose` with no
element, `max` of nothing) makes the goal false in that state, never an error that stops the
search. Inside `Defined`, `enabled(a)` is lenient: each `any` branch and `one of` value is
its own region, so one undefined branch doesn't hide another that is enabled. A goal that
caught an undefined value says `"undefined": true` in the JSON; with no witness, that is
why it may be unreachable.

`--cover guards` implies `--cover actions`: each MC/DC goal's partner is the state where
every require holds, which is the action's witness. Goals and paths are orthogonal: any
goal can be reached by any path strategy (see Future possibilities), and probes apply at
every state a path reaches.

`--cover writes`: guards say when an action may step,
not what it writes, and a guard goal never asks for a state where a wrong write would show.
A new leader that re-proposes the lowest-ballot vote instead of the highest passes every
guard goal: none needs two votes in different ballots with different values. For each
expression a step computes (each `let`'s value and the state it yields, and the bodies of
the functions they call, each call site apart), a small set of plausible wrong versions:

- `boundary`: `<` for `<=`, `>` for `>=`, and back; `flip`: `>=` for `<=`, `>` for `<`;
- `extremum`: `min` for `max` and back;
- `drop-condition`: one side of `&&` or `||` left out; `drop-filter`: a comprehension's
  filter left out; `branch`: an `if` that always takes one branch;
- `keep-old`: one path of an update left out; `keep-old-when-set`: left out only once it
  holds something other than its initial value (the first write happens, a later one
  doesn't; plain `keep-old` is met by the first write, where such a bug is right);
- `drop-set-op`: `a` for `a | b` or `a - b`, as a message not sent;
- `read-init`: a read of the state replaced by the initial value of what it reads, so a
  write that doesn't depend on it differs (data flow, within one step).

A wrong version that writes the same as the original in every state where the action
takes the input, whatever the bounds, is left out, as is one whose goal is another's
(Dec 7, after the unreachable-goal census found 443 write goals no state meets in
`specs/` and `examples/`). Each rule is syntactic, so it is sound without a search:

- `boundary` on the condition of an `if` whose branches are equal where its two sides
  are (`min` and `max` written as `if a <= b { a } else { b }`, `|a - b|`, and
  `s.slice(x, x)` as `[]`).
- Facts: `x == c` from a `require`, an `if` and a `!=` that fails, a Boolean read, and a
  `match` arm that binds nothing, with `c` closed (literals and constants), pin `x` on
  the way to a site. `keep-old` and `keep-old-when-set` are left out where the old value
  is pinned to the value written; `keep-old-when-set` where it is pinned to the initial
  value (it is never set here); `read-init` where the read is pinned to its initial value.
- `read-init` of a field no action `next` takes writes.
- `keep-old-when-set` where the value written is the initial value (its goal is
  `keep-old`'s), or a Boolean literal and the initial value the other one.

The pin rules and the Boolean rule apply to a path of an update only where every earlier
path of the same update names another place in every state (another field, or a different
closed key). Otherwise keeping the old value exposes what the earlier path wrote, as in
`m.update(p, 2).update(q, 1)` at `p == q`, and the goal stays (Dec 8, Fable review of PR 90).

On the 160 complete models of `specs/` and `examples/` this leaves out 166 goals no
state met and 80 once-set goals equal to their `keep-old`, of 3,590, and drops no goal a
state met. What is left unreachable needs the model's reachable states to tell
(an action that fires once, a field another field's value fixes): F0008's lint.

Each wrong version is a goal: a state and arguments where the action takes the input and
the wrong version would yield a different state, where it is defined (a `choose` with no
element, or `max` of nothing, is a spec artifact, not a write). It is weak mutation of the
model, the encoding of Aichernig and Jöbstl: an action `a!k` that runs the action's body
with the mutated value computed beside the original, and yields `self` where they differ,
and a goal action `a!k?` that yields `self` where `Defined(enabled(a!k(args)))`; guards
read the original values. An action that yields once, through `let`s and `require`s only,
runs its body once for all its goals: an entry `a!?` calls each `a!k?` at the yield with
the yielded state and the `let`s, and the goal computes only the mutated site and the `let`s
that read it, in its own `Defined`. Those are evaluated at the yield, so a mutant undefined
before a `require` that fails is not marked `"undefined"` there, where the action yields
nothing anyway. Nothing about what the model means changes, and only the input
is in the case, ending in an input the model takes; the verdict is `spock trace` on the state the implementation then writes. A goal no reachable
state meets is a wrong version the model can't tell from itself at these bounds (reported
as such): wider bounds may separate them, as Multi-Paxos's lowest-ballot vote needs three
ballots. A wrong write to a field the driver doesn't observe is only caught if it reaches
one that is. An action with more than 200 wrong versions keeps the first 200 as goals and
reports how many it left out in `coverage.truncated`.

`--cover values` (a goal for each value of each finite `let`) was built and removed: on
Multi-Paxos `small` its reached cases repeated write cases, and under a symmetry it called
reachable values unreachable. It is kept on the branch `exp/cover-values`, and returns only
if the eval (Phase 3b of the 5/5 plan) finds a mutant writes miss and values catch.

The families combine: `--cover guards,conditions,writes`. Each family is a transform that
adds stutter goal actions, so they stack into one copy of the model whose states are the
model's own, and one breadth-first search after the model's finds every family's shortest
witnesses; `coverage.searches` is 2. Since every goal is in `Defined`, no family can stop
the search, so there is no retry and no per-family fallback search: each family's goals are
the ones its own `--cover` gives, and the cases `--cases DIR` writes are the same files.

A cap that keeps goals out is never silent: `coverage.truncated` lists each action whose wrong writes passed the cap, and each
decision with more than 6 conditions, where only the N+1 rows and MUMCUT's points are goals.

Each goal is a reachability question over states and arguments, so it is checked like an
invariant: the engine looks for a state where `any args { goal }` holds and reports the
shortest behavior to it, plus the arguments. The JSON adds, per goal, the action, the
require's index and source span, the behavior, and the probe input.

### Case files

Every goal in the JSON has an `id`: twelve hex digits of a digest of the model's name, the
goal's family and action, the source text it is about (a require's condition, a write's
expression and its wrong version, a condition row's values), and its place among the goals of
the same action with the same text. Text that parses as an expression is digested as its
syntax tree, so spacing, comments and redundant parentheses keep the id (issue #71). An edit
elsewhere in the spec keeps the id; an edit of what the goal's own text says makes a new goal.

`spock check --cover F --cases DIR` writes `DIR/<id>.json` for each reached goal:

```json
{"version": 1, "spec": "specs/paxos.spock", "model": "three_acceptors",
 "goal": "f8d4ecf3741d", "family": "guard", "action": "State::phase1b",
 "describes": "b > self.max_bal[a]", "source": "generated", "drivable": true,
 "inputs": [{"action": "State::phase1a", "args": [0], "expect": "taken"},
            {"action": "State::phase1b", "args": ["a1"], "expect": "taken"},
            {"action": "State::phase1b", "args": ["a1"], "expect": "refused"}]}
```

`expect` is `taken`, `refused`, or `either` for a hidden step, which no driver can be told to
take; a case with one is `drivable: false`. `DIR/goals.json` lists every goal of the last run
of each family, its status and its case, and what a cap left out. Cases are never
replaced: cases are regression tests to review and commit, and a run that gives a goal other
inputs keeps the old case and exits 21. `spock cases check DIR` replays each case against
the spec, from every initial state, keeping each state a behavior that agrees with the case
so far could be in, and exits 21 at the first input the spec now takes or refuses against
the case. As spock-pin's documentation says, a case's inputs don't guarantee the
implementation reaches the goal; `spock trace` on its observations is what judges it.

### Goal check on replay

`spock trace --goal` was built and removed (5/5 plan Phase 4): no consumer used it.
`Session::enabled` stays as the engine API behind `spock trace --strict`.

### Probes

A test probes every input of `Action::all()` at each state its run reaches:

- **Taken:** the run plus the step, labeled with the input's action and arguments, must
  match (RFD0008: a named line matches only that action with those arguments).
- **Refused:** the observed state must not change, as Jepsen asks of a failed operation
  [J]. With hidden actions this is written as an unnamed line with the observed state, for
  `spock trace` to judge, not as an equality in the harness.

- **Strict (opt in):** a refused input must not be enabled by the model. The test appends a
  line naming only the input's action and arguments, with no state (every field unknown),
  and runs `spock trace`; a match means the model enables the input, and the refusal
  fails. A driver that plays the environment (a network that delivers only sent messages)
  refuses only what the model's own requires refuse, so it raises no false alarm.

Without strict mode a refusal is never a failure: refinement always allows an
implementation to do less. Strict mode is exact when the run is fully observed and the
model has no hidden actions, so the run is in one state. Otherwise a match says the input
is enabled in *some* state the run could be in, too weak to blame the implementation; the
verdict should then be inconclusive. The library reports enabledness per candidate state,
`Session::enabled(&event)`: whether the input's step (after any hidden steps) is enabled
in all, some or none of them, read-only. Only `all` makes a refusal a failure; deciding
which guards the environment owns is still open (Future possibilities).

Probing from a state needs the driver to be cloned there or replayed from `init`; the
generated `Driver` trait leaves that to the test (the testbed's drivers are `Clone`).

**One session per run (implemented).** Judging each probe by running `spock trace` on the
run plus the probe costs a process start, a compile and a replay of the prefix per probe:
about 900 calls for a 60-step walk with 15 probes a step, on raft-rs 10 to 25 s a walk, where
one check of the whole walk takes 19 ms. `spock trace --session` keeps one
`trace::Session` open and reads requests on stdin, one JSON line each:

- `push` takes the run's next line; `peek` gives `push`'s answer for a taken probe and then
  undoes it (`Session::peek`), so the session stays on the run;
- `enabled` judges a refused probe with `Session::enabled` (all, some, none);
- `finish` gives the run's verdict, with the coverage gates; `reset` starts the next run on
  the same compiled model (`Session::reset`).

A refused `push` or `peek`, and `finish`, answer with the report `spock trace --json` gives
of the run up to that line, so a driver reads one format either way. A driver keeps one
session per process and resets it between runs. The session reads JSON lines with
`action`, `args` and `state` only: a log of the system's own lines (`{"line": ..}`) is
checked whole.

`reset` keeps the values the runs interned, so a session that ran for long grew without
bound (4.9 GiB after 20,000 runs, Dec 8 review). Past `--session-values N` values interned
since it opened (default 2^20), or after a request ran out of memory, `reset` opens a new
session on the same model instead, recompiling it; the answers are the same
(`tests/trace_session.rs`). A request that panics, such as no memory for a chunk of the
store, answers an error and the session starts over the same way; the process keeps
serving.

**Only the binds a line can match (implemented).** A line that names an action matches only
steps that action names, or hidden ones before it, yet the check generated every step of
`next` from each state and threw the rest away: a peek on raft-rs paid for the 70 other
inputs of the state. A trace check now compiles `next` with every bind behind a gate
(`Inst::Gate`, as walks gate goals) and, while it matches lines that each name an action,
closes the gates whose steps neither carry one of those names nor are hidden (`Gates`,
`Aimed` in `trace.rs`); `enabled` expressions compile ungated. Answers are the same (8,751
raft-rs session requests compared); a report's `generated` counts fewer steps, and a spec
error in a branch no line can match is no longer reached. `SPOCK_GATES=0` turns it off.

### Generation

Each goal is reached by a shortest behavior, from the engine's breadth-first search, which
gives short repros and is stable as the spec changes. Shortest behaviors also take the
shortest way around the logic under test: model-checker traps averaged about one step and
found fewer seeded faults than random tests in Heimdahl et al. [HGW]. Random prefixes are
future work; question 9 recommends goals for the values an action computes instead.
Enumerating every distinct bounded input to a goal, as #37 asks, is a separate mode, not
part of this RFD.

### Drivers

A driver is what a test writes once per implementation: start the system in an initial
state, take each step action with its arguments, and read the state back through the
implementation's own API. `spock types` generates its interface, so adding an action or an
argument to the model breaks the test's build until the driver handles it.

`spock types --lang rust` (built in 97a8cdc) emits `State`, an `Observation` with every
field optional, the model's types, `enum Action` with `name`, `args` and `from_step`, a
`Driver` trait with `init`, a method per step action, `observe` and `close`, and `dispatch`.

A step method says what happened to the step. An error is either a failure of the driver
itself or an output of the system that the model's types can't hold:

```rust
pub enum Applied { Took, Refused(String), Unsupported(String) }
pub enum DriverError { Broken(String), Unmodelled(String) }

pub trait Driver: Sized {
    fn init(state: &State) -> Result<Self, DriverError>;
    fn phase2b(&mut self, a: Acceptor, m: Phase2a) -> Result<Applied, DriverError>;
    ...
    fn observe(&self) -> Result<Observation, DriverError>;
    fn close(self) -> Result<(), DriverError> { Ok(()) }
}
```

- `Took`: the system took the step, and its effects show in `observe` when the method
  returns. A driver for an asynchronous system waits inside the method.
- `Refused(reason)`: the system refused the step and changed nothing. The reason is text for
  people; no verdict reads it. A refusal is a verdict on the system: a refused witness step
  fails, and a refused probe must change nothing (and, in strict mode, be one the model
  refuses).
- `Unsupported(reason)`: the driver can't give this step to the system. The harness skips the
  witness (or the probe) and counts it; nothing is judged.
- `Err(DriverError::Broken(why))`: the driver failed (a server down, an id the model names
  that the driver doesn't know). It aborts the run with no verdict; it is never read as a
  refusal. `From<String>` and `From<&str>` make this case.
- `Err(DriverError::Unmodelled(what))`: the system produced an output the model's types
  exclude, so the driver can't observe it as model values (a message kind the model has no
  case for, a node id outside its set). The run fails at the step (or probe) that produced
  it, as a state outside its types fails `TypeOK` in `spock check`. It is the output-side
  twin of `Unsupported`, and the driver's claim that the model rules the output out: an
  output the model merely leaves out (abstracts away) stays `Broken` until the model
  covers it. Added Dec 7, 2026, after three raft-rs mutants (a message from node 0, a
  `MsgHup` on the wire, a transfer forwarded to node 0) scored as driver errors although
  each is a real divergence ("Driver errors as kills (raft-rs)" report).

`spock types --driver` (TypeScript, the default language) adds the same to the trace
declarations, as a module beside `vitest-spock`:

```ts
export type Action =
  | { readonly action: "State::phase1a"; readonly args: readonly [number] }
  | { readonly action: "State::phase2b"; readonly args: readonly [Spock_Acceptor, Spock_Phase2a] }
  | ...;

export type Applied =
  | { readonly kind: "took" }
  | { readonly kind: "refused"; readonly reason: string }
  | { readonly kind: "unsupported"; readonly reason: string };
export class DriverError extends Error {}
export class Unmodelled extends Error {}

export interface Driver {
  init(state: State): Promise<void>;
  phase1a(b: number): Promise<Applied>;
  phase2b(a: Spock_Acceptor, m: Spock_Phase2a): Promise<Applied>;
  ...
  observe(): Promise<StateObservation>;
  close?(): Promise<void>;
}

export function dispatch(driver: Driver, step: Action): Promise<Applied>;
export const Action: { all(): Action[]; fromStep(action, args): Action; omitted: ... };
```

An `Action` is a trace line's `action` and `args`, so a test records a step with
`trace.step(step.action, step.args, await driver.observe())` and checks it with
`toConformTo` or `checkTrace`. Methods are async, since a system under test in TypeScript
usually is (a Durable Object, a queue, a database). The contract is Rust's: a step resolves
`Applied.took` once its effects show in `observe()`, a refusal resolves
`Applied.refused(reason)`, a rejection with `Unmodelled` fails the run at that step, and
any other rejection (a `DriverError` or any other) is the driver's failure and aborts the
run. `init` resets the driver rather than constructing one, as
an interface can't require a constructor; a system with one fixed initial state (a
Temporal dev server, an empty inbox) implements `init()` and ignores the model's state,
which TypeScript allows. `observe` may leave fields out, and say one key of a map field at a time
with the trace reader's path keys (`"runs[t1]"`, typed for atom and integer keys). An
optional `close()` tears the system down after a run, as Rust's `close` does. Without
`--driver` the output stays declarations only, as before.

Both languages refuse a model no driver can serve (no `init` and `next`, or a random model,
whose draws no driver chooses); a liveness property doesn't matter, since `spock trace` lists
it as `unchecked` and checks the rest. (`spock trace` refuses a model with a branching or past
property, RFD0008.) They refuse two model names that become one name in
the generated code (`foo_bar` and `fooBar` in Rust) instead of emitting code that doesn't
compile. Names the generated code uses itself are avoided: a parameter named `driver`, an
action named `close`, a type named `Result`, a field named `crate`.
`redteam/codegen/compile_corpus.py` compiles the Rust and TypeScript for every model in
`specs/` and `examples/`, and CI runs it.

`Action::all()` and `Action.all()` list every input over the arguments' finite
domains: booleans, ranges (with bounds the engine evaluates, as `spock check` does), atoms, and structs,
variants, options, tuples, sets and maps of those, written as the trace writes them. An
`Int` or sequence argument takes the values `next` binds it to where `next` fixes them:
`any c in 0..=MAX_CTX { self.read(n, c) }` lists `read`'s `c` as `0..=MAX_CTX`, a literal
argument its value, through the actions `next` calls and arithmetic on constants and
binders, as the union over the call sites. An action with such an argument that some call
site reads from the state (`any m in self.net { self.deliver(m) }`), a fixed-width
argument, or more than 10,000 inputs, is left out and named, with the reason, in `OMITTED`
(`Action.omitted`).

Tests run `spock check --cover ... --json` once and `spock trace` per run and probe, as
the testbed does; an in-process driver is future work. The testbed runs the same tiers in
both languages, through the generated Rust and TypeScript drivers, and they catch the same
seeded faults (Rollout).

## Drawbacks

- Goals are only as good as the spec's guards. A guard written as one opaque function call
  gives one goal.
- Without blame, a require the environment decides (a message was sent) still gets a goal,
  and its probe is one the driver refuses, which tests nothing.
- Probing every input at every state is quadratic in practice; it is cheap for small models
  and needs `Action::all()` to be finite.

## Rationale and alternatives

- **Open-system specifications.** Lamport: "we almost always write closed-system
  specifications... in practice, there's seldom any reason" to turn one into an open one
  [SS ch. 4]; `E -+-> M` is "a mathematically different kind of specification" [SS §10.9].
  Probes in a closed spec need no attribution to catch an implementation that allows too
  much; only strict refusals do.
- **"Must accept" as fairness.** It isn't: refusing an input removes behaviors, which
  refinement always allows, and fairness on an input action only assumes the environment
  keeps sending. Accepting enabled inputs is input-enabledness, as in I/O automata [IOA]
  and Spec Explorer's alternating simulation [SE]; strict mode checks it, test-only.
  Mocket reports a "missing action" (a timeout) as a discrepancy in the same spirit [MO].
- **ioco.** It assumes inputs are never refused [T], so it has no verdict for a refusal.
- **A refusal line in traces.** Would let `spock trace` check refusals offline [BKK], at the
  cost of a format change; deferred.
- **Hand-written traps** (as spock-pin and the testbed do today): they work, but put test
  goals into the spec and drift from its guards.

## Prior art

- TLA+ trace validation [TV], CCF [CCF], eXtreme Modelling [XM]: checking and generating
  runs against TLA+; see RFD0008.
- Trap properties and model checkers as test generators [AB], their weakness [HGW], and
  MC/DC-like full predicate coverage, 133 of 155 faults in Offutt et al. [O].
- Spec Explorer [SE]: controllable and observable actions, transition tours, random walks
  ending in shortest paths. NModel's `ct`.
- QuickCheck and Hypothesis state machines: preconditions only filter generation; errors
  are modeled as results.
- Quint and quint-connect: seeded random simulation to ITF, replayed by a Rust driver.
- spock-pin (b8f68b3): a trap's counterexample as action names and arguments only.

## Unresolved questions

The fork settled the questions this RFD first asked (Dec 2026, 5/5 plan):

1. **Generated goals next to named ones (#42):** one search over the model as written, no
   generated source. Every goal returns one of the statuses above, and `budget_exhausted`
   only when `--max-distinct` stopped the search first.
2. **The name of a guard:** the criterion is `--cover guards`; `require` keeps its name.
3. **Goals through `hidden` steps:** the case marks those steps `either` and is
   `drivable: false`; a harness refuses to drive it.
4. **Coverage gate:** unreached goals are reported, not a failure. On the testbed's Paxos 2
   of 7 guards are unreachable, each a `require x in S` on an action `next` only calls under
   `any x in S`.
5. **Cases are never overwritten,** and a conflict exits 21.
6. **A budget stop:** `spock check` exits 20 with `outcome.cause: "budget"` (see
   `docs/exit-codes.md`); `coverage.complete: false` marks a cover run the budget stopped.
7. **Cases from a run the budget stopped** are the ones a full search writes, and a larger
   budget only adds files, because the engine checks `--max-distinct` only after a whole BFS
   level and a cut search never falls back to a weaker form.

Still open:

8. **More than one input per goal.** One shortest witness per goal can miss a bug that needs
   a value the shortest route never gives (Multi-Paxos's follower that refuses commit notices
   after slot 1). Random prefixes were dropped as fragile and `--cover values` was removed;
   the mutant eval (Phase 3b) decides whether either returns.
9. **The level boundary as a contract** belongs in RFD0004.

## Rollout

1. **Slice 1 (2026-12-05):** `--cover actions`; `spock types --lang rust`. Testbed: replay,
   probes of every input, strict refusals, nine Paxos mutants.
2. **Slice 2 (2026-12-05/06):** `--cover guards`, one goal per conjunct, `--cover
   conditions` (rows, MUMCUT's points, unfolded quantifiers), `--cover writes`,
   `Action::all()`, and the TypeScript driver. On joshvera/raft-vote-testbed (etcd-raft's
   vote rules) condition rows catch 9 of 9 seeded bugs, against 2 of 9 for guards.
3. **One goal model (5/5 plan Phases 1 and 2, Dec 6):** typed engine errors and `Defined`
   (spock PR 24); goals in `Defined`, two guard goals per require, one search (PR 29); goal
   ids, case files, `spock cases check` and `coverage.truncated` (PR 35). The testbed harness
   reads case files (testbed PR 13); the Paxos mutant table is unchanged (11 of 12 with
   guards, writes and strict probes).

## Future possibilities

- **Strict refusals and blame beyond full observation.** With hidden actions or partial
  states, strict mode needs to know which requires the environment decides: a probe that
  breaks one is not a valid test. Lamport assigns blame
  to the conjuncts of a closed spec, environment's or system's [SS §10.7]; Abadi and Lamport
  attribute a step by the variables it changes [OS]; Spec Explorer by whether the harness
  can cause an action [SE]. Settling which is a separate RFD; the read-only
  `Session::enabled` that says whether an input is enabled in the states a run could be
  in is built (Goal check on replay).
- **Exploring the state space.** Three independent knobs: a criterion (`actions`,
  `requires`, `transitions`, a user's trap), a strategy (`shortest`, a seeded random
  prefix then a shortest suffix as Spec Explorer does [SE], or novelty search that keeps
  schedules reaching new model states), and a budget. Published points of comparison:
  Mocket covers every edge of TLC's state graph with depth-first paths and checks the
  implementation's variables after each action [MO]; ModelFuzz fuzzes the implementation
  and keeps schedules that reach new states of a TLA+ model [MF]; SandTable explores the
  spec breadth-first and replays random spec traces against the implementation [ST].
- **In process.** A `spock_drive` crate running the loop on a `trace::Session`, a Rust
  library rather than a transport (RFD0013). `spock trace --session` (Probes) gives the
  same session over stdin, which keeps the driver on whichever `spock` binary it is given;
  linking would save only the pipe.

- **Observed systems.** With RFD0008's Slice 2, a driver's `observe` becomes a spock
  action mapping the system's log to steps: Lamport's interface refinement, `LSpec = ∃∃ h :
  IR ∧ HSpec`, which needs `∃∃ h : IR` valid [SS §10.8]. With Slice 3, tests can run real
  nodes concurrently: F0004 (`F0004-concurrent-drivers.md`) drafts lanes of inputs in
  flight, ordered by the driver's own vector clocks.
- **Refusals in the spec.** A protocol that answers with a nack models it as a variant or
  an action, and strict mode then has nothing left to check for it.

## References

- [SS] L. Lamport. Specifying Systems, 2002 (ch. 4; §10.7 Open-System Specifications;
  §10.8 Interface Refinement; §10.9 Should You Compose?).
- [OS] M. Abadi, L. Lamport. Open Systems in TLA. PODC 1994.
- [TV] H. Cirstea, M. A. Kuppe, B. Loillier, S. Merz. Validating Traces of Distributed
  Programs Against TLA+ Specifications. arXiv:2404.16075, 2024.
- [CCF] H. Howard et al. Smart Casual Verification of the Confidential Consortium
  Framework. NSDI 2025, arXiv:2406.17455.
- [XM] A. J. J. Davis, M. Hirschhorn, J. Schvimer. eXtreme Modelling in Practice. PVLDB
  13(9), 2020.
- [SE] M. Veanes et al. Model-Based Testing of Object-Oriented Reactive Systems with Spec
  Explorer. 2008.
- [IOA] N. Lynch, M. Tuttle. An Introduction to Input/Output Automata. 1989.
- [T] J. Tretmans. Model Based Testing with Labelled Transition Systems. 2008.
- [BKK] I. Bourdonov, A. Kossatchev, V. Kuliamin. Formal Conformance Testing of Systems
  with Refused Inputs and Forbidden Actions. MBT 2006.
- [J] Jepsen, operation types `:ok`, `:fail`, `:info`.
- [MO] D. Wang et al. Model Checking Guided Testing for Distributed Systems (Mocket).
  EuroSys 2023.
- [MF] E. B. Gulcan, B. K. Ozkan, R. Majumdar, S. Nagendra. Model-guided Fuzzing of
  Distributed Systems. arXiv:2410.02307.
- [ST] SandTable: Scalable Distributed System Model Checking with Specification-Level State
  Exploration. EuroSys 2024.
- [AB] P. Ammann, P. Black, W. Majurski. Using Model Checking to Generate Tests from
  Specifications. ICFEM 1998.
- [HGW] M. Heimdahl, D. George, R. Weber. Specification Test Coverage Adequacy Criteria =
  Specification Test Generation Inadequacy Criteria? HASE 2004.
- [MCDC] J. J. Chilenski, S. P. Miller. Applicability of Modified Condition/Decision
  Coverage to Software Testing. Software Engineering Journal 9(5), 1994.
- [O] J. Offutt et al. Generating Test Data from State-Based Specifications. STVR 2003.
- [R] Research notes for this RFD: conformance-testbed thread, "Spock refusal and guard
  test design".
