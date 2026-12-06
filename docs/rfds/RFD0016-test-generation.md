# RFD0016 - Test generation from guards

- Feature Name: `test_generation`
- Status: Draft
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

1. **Searches from guards.** `spock check --cover actions` gives a shortest behavior ending
   in each action (built). `--cover requires` adds, for each `require` of an action `next`
   calls, a reachable state and arguments where that guard alone is false and the action's
   other guards hold; a `require a && b` counts as one guard per conjunct (built). The
   action's own witness is the passing input next to it. `--pin DIR` writes each one as a
   spock-pin case (built).
2. **Inputs the model disables.** The test also tries the input a guard disables (a
   *probe*). If the implementation takes the step, it must be a step of the model; if it
   doesn't, its state must not change. In strict mode, an input the implementation doesn't
   take must also be one the model disables.
3. **Drivers.** `spock types --lang rust`, and `spock types --driver` for TypeScript, emit
   the model's types, an `Action` type, a `Driver` with a method per action, and
   `Action::all()` (`Action.all()`), which lists a model's inputs (built).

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
| `--cover actions` + `--cover requires`, each search trying only its disabled input | 8 of 9 |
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

`spock check --cover requires --model three_acceptors` on the testbed's
`specs/paxos/paxos.spock` reports, for each require, a state and arguments where that
require alone keeps the action disabled, and the shortest behavior reaching it:

```text
coverage: 5 of 7 requires have a goal
  State::phase1b require 1 (b in self.phase1a): unreachable from next's calls
  State::phase1b require 2 (b > self.max_bal[a]): 2 steps, then State::phase1b(a1, 0)
  ...
```

The trailing input is the probe: the model disables it there. The first require is
unreachable because `next` only calls `phase1b` on ballots in `self.phase1a`. A Rust test gets the goals
with `--json`, replays each behavior through the generated `Driver`, and probes:

```sh
spock types specs/paxos.spock --model three_acceptors --lang rust > src/generated.rs
cargo test   # replays --cover actions and --cover requires, then runs spock trace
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

Every criterion gives each goal one status: `reached`, `unreachable` (the search explored
every reachable state), `unreachable_within_constraints` (it explored every state the
constraints allow), or `budget_exhausted` with `searched_depth: d` when `--max-distinct`
stopped it first. The engine checks the budget only after expanding a whole BFS level, so
`d` is exact: the goal has no witness of `d` inputs or fewer, counting its own (the action's
step, or the probe), and a goal the cut search did reach has the same witness a full search
finds, on any number of workers (tested on Paxos `three_acceptors` at three budgets). The
run's own invariants are checked one step less deep, `d - 1` steps, since the last level's
successors are looked at only for goals.

`--cover requires`: an action's path conditions, the conjunction of its `require`s along
each branch after `let` and `match` are resolved, are what RFD0009's prover already builds.
For a branch with requires `c1 .. cn`, and each `ci`:

- the goal is a state and arguments where `ci` is false, every other `cj` is true, and no
  other branch or `any` witness enables the action for those arguments (unique-cause
  MC/DC). With `--cover actions`' witness, where all hold, `ci` is shown to decide the
  guard. Under `any q in QUORUMS { ... }` the condition is that the action is disabled for
  every `q` and some `q` fails on `ci` alone; otherwise the probe is legally taken and
  shows nothing. A goal where only the earlier requires hold (short-circuit coverage) is
  weaker: it can't catch an implementation that drops `ci` when a later require also
  blocks.
- a require that is a conjunction is one condition per conjunct: `require a && b;` gets
  the goals of `require a; require b;`, reported as parts 1 and 2 of the require (built).
- a require (or conjunct) with `||` is a decision of several conditions, and
  `--cover conditions` gives it rows (built on branch `cover-conditions`): the leaves of its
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
  searched, no replacement pair is taken, and nothing is said about the condition. Where evaluating a condition the short
  circuit skips is undefined, the rows fall back to masking form, leaving it out.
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
- the domains `next` calls an action on (`any b in self.phase1a { self.phase1b(a, b) }`)
  are guards too, and get goals as requires do.
- a goal no behavior reaches falls back to the short-circuit form, reported as such; a
  require that is undefined once an earlier one fails (`m[k]` after `require k in m`) has
  only that form.

`--cover requires` implies `--cover actions`: each MC/DC goal's partner is the state where
every require holds, which is the action's witness. Goals and paths are orthogonal: any
goal can be reached by any path strategy (see Future possibilities), and probes apply at
every state a path reaches.

`--cover writes` (built on branch `cover-writes`): guards say when an action may step,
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

Each wrong version is a goal: a state and arguments where the action takes the input and
the wrong version would yield a different state, where it is defined (a `choose` with no
element, or `max` of nothing, is a spec artifact, not a write). It is weak mutation of the
model, the encoding of Aichernig and Jöbstl: a stutter goal action that runs the action's
body with the mutated value computed beside the original, and yields `self` where they
differ; guards read the original values. Nothing about what the model means changes, and
only the input is pinned, `ACTION.writeK.json`, ending in an input the model takes; the
verdict is `spock trace` on the state the implementation then writes. A goal no reachable
state meets is a wrong version the model can't tell from itself at these bounds (reported
as such): wider bounds may separate them, as Multi-Paxos's lowest-ballot vote needs three
ballots. A wrong write to a field the driver doesn't observe is only caught if it reaches
one that is.

`--cover values` (built on branch `cover-values`; removed from `test-generation` on Dec 6 and kept on branch `exp/cover-values`, because on Multi-Paxos `small` its four reached cases repeated write cases, and under a symmetry it called reachable values of a symmetric type unreachable; it returns if a mutant exists that writes miss and values catch): a goal for each value of each `let` an
action binds, when its type is finite: `Bool`, atoms and variants without payloads, a
range, or an `Int` whose bounds follow from ranges, constants and literals under `+ - *`
(at most 16 values; a wider `let` gets none). The goal is a state and arguments where the
action takes the input with the `let` at that value, as a stutter goal action `a$x=v`
that runs the body, keeps only the paths where `x == v`, and yields `self`. Its case is
`ACTION.value.NAME.V.json`. A value only a refused input computes is unreachable: on
Multi-Paxos `small`, `s == 3` needs a third slot. This is #39's projection with the `let`
as the projection, picked by the spec, not by the user.

The families combine: `--cover guards,conditions,writes`. Each family is a
transform that adds stutter goal actions, so they stack into one copy of the model whose
states are the model's own, and one breadth-first search after the model's finds every
family's shortest witnesses; `coverage.searches` is 2. A family whose goals are undefined
somewhere (a guard goal that runs past its failing require, a wrong write with no value)
stops the search with an error; it runs again with that family's own fallback
(short-circuit guards, masking rows, the wrong write left out), so each family's goals are
the ones its own `--cover` gives, and the cases one `--pin DIR` writes are the same files.
On every spec in `specs/` that finishes in 15 seconds, the list of every family gives
each family exactly what its own run gives.

Each goal is a reachability question over states and arguments, so it is checked like an
invariant: the engine looks for a state where `any args { goal }` holds and reports the
shortest behavior to it, plus the arguments. The JSON adds, per goal, the action, the
require's index and source span, the behavior, and the probe input.

### Pinned cases

`spock pin --cover requires --out DIR` writes each goal as a case file in spock-pin's
format, `[{action, args}]`: the behavior's inputs, then the probe. Beside it goes the
goal's neighbor, the same inputs ending in an input the model takes, so each case is a
failing-or-refused probe and a passing one that differ in one require. Like spock-pin it
never replaces an existing case: cases are regression tests to review and commit, and a
changed spec shows up as new files, not rewritten ones. As spock-pin's documentation says,
pinning inputs doesn't guarantee the implementation reaches the goal; `spock trace` on the
observations is what judges it, with `--goal` (below).

### Goal check on replay

> **Removed (Dec 2026, 5/5 plan Phase 4).** `spock trace --goal` left the CLI: no consumer
> used it, and the one goal model of Phase 2 replaces its vocabulary. `Session::enabled`
> stays as the engine API behind `spock trace --strict`. The text below records the design.

Replaying a pin against the checked model and reading the seek model's exit 12 as "goal
reached" is a false pass. RFD0008 checks invariants on every state *some* matching
behavior can reach, so under `hidden` steps or a partial observation exit 12 says only
that the run *could* be at the goal. `spock trace` evaluates the goal itself:

```
spock trace spec.spock run.trace --model checked --goal seek_capture_first
```

`--goal NAME` names a `seek_*` model of the spec, whose goal is a violation of the
invariant its `expect = invariant(..)` names (or its one invariant), or that search
invariant itself, `State::no_capture_first` or `no_capture_first`. Either way the goal
is the search invariant's *negation*, so the name a pin's seek model already has is
passed as is, and the check runs against the model without the search invariant, as
spock-pin replays. After the trace matches, the engine evaluates the goal on the
candidate states, those the run could be in at the **last** line (not at earlier
lines, whose candidates include states with no continuation, and not after hidden steps
past the last line), and reports one fact:

- **all**: the goal holds in every candidate state. Exit 0, as before.
- **some**: it holds in some. The observations are too weak to tell; retrying can't
  help. Observe more fields, or stop hiding the action that makes the states differ.
- **none**: the run took a legal branch away from the goal, as a concurrent driver's run
  can. Retry with another seed, or have the driver enforce more order.

`some` and `none` fail a gate: exit 16, which already means "the trace matches but
misses a gate the caller asked for" (RFD0008's coverage gates, RFD0013's `16/coverage`).
There is no new exit code or outcome kind. A mismatch (12, 13, 14) or an error (150)
comes first, and then there is no goal fact. The text adds one line:

```
goal seek_capture_first: holds in 1 of 2 candidate states (inconclusive: observe more fields or stop hiding actions)
```

The JSON stays `version: 1`, since RFD0013's decoder leaves additive fields
forward-compatible and keeps the `16/coverage` pair: `outcome.kind` is `coverage`, the
goal's line is the last of `outcome.errors`, and two fields are added, `goal`, on any
match with `--goal`, and `gates`, the failed gates, structured, absent when none failed:

```json
"goal":  {"name": "State::no_capture_first", "holds": "some", "holding": 1, "candidates": 2},
"gates": [{"kind": "goal", "name": "State::no_capture_first", "holds": "some", "holding": 1, "candidates": 2}]
```

A harness reads `gates`, not the English in `errors`. It must never report a missed goal
as green: exit 16 with a goal gate is **inconclusive**, a test that didn't test what its
pin aimed at, not a pass and not a runner skip. A `some` is never retried; a `none` may
be, under a fresh recorded seed. The library has the same fact for drivers that check as
they go: `Options::goal`, `Report::goal`, and the read-only `Session::goal()`, which
answers after any event without changing the session; `Session::enabled(&event)` answers
all, some or none for the next pinned input in the same way.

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

A step method says what happened to the step, and only a failure of the driver itself is
an error:

```rust
pub enum Applied { Took, Refused(String), Unsupported(String) }
pub struct DriverError(pub String);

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
- `Err(DriverError)`: the driver failed (a server down, an id the model names that the
  driver doesn't know). It aborts the run; it is never read as a refusal.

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
`Applied.refused(reason)`, and a rejection (a `DriverError` or any other) is the driver's
failure and aborts the run. `init` resets the driver rather than constructing one, as
an interface can't require a constructor; a system with one fixed initial state (a
Temporal dev server, an empty inbox) implements `init()` and ignores the model's state,
which TypeScript allows. `observe` may leave fields out, and say one key of a map field at a time
with the trace reader's path keys (`"runs[t1]"`, typed for atom and integer keys). An
optional `close()` tears the system down after a run, as Rust's `close` does. Without
`--driver` the output stays declarations only, as before.

Both languages refuse a model `spock trace` can't check (no `init` and `next`, a random
model, a branching or past property), and refuse two model names that become one name in
the generated code (`foo_bar` and `fooBar` in Rust) instead of emitting code that doesn't
compile. Names the generated code uses itself are avoided: a parameter named `driver`, an
action named `close`, a type named `Result`, a field named `crate`.
`redteam/codegen/compile_corpus.py` compiles the Rust and TypeScript for every model in
`specs/` and `examples/`, and CI runs it.

`Action::all()` and `Action.all()` (built) list every input over the arguments' finite
domains: booleans, ranges (with bounds the engine evaluates, as `spock check` does), atoms, and structs,
variants, options, tuples, sets and maps of those, written as the trace writes them. An
action with an `Int`, sequence or fixed-width argument, or with more than 10,000 inputs,
is left out and named, with the reason, in `OMITTED` (`Action.omitted`).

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

### Before acceptance (for Leo)

1. **Generated searches next to named ones (#42).** #42 asks for replay inputs for a named
   goal, with three outcomes: reached, unreachable after exhaustive search, budget
   exhausted.
   - (a) one command: a goal is named by the user or generated from a guard, and every
     goal returns replay inputs and one of the three outcomes;
   - (b) generated searches stay a recipe that writes `seek_*` models for spock-pin.

   Recommendation (a): one search over the model as written, no generated source. The
   fork reports all three for actions, guards and condition rows: `unreachable` only after
   a complete search, and `budget_exhausted` with `searched_depth`, the depth below which no
   witness exists, when `--max-distinct` stopped it first.
2. **The name of a guard.** RFD0009 has `require` on an action (false: no step) and
   `requires` on a `fn` (false: a bug). `--cover requires` reads as covering contracts.
   - (a) keep `require`, and name the criterion `--cover guards`;
   - (b) keep `--cover requires`.

   Recommendation (a).
3. **Searches under `hidden`:** a goal reached only through hidden steps can't be replayed
   from inputs.
   - (a) report it as unreachable by a test;
   - (b) report the witness and let the test runner decide.

   Recommendation (a).
4. **Coverage gate:**
   - (a) an unreached goal fails the run (exit 16, as RFD0008's coverage gates);
   - (b) it is only reported.

   Recommendation (b) until a goal can be told apart from a guard `next` already implies.
   A gate on every goal being reached would fail every model we have tried: on the
   testbed's Paxos (`three_acceptors`, `three_ballots`) 2 of 7 guards are unreachable, and
   on its Multi-Paxos (`small`) 2 of 24, each a `require x in S` on an action `next` only
   calls under `any x in S`. One Paxos condition row is unreachable only because
   `MAX_BALLOT` is 1, so an exemption would be per model, not per guard.
5. **Pinned cases** are never overwritten: identical is skipped, different is an error.
   - (a) keep that, as spock-pin keeps regression cases;
   - (b) rewrite them when the model changes.

   Recommendation (a). A short-circuit goal is a different goal from the unique-cause one
   and is pinned as `ACTION.guardK.short.json`, so the two never collide.
6. **A budget stop in `spock check`'s outcome.** `--max-distinct` reached is `error`,
   exit 150, today, told apart from a spec error only by its message, which RFD0013 says
   not to parse. #37 asks for an exit status that tells exhaustion from truncation, and
   `--symbolic` already reports an undecided run as `unknown`, exit 15.
   - (a) `outcome.kind: "unknown"`, exit 15, with a field naming the budget
     (`"budget": "max_distinct"`, not `reason`, which `--symbolic` fills with English),
     its `limit` and `depth`, at `version: 1`;
   - (b) keep `error` and 150, and add that field to the error.

   Recommendation (a), for `--cover` first; but RFD0003 lists `check`'s kinds as a closed
   set and RFD0012 and RFD0013 call reaching the limit an error, so this is Leo's call. The
   fork keeps (b) meanwhile; `coverage.complete: false` marks a budget stop.
7. **The level boundary as a contract.** `budget_exhausted`'s depth, and pinning what a cut
   search reached, rest on the engine checking `--max-distinct` only after a whole BFS
   level.
   - (a) state it in RFD0004, with the test this fork adds;
   - (b) leave it an implementation detail, and have `--cover` report no depth.

   Recommendation (a).
8. **Pinning from a run the budget stopped.** spock-pin refuses any run whose `distinct`
   is over its limit, even a witness on the level where the limit was crossed.
   - (a) `--pin` writes the cases a cut search reached, which are the ones a full search
     writes (tested on Paxos at three budgets and on 1 and 4 workers), and a larger budget
     only adds files;
   - (b) `--pin` writes nothing from such a run, as spock-pin.

   Recommendation (a). Why does spock-pin refuse the crossing level?
9. **More than one input per goal.** One shortest witness per goal can miss a bug that
   needs a value the shortest route never gives. On the testbed's Multi-Paxos, a follower
   that refuses every commit notice after slot 1 survives actions, guards and strict
   replay: each of their witnesses of `handle_commit_notice` commits slot 1 only, since
   `let s = n.commit_up_to + 1` is 1 on the shortest route. (Three of `--cover writes`'
   goals for `handle_commit_notice` happen to need slot 2, and catch it too.) Two seeded random walks of 8
   steps before a shortest suffix caught it (14 steps); a third caught nothing new, and
   one other bug was caught only by the shortest witness. A goal for each reachable value of
   `s`, written by hand as a `seek_*` model, reaches `s == 2` in 10 steps and the notice,
   passes on the implementation, and fails on the bug ("refused handle_commit_notice(s2)").
   - (a) seeded random prefixes, seed 0 always the shortest witness, the seed a parameter
     in RFD0002's cache key;
   - (b) deterministic enumeration of distinct witnesses up to a bound, as #37 asks;
   - (c) a goal for each reachable value of each value an action computes from its state
     and arguments and then uses in a guard or a write (`let s = ...`), each a shortest
     witness, as #39 asks for user-named projections.

   Recommendation (c): it needs no randomness, gives the shortest witness for the value, and
   names why each case exists. (b) grows with every interleaving of independent steps, and
   shortest witnesses of one goal differ mostly in arguments, not route. The fork dropped
   its random-prefix prototype as fragile. Built as `--cover values` on the fork's branch
   `cover-values`: on Multi-Paxos `small` it gives 4 witnesses, and the one for `s == 2` in
   `handle_commit_notice` catches the bug on its own.

## Rollout

1. **Slice 1, built on 2026-12-05 on the fork's branches `cover-actions` and `types-rust`:**
   `--cover actions` (1060a8a); `spock types --lang rust` (97a8cdc). Testbed: replay,
   probes of every input, hand-written MC/DC goals, nine mutants.
   Strict refusals through `spock trace` (testbed ec6e8d6): nine of nine.
2. **Slice 2, built on 2026-12-05 on the fork's branch `test-generation`:** `--cover
   requires` and `--pin DIR` (0837ffb), one goal per conjunct (ec74aff). Testbed 042b25a
   replays the generated searches beside the hand-written ones: eight of nine, nine with
   every input tried strictly. `Action::all()` and the TypeScript driver
   (`spock types --driver`) on the fork's branch `types-ts-driver`; the testbed's probes
   come from `Action::all()` (Multi-Paxos's hand-written list is the generated one without
   `cmd: None` accepts), and a TypeScript port of its Paxos, driven through the
   generated TypeScript driver and `vitest-spock`, scores the same: one of nine mutants with
   action witnesses, eight with guard witnesses in strict mode, nine with every input of
   `Action.all()` probed. Left: deleting the hand-written searches.
3. **Goal check, built on 2026-12-06 on the fork's branch `goal-check`:** `spock trace
   --goal`, `Session::goal()` and `Session::enabled()` (Goal check on replay).
4. **Slice 3:** a second and third protocol (Multi-Paxos, QuePaxa) in the testbed, and
   conditions inside a guard (`a || b`) on the fork's `cover-conditions`: on
   joshvera/raft-vote-testbed (etcd-raft's vote rules) its rows with MUMCUT's points and
   unfolded quantifiers catch 9 of 9 seeded bugs, against 2 of 9 for `--cover requires`.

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
  library rather than a transport (RFD0013).

- **Observed systems.** With RFD0008's Slice 2, a driver's `observe` becomes a spock
  action mapping the system's log to steps: Lamport's interface refinement, `LSpec = ∃∃ h :
  IR ∧ HSpec`, which needs `∃∃ h : IR` valid [SS §10.8]. With Slice 3, tests can run real
  nodes concurrently.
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
