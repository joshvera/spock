# RFD0008 - Trace validation

- Feature Name: `trace_validation`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-11-30
- Updated: 2026-12-28 (using logged arguments to bind choices in `next`)

## Summary

`spock trace counter.spock run.jsonl` checks a run of a real system against the spec it
implements. A trace is the run's log, one line per step. Each line says what the system
saw after the step, and may name the spec's action and its arguments. A line may leave any
part of the state out. spock accepts the trace iff some behavior of the model matches every
line. If none does, it names the first line that no behavior explains, shows a behavior that
matches the lines before it, and says why the spec couldn't take that line's step. Steps the
system doesn't log, such as a lost message, are allowed between lines when the model lists
them in `hidden`. The `spock_trace` crate records traces from Rust code and checks them in
`cargo test`.

## Motivation

A spec that model checks says nothing about the code that implements it. The two drift:
the code takes a shortcut the spec doesn't allow, the spec forbids something the code does
safely, or the code's steps are coarser than the spec's. Leo asked for this on 2026-11-30:
"the next big thing for us here would be be able to tie specs to code, basically if we have
a library or something that lets us verify the system traces match up with the spec".

Trace validation is how TLA+ users tie the two today, and it finds real bugs:

- **CCF:** the work on Microsoft's CCF found six serious bugs, several of them through
  trace validation or the alignment it forced, and it now runs in CI [CCF].
- **EWD998:** a 500-line implementation of EWD998 diverged from its spec several times.
  One divergence was a real bug in when the initiator starts a new round [TV, EWD998].
- **What it costs with TLC:**
  - **A trace spec:** a TLA+ module of `IsEvent` predicates, a level counter in a VIEW,
    and a postcondition on the state graph's diameter.
  - **No counterexample:** when a trace is rejected, TLC gives none. Users step through the
    trace spec in the TLA+ debugger to find out why [TV §4.2, app. E; CCF §6.3].
  - **MongoDB's experience:** it abandoned trace checking its server after ten weeks, and
    asked that "trace-checking could be built in where users only need to provide a trace
    and a specification" [XM §6].

spock can build it in. It already names each step of a behavior by its action and
arguments, and runs actions in machine code. So it can match a trace line by line with no
trace spec, and explain a rejection the way it explains a counterexample.

Use cases:

- **A Rust library with a spec:** a lock-free queue, a cache, a Raft implementation. Its
  tests or a deterministic simulation record traces with `spock_trace`, and each test
  checks its trace against the spec.
- **A service in any language:** it logs JSON lines in its integration tests, and CI runs
  `spock trace` on them.
- **spock itself:** the seen set's parallel growth, modeled in spock and checked against
  traces from the engine's tests.

The research behind this RFD, with sources, is in ai-research,
`personal/spock/trace-validation` [R].

## Goals

- **The answer is exact.** A trace is accepted iff some behavior of the model matches it,
  for the trace's partial information.
- **A rejection says which line, and why.** It gives the first line no behavior matches, a
  behavior that matches the lines before it, and for the states the run could have been in
  there: the action isn't enabled, its arguments differ, or its successors differ from the
  line at these paths.
- **Partial traces work:**
  - **Missing information:** a line may leave out any field, map key or sequence position,
    and any argument, and may name no action.
  - **Unlogged steps:** the model may name actions the system doesn't log, and any number
    of their steps may come between two lines.
- **No trace spec.** A system that logs in the spec's terms needs only the spec and the
  trace.
- **Fast enough for CI:**
  - **Target:** a trace that names each line's action and arguments checks at 100,000 lines
    a second on one core. That is a goal, not a measurement.
  - **For comparison,** TLC takes a few minutes for 3,000 etcd trace lines [ETCD].
- **One library call from Rust:** `spock_trace` records a trace and checks it in a test.

## Non-goals

- **Refinement.** spock checks that the trace's behaviors meet the spec's (S ∩ T ≠ ∅), not
  that all of them are the spec's: that would be too strong once missing values are chosen
  freely [TV §4.1].
- **Liveness:** a trace is finite. Safety checks — invariants, step properties, and the safety
  parts of temporal properties — are checked on every state and step a matching behavior can
  reach.
- **Logs written in the system's own terms.** A log of events that don't name the spec's
  actions, such as EWD998's Java log, needs a mapping from lines to steps. That comes later
  (see Future possibilities).
- **Several logs without a common order:** the first slice takes one total order, a test
  driver's or a process's.
- **Generating tests from the spec** (model-based test generation), and monitoring
  production.

## Guide-level explanation

### Catch shape mistakes in TypeScript

Generate declarations from the model the test will run. For the repository's
[warehouse fixture](../../npm/e2e/consumer/specs/warehouse.spock):

```sh
spock types npm/e2e/consumer/specs/warehouse.spock --model warehouse > warehouse-trace.ts
```

```ts
import type { InitEvent, StepEvent } from './warehouse-trace.js';

const opened = { state: { free: 2, held: 0 } } satisfies InitEvent;
const reserved = { action: 'reserve', args: [], state: { held: 1 } } satisfies StepEvent;
```

`State` has every field; an event can report only the fields observed. A named
event takes the action's argument tuple, without `self`. Fixed-width values use
`{type: "u64", value: "18446744073709551615"}`, not a JavaScript number. The
declarations describe nested state objects and maps as arrays of pairs; the reader
also accepts other spellings, such as flattened field paths. `tsc` can catch a
misspelled action but cannot say whether `reserve` was enabled, whether an integer
was in range, or whether a value was rounded before it was recorded. Run `spock
trace` on the observations for the behavioral check.

### Check a counter trace

A spec of a counter that two processes increment, each once:

```rust
type Proc;

struct State {
    x: Int,
    done: Set<Proc>,
}

impl State {
    action init() -> State {
        State { x: 0, done: {} }
    }

    action incr(self, p: Proc) -> State {
        require !(p in self.done);
        Self { ..self, x: self.x + 1, done: self.done | {p} }
    }

    action next(self) -> State {
        any p: Proc { self.incr(p) }
    }
}

model two {
    type Proc = {a, b};
    init = State::init;
    next = State::next;
    deadlock = false;
}
```

The implementation reads the counter and writes it back plus one, which isn't atomic. It
logs each step as a line of the trace with `spock_trace`:

```rust
fn incr(&self, p: &str, trace: &spock_trace::Trace) {
    let v = self.x.load(SeqCst);
    self.x.store(v + 1, SeqCst);
    trace.step("incr", [p], json!({ "x": v + 1 }));
}
```

A run where both processes read before either writes logs:

```json
{"state":{"x":0,"done":[]}}
{"action":"incr","args":["a"],"state":{"x":1}}
{"action":"incr","args":["b"],"state":{"x":1}}
```

The first line is the initial state. A later line names the step's action and arguments,
and what the system saw after it. A field it leaves out, here `done`, can be anything the
spec allows. spock finds no behavior of `two` that matches all three lines, and exits
with 14:

```console
$ spock trace counter.spock run.jsonl
error: no behavior of two matches line 3 of run.jsonl
 --> run.jsonl:3:1
  |
3 | {"action":"incr","args":["b"],"state":{"x":1}}
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
the spec's State::incr(b) gives x = 2, and the line says x = 1
a behavior that matches lines 1 to 2, 2 states:
  1  State::init  // line 1
       x = 0
       done = {}
  2  State::incr(a)  // line 2
       x = 1
       done = {a}
two: a behavior matches 2 of 3 states of run.jsonl (at most 1 candidate state, 4 generated in 0.00 s)
```

With a lock around the read and the write, every run's trace matches:

```console
$ spock trace counter.spock run.jsonl
two: ok, a behavior matches all 3 states of run.jsonl (at most 1 candidate state, 4 generated in 0.00 s)
```

In a Rust test, the same check is one call:

```rust
#[test]
fn increments_follow_the_spec() {
    let trace = spock_trace::Trace::new();
    trace.init(json!({ "x": 0, "done": [] }));
    let counter = Counter::default();
    run_two_processes(&counter, &trace);
    spock_trace::check("specs/counter.spock", Some("two"), &trace).unwrap();
}
```

`check` returns the rejection as an error that prints what `spock trace` prints, both
from `spock_report`, so the test fails with it:

```text
error: no behavior of two matches line 3 of the trace
 --> the trace:3:1
  |
3 | {"action":"incr","args":["b"],"state":{"x":1}}
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
the spec's State::incr(b) gives x = 2, and the line says x = 1
a behavior that matches lines 1 to 2, 2 states:
  1  State::init  // line 1
       x = 0
       done = {}
  2  State::incr(a)  // line 2
       x = 1
       done = {a}
two: a behavior matches 2 of 3 states of the trace (at most 1 candidate state, 4 generated in 0.00 s)
```

### What a line may say

- **What it saw of the state:**
  - **All of a field:** `"x": 1`.
  - **One map key's value:** `"pc[a]": "Done"`. Other keys are unknown, there or not.
  - **One sequence position:** `"log[2]": ...`.
  - **Nothing:** a field it leaves out is unknown.
- **Which action:**
  - **Named:** the line is exactly one step of that action, as spock's traces name steps,
    with arguments as given. An argument of `_` (`null` in JSON) is unknown. In JSON, `null`
    in an `Option` is `None`, as serde writes it, and a bare payload is `Some`.
  - spock names a step by the innermost action it calls on `self` in tail position, as
    `spock check` prints it. A line that names another action, such as `next`, is an error,
    since no step could match it.
  - **No action:** the line is any step of `next`, or a stutter. A stutter fits a step of
    the system that changes nothing the spec models, such as a resend [TV §4.3].

The less a line says, the more behaviors may match it, and the more states spock keeps.
Naming actions and arguments keeps it to about one state a line [TV Fig. 5].

### Steps the system doesn't log

A system may take steps of the spec that it can't or doesn't log. A network loses a
message, or a node deactivates without saying so. The model lists those actions in
`hidden`, and any number of their steps may come between two lines. Checking the model
ignores the setting.

```rust
model traces {
    type Node = {n1, n2, n3};
    init = State::init;
    next = State::next;
    hidden = [State::lose];
}
```

This covers the cases TLA+ trace specs handle by composing actions. CCF composes an `IsFault`
action with every step for lost messages, and EWD998's trace spec hand-makes an action that
deactivates a node as it passes the token [CCF §6.2.1, EWD998]. A system step that fuses two
spec steps, such as CCF's term update piggybacked on AppendEntries, is the logged action with
the other one hidden. A hidden action, too, must name steps of `next`: listing one that
`next` calls only outside tail position is an error.

### Observing finite random draws

For a model with finite `random` draws (RFD0012), opt into support checking.

```sh
spock trace sample.spock observed.jsonl --support-only --require-fields pick --max-stutters 0
```

A draw from `{10, 20}` can explain an observation of 10 or 20. It cannot explain
a draw of 30. The checker enumerates outcomes of enabled arms, preserving guards,
partial observations, stutters, state limits and ordinary safety checks. A match
says only that the observed prefix is possible. It makes no claim about likelihood,
eventual outcomes or fairness. The same mode is available to Rust callers through
`spock_engine::trace::validate_support`. The CLI runs it locally.

## Reference-level explanation

### The contract

The front end parses and types a trace against the model, and the engine checks it. The
types are in `spock_ir::trace`, which the front-end session adds, with `Value` moved from
`spock_engine::report` into `spock_ir`:

```rust
/// What a trace saw of a value.
pub enum Seen {
    /// Nothing: any value.
    Unknown,
    /// All of it.
    Is(Value),
    /// A struct's fields (the state's too), or a tuple's components, in order.
    Fields(Vec<Seen>),
    /// Some keys of a map. A key not listed is unknown, there or not.
    Keys(Vec<(Value, Seen)>),
    /// Some positions of a sequence, from 0. A position not listed is unknown, and so is
    /// the length past the largest one listed.
    Items(Vec<(u32, Seen)>),
}

/// One line of a trace: what the system saw after one step of its run.
pub struct Event {
    /// The action the line names, and what it saw of each argument after `self`. None:
    /// any step of `next`, or a stutter.
    pub action: Option<(ActionId, Vec<Seen>)>,
    pub state: Seen,
    /// The line in the trace's file, from 1, for errors.
    pub line: u32,
}

/// A run of the system: the first event is the initial state, each later one a step.
pub struct Trace {
    pub events: Vec<Event>,
}
```

The first event names no action, or the model's `init`. The parser rejects any other.
Sets and maps in a trace come in any order, with duplicates removed, and a map key given
twice is an error. The parser takes JSON lines and spock-syntax lines, and reads back what
`spock check` prints. Its formats and errors belong to the front end.

The model's `hidden` is `Model.hidden: Vec<ActionId>` in `spock_ir`. The engine's entry
point:

```rust
pub fn validate(program: &Program, trace: &Trace, options: &trace::Options) -> trace::Report;

pub struct Options {
    /// Stop with an error once the states the run could be in, at one event, pass this.
    /// One million by default.
    pub max_states: usize,
    /// At most this many steps of the model's `hidden` actions between two consecutive
    /// events (`None` is unbounded).
    pub max_hidden: Option<usize>,
}
```

### Matching

- **A value matches a `Seen`** as follows:
  - `Unknown` matches any value.
  - `Is(v)` matches a value equal to `v`. Sets and maps are equal by their elements, in any
    order.
  - `Fields(fs)` matches a struct or tuple whose fields match `fs` pointwise.
  - `Keys(ks)` matches a map that has every listed key, with a value that matches.
  - `Items(is)` matches a sequence that has every listed position, with a value that
    matches.
- **A step `s → t` of `next` matches an event `e`** when:
  - **The state:** `t` matches `e.state`.
  - **If `e` names an action `a` with arguments `args`:** the step's action, as spock names
    a step in a trace (the innermost action it reaches through tail calls on `self`), is
    `a`, and its arguments match `args`.
- **A stutter `s → s` matches `e`** when `e` names no action and `s` matches `e.state`.
- **A hidden step** is a step of `next` whose action is in the model's `hidden`.
- **A behavior matches a trace `e0 … en`** when its initial state matches `e0.state`.
  Then, for each later `ei`, the behavior takes any number of hidden steps, then one step,
  or a stutter, that matches `ei`.
- **The trace is accepted** iff some behavior of the model matches it. A behavior may go on
  past the last line.

Two consequences are guaranteed, for a model with no `hidden` actions, because test
generation (RFD0016) and shrinking (F0003) rely on them:

- **An input-only line asks whether the model takes that input.** A line that names an
  action and its arguments and leaves out the state matches exactly the steps of that
  action with those arguments. So a trace of such lines after an initial state is accepted
  iff the model takes those inputs in that order, and when it diverges, its line is the
  first input the model doesn't take. With hidden actions, any number of unlogged steps may
  come before each line, and the answer is about the inputs with those steps between them.
- **`most` is stable.** The report's `most`, the largest number of states the run could
  have been in at any one line, is part of the report's contract: `most` is 1 exactly when
  every line pins one state.

Invariants apply to every state a matching behavior can reach. Step properties apply to
every changing step it takes. The model's constraints, symmetry and view don't apply. A trace's states are concrete, so a
symmetry's renamings would change what they match. A constraint bounds model checking, not
the system. A step to a state outside its types, which the engine can't hold in a state's slots,
is an error at the line where it matches.

### What a trace checks

A trace check decides conformance, the model's invariants and step properties, and the
safety parts of its linear temporal properties (`properties::lower`: a part about the first
state, `always` of a state formula, `always` of a step formula, split at `&&` and `all`). It
doesn't decide the rest, which needs the whole reachable graph only `spock check` builds:

- **liveness**: any other part of a linear property, chiefly `eventually` and `leads_to`. A
  finite run can't refute them (Alpern and Schneider), and fairness is an assumption about
  the model, not something a run tests: a system that never responds conforms on every
  run. Parts such as `!eventually(p)` or `always(a) ==> always(b)` are listed here too,
  though a run could refute some: listing is conservative.
- **probability** properties of a random model. A draw is a choice like any other here, so
  the run is checked against the steps the draws allow.

A model with a **branching** property (RFD0012) or a **past** property is refused (exit 150),
not listed. A run can refute both: one state breaking `always(p)` in `always(p) &&
possibly(q)`, or a run reaching `Shipped` without `once(Signed)`, and the check monitors
neither. Listing them as unchecked passed such runs as matches (Dec 8 review, which found it
on `specs/shipping_history.spock`'s `missing_signoff`), so the refusal stays until the check
carries a past monitor with each candidate state. F0009's ghost-field idioms write a past
property as an invariant a trace does check.

Each such property is listed in the report's `unchecked`, as `{name, needs,
check_refuses}`, `needs` one of `liveness` and `probability` (`branching` and `past` name a model's refusal), in the
JSON report, in the text report (a warning after the summary), in a session's `finish`
answer, and in the `spock_trace` library's `Matched::unchecked`. A property whose safety
parts are checked and whose liveness part isn't is listed too. `check_refuses` is null when
`spock check` decides them on this model, and otherwise `{setting, property}`: `spock check`
refuses past properties with symmetry, a view, constraints or fairness, any model with a
view, branching properties with symmetry, fairness or constraints, and liveness under
symmetry that renames state fields (`Needs::refused_by`, the rule the search's own refusals
follow), in that order, and a refusal stops it on the whole model. So every entry carries
the refusal `spock check` reports, `setting` one of `symmetry`, `view`, `constraints` and
`fairness` and `property` the first listed property of the refused kind, or for a view the
first listed (`tests/trace_unchecked.rs` compares the two), and the
warning says nothing decides them rather than point at `spock check`. The check passes on
the rest: this is RFD0015's rule that a report never implies a property was checked because it exists in source. The list is of the model alone, computed
once per run. A model whose properties don't lower is an error of the check, and lists
none.

`--require-all-properties` (`Coverage::require_all_properties` in the library) turns a
non-empty `unchecked` into a failed gate (exit 16), so CI can refuse runs against models it
can't fully check. It applies in every mode, `--log`, `--depth-first` and `--session`
included, since it depends on the model only. Like every gate it is judged only on a run
that matches and whose refusals (`--strict`) pass: a violation, a divergence or an
inconclusive refusal keeps its own exit code and kind, and no gate error is printed. Before
version 3 of the report a model with a probability property was an error (exit 150), and
liveness parts were dropped silently; branching and past properties are still refused.

**A violation is first a finding about the model.** A run that conforms to a model whose
`spock check` passed, within the same bounds, can't violate a checked invariant or step
property: the run is a behavior of the model. So exit 12 or 13 on a matching run means the
run left the bounds the check explored:

- the model's `constraints` or `step_constraints`, which bound `spock check` and don't
  apply here;
- constants larger than any model-checked instance;
- a search that stopped early (`--max-distinct`, a budget);
- symmetry over a spec that doesn't treat its atoms alike, so the check covered fewer
  states than intended (RFD0007).

Either the bound hid a bug the model has, or the property is wrong outside it; fix the
model or widen its bounds before blaming the system. The report says this after the
summary of a violation, and in JSON as `outcome.outside_bounds`: `{constraint, state}`, the
first constraint or step constraint the reported behavior breaks before its violating state
and the index of the state that breaks it in `behavior` (for a step constraint, the state
after the step). It is found by checking that behavior against the model with its
constraints as its only invariants and step properties. Only a breach before the violating
state counts: `spock check` checks a state outside its constraints and explores none after
it, so a violation by the first state outside them is one it reports. Both are null when no
such breach exists: then either `spock check` fails on the model too, or constants,
symmetry or an incomplete search are left, and the text says so. `outside_bounds` is absent
for a violation by an initial state, which no bound of the search leaves out, and when a
constraint errors on a state of the behavior (`spock check` errors on that model too). The
re-check can't otherwise fail to match the behavior, which is one of the model's and so of
the bounded model's; if it does, a debug build stops on an assertion and a release build
leaves `outside_bounds` absent rather than guess. The
verdict is existential over the states the run could be in, so with hidden steps or partial
observation it names a possible behavior, not the one the system took (RFD0015).

### Reference semantics

What every way of checking means: one trace in a batch (`validate`), the same events pushed
to a `Session` and then `Session::finish`, and logs searched breadth first or depth first.
Each must give this verdict, and `crates/spock_engine/tests/trace_final_closure.rs` checks
all four against an implementation of it written apart from the engine.

Take pairs of a state and a cut (with one trace, the cut is a position). Layer `m` holds the
pairs a behavior matching `m` events can be in right after the `m`-th; the first layer is
the initial states that match every log's first event.

1. **Close** each pair's state under hidden steps: the states the run could be in before
   the next event. This is the final closure too: the last layer is closed the same way.
2. **Check** every state the closure adds and every state a step below reaches, against the
   invariants, and every step against the step properties. A failure is a violation with
   `m` events matched, whichever pair it came from.
3. **If every event is matched**, after the closure's checks, the trace matches. A match
   needs no hidden step after the last event, so closing never turns a match into a
   divergence, only into a violation.
4. **Otherwise step**: from each closure state, each ready event's matching steps (and its
   stutter when it names no action) give the next layer's pairs. An empty next layer is a
   divergence with `m` events matched.

So every state a behavior matching some prefix can reach is checked, past the last line
too, and of several violations the one reported has the fewest events matched. A query on
a session that changes nothing (`Session::enabled`) uses the same closure and the same
checks, so a prefix whose closure breaks an invariant is an error there too. The engine has
one closure: `step_many` computes it between two events, and `Check::close`, which a
query and `finish` call, is `step_many` with no event.

Depth first gives the same verdict: a model with an invariant or a step property is
searched through, every pair visited, keeping the violation with the fewest events matched.
Only a model that checks neither lets depth first stop at its first match, which is the
case it is fast for. An error (a step outside its types, a spec error) on a branch depth
first did not visit is not reported; it is an error, not a verdict.

### The search

The engine keeps, after each line, the set of states the run could be in. It goes line by
line, breadth first over the product of the model's states and the trace's positions:

1. **The first set** is the initial states that match `e0.state`, deduplicated.
2. **For each later line `ei`:**
   - First the set is closed under hidden steps, deduplicated, giving the states the run
     could be in just before `ei`'s step.
   - From each of those states, the engine runs `next` in machine code. When `ei` names an
     action, a successor whose action differs is skipped before anything is decoded.
   - The successors that match `ei` are kept, deduplicated, and so are the states that
     match as a stutter when `ei` names no action.
3. **An empty set** is a divergence at `ei`. A set past `max_states` is an error at `ei`,
   saying to log more of the state or to name the actions. Its cause is the budget, not the
   spec or the trace.

Each state kept remembers the state it came from and its step: the line, a hidden action,
or a stutter, with the action's arguments. A behavior is one path back from a state in the
last set. The answer is exact: the sets hold every state a matching behavior can be in at
each line, so an empty one means no behavior matches.

When `next` is just `any a: Lamp, b: Lamp { self.press(a, b) }`, a line that gives
`press` and both arguments can bind `a` and `b` directly. For 100 lamps, this runs one
call instead of 10,000. The call still runs its guards, and its successor goes through
the same matching and safety checks. The generated count measures the work actually done.

This shortcut requires a model without hidden actions and one distinct choice per
argument, passed unchanged in order. Each choice ranges over a whole atom type or
`Bool`. Skipping calls must preserve evaluation errors. The compiler accepts only a
subset of expressions it can prove safe. For a read such as `self.on[a]`, the engine
also checks that the current map contains every key. Otherwise it runs the full
`next`, as it does for partial arguments and to explain a divergence.

Matching compares machine words, and decodes nothing. Before the search, the engine interns
every value the trace saw in the check's store, where two values are equal exactly when
their words are. A field the line saw whole is then one comparison of its slot, a map field
with a slot per key one comparison a key, and a key of another map one binary search. Only
the report decodes: the behavior, and the misses, which run `next` again on a few states.

A first measurement, on one core with the machine busy (load 12, not a quiet window), is in
`crates/spock_engine/bench/trace-speed-2026-11-30.json`. The model is a store of three
keys, where a step puts one of ten values at a key: 30 successors a state.

| Lines (200,001) | States at once | Successors | Seconds | Lines a second |
|---|---|---|---|---|
| Named, with arguments | 1 | 6.0 million | 0.23 | 858,000 |
| Unnamed | up to 100 | 600 million | 15.2 | 13,100 |

Named lines beat the goal of 100,000 lines a second 8 times. Unnamed lines that don't say
which key changed leave up to 100 states open, as [TV]'s 2PC does, and cost 65 times as
much: the trace's information, not the engine, sets the price.

### The report

```rust
pub struct Report {
    /// Events matched, from the first.
    pub matched: usize,
    /// The most states the run could have been in at one event, hidden steps included.
    pub most: usize,
    /// Successors generated.
    pub generated: u64,
    pub elapsed: Duration,
    pub outcome: Outcome,
}

/// Events are indexes into `trace.events`: `trace.events[at].line` is the file's line.
pub enum Outcome {
    /// A behavior that matches every event, hidden steps included.
    Matches { behavior: Vec<Matched> },
    /// A state a behavior matching up to `at` can reach violates invariant `name`.
    /// `behavior` ends in that state (`event` is `None` for a hidden step before `at`).
    InvariantViolated { name: String, at: usize, behavior: Vec<Matched> },
    /// An initial state or step along a behavior matching up to `at` violates property
    /// `name`. `behavior` ends in that state.
    PropertyViolated { name: String, at: usize, behavior: Vec<Matched> },
    /// No behavior matches the event `at`. `behavior` matches the events before it.
    /// `misses` is a sample: why the step fails from a few of the `states` states the run
    /// could be in before it.
    Diverges { at: usize, behavior: Vec<Matched>, misses: Vec<Miss>, states: usize },
    /// The check stopped: at the event `at`, if it got to one, after `behavior`.
    /// `cause` is `Budget` when the run could be in more than `max_states` states.
    Error {
        message: String,
        span: Option<Span>,
        at: Option<usize>,
        behavior: Vec<Matched>,
        cause: Option<Cause>,
    },
}

/// A state of the behavior, after the event `event`, or after a hidden step when it is
/// None. The state's action is None for an initial state and a stutter.
pub struct Matched {
    pub event: Option<usize>,
    pub state: State,
}

pub struct Miss {
    /// A state the run could be in before the event's step: None for the first event.
    pub from: Option<State>,
    pub why: Why,
}

pub enum Why {
    /// The event's action isn't enabled in `from`. For the first event: the model has no
    /// initial state.
    NotEnabled,
    /// It is, with other arguments: the ones the spec could take, a few.
    Arguments(Vec<Vec<Value>>),
    /// No step matches. `step` is the closest, the one with the fewest differences, or the
    /// stutter when it is None, and `differences` are where it differs from the line.
    Differs { step: Option<State>, differences: Vec<Difference> },
}

/// Where a state differs from a line: the path, what the line saw (None when it saw only
/// part of it), and what the spec has (None when the spec's map or sequence lacks it).
pub struct Difference {
    pub path: Vec<Select>,
    pub seen: Option<Value>,
    pub spec: Option<Value>,
}

pub enum Select {
    Field(u32),
    Key(Value),
    Item(u32),
}
```

`State` is the report's: an action, its arguments, and the fields. `spock trace` prints a
divergence as an error at the line, then each miss's reason, then the matched behavior as
`spock check` prints one, with `// line N` or `// hidden` on each state, so it reads back as
a trace.

**Exit codes.** One meaning each; 12 and 13 mean what they mean for `spock check --ignore-expect`, and 150
is any command's error. Each has a test (`crates/spock/tests/trace_golden.rs`).

| Code | `outcome.kind` | Meaning |
|---|---|---|
| 0 | `matches` | A behavior matches every line, and every gate passed. |
| 12 | `invariant` | A state a behavior matching up to `line` can reach violates `name`. On a model whose check passes, the run left the checked bounds: a finding about the model first (What a trace checks). |
| 13 | `step_property` | Such a step violates the step property `name`. |
| 14 | `diverges` | No behavior matches `line`; `misses` say why. With `--strict`, also a refused input enabled in all of F: `refused` names it. |
| 16 | `gate_failed` | It matches, but a gate asked for (`--require-*`, `--max-stutters`) failed: `errors`. `--require-all-properties` fails when `unchecked` isn't empty. |
| 17 | `mapping_error` | No behavior matches `line`, and from every state `misses` names, the log action maps it only to states no step of `next` reaches (`not_next`, `step_not_next`): the mapper or the log is wrong, not the run. |
| 18 | `inconclusive` | `--strict`: more refusals than `--max-inconclusive` are enabled in some but not all of F (`count`, `max`). |
| 20 | `error` (`cause: "budget"`) | The run could be in more than `--max-states` states at one line: no answer. Of several traces, a failure found in another outranks it. |
| 150 | `error` | The spec, the trace or a flag has an error, or the check stopped. |

**The JSON report** (`--json`, version 3) has one schema for one trace, `--depth-first` and
`--log`: `version`, `mode` (`trace` or `logs`), `search` (`breadth_first` or
`depth_first`), `spec`, `model`, then `trace` (its path) in `trace` mode, or `logs` (each
`{name, path}`) and `edges` (each `{from, to}` as `{log, event}`, and `why`: `{kind: clock}`,
`{kind: join, id}` or `{kind: given}`), `sends` (`once` or `at_least_once`) and
`unmatched_receives` (each `{log, line, id}`) in `logs` mode; `outcome` with its `kind` as above,
`line`, and in `logs` mode `log`, and on a violation `outside_bounds`; `unchecked`, the
properties the check doesn't decide (What a trace checks), each `{name, needs,
check_refuses}` (`check_refuses` null or `{setting, property}`), empty when the check loaded no model or couldn't lower its properties;
`states`, `matched`, `most`, `generated`, `seconds`;
`behavior`, each state with its `line` (and `log`); `coverage` for one trace searched
breadth first, of the behavior reported (on a trace that doesn't match, of the lines before
the one it stops at; the coverage gates judge only a match); and in `logs` mode, on a divergence, `frontier`: each furthest cut's
`matched` (`{log, events}`), `states`, and the logs `blocked` and `waiting` there. A flag a
mode can't honour is an `error`, never ignored. Golden files for every kind and mode are in
`crates/spock/tests/golden/trace/`. Version 1, before Dec 2026, was one trace's only, called
a failed gate `coverage`, and `--log` printed the engine's raw `LogsReport`. Version 2 had no
`unchecked` or `outside_bounds`, and refused models with branching, past or probability
properties (exit 150).

### Refused inputs (`--strict`)

A driver that offers the system an input the model's state says nothing about, and sees
it refused, records the refusal as a line of its own: `{"refused": true, "action":
"State::recv", "args": [2]}`. It is no step of the run. `spock trace --strict` judges each in
F, the states the run could be in after the lines before it, closed under hidden steps (the
reference semantics' closure, checked as there):

- **failed** if the input is enabled in every state of F: no behavior of the model refuses
  it. The check stops there, as at a line no behavior matches: `diverges` (14), with
  `refused`.
- **passed** if it is enabled in none.
- **inconclusive** if in some: what the trace says can't tell. Counted; more than
  `--max-inconclusive` (default 0) is `inconclusive` (18). Log more, or stop hiding the
  action that makes the states differ.

Enabled means a step of `next` with the input's action and arguments exists from the
state, whatever it leads to, even a state that breaks an invariant. A line that fails
before a refusal is the verdict, and the refusal isn't judged. A refused input names an
action, sees no state, and comes after the initial state; it is one trace's, searched
breadth first, so `--log` and `--depth-first` refuse `--strict`. The engine's query is
`Session::enabled`; the JSON report adds `strict`: each refusal's `line`, `action`, `args`,
`enabled`, `candidates` and `verdict`, and the counts.
A model's `expect` never grades a trace (RFD0021).

### The library

`spock_trace` records a trace from Rust code and checks it.

```rust
/// A trace being recorded: lines in the order they're added. Cloning it shares it.
pub struct Trace { /* Arc<Mutex<..>> */ }

impl Trace {
    pub fn new() -> Trace;
    /// Records into a file too, a line at a time, for `spock trace`.
    pub fn to_file(path: impl AsRef<Path>) -> io::Result<Trace>;
    /// The initial state, as far as the system sees it.
    pub fn init(&self, state: impl Serialize);
    /// A step of `action`, with its arguments after `self` (a list, one value, or `()`) and
    /// what the system saw after it.
    pub fn step(&self, action: &str, args: impl Serialize, state: impl Serialize);
    /// A step the line doesn't name.
    pub fn saw(&self, state: impl Serialize);
    pub fn lines(&self) -> Vec<String>;
    pub fn text(&self) -> String;
}

/// Checks `trace` against `model` of the spec at `spec`. Behind the `check` feature, on by
/// default, which brings in the front end and the engine.
pub fn check(spec: impl AsRef<Path>, model: Option<&str>, trace: &Trace)
    -> Result<Matched, Rejected>;

pub struct Matched { pub lines: usize, pub most: usize }
/// Prints what `spock trace` prints, with Display and Debug, so `unwrap` fails a test
/// with it.
pub struct Rejected { pub line: Option<u32>, /* the reason */ }
```

- **Format:** lines are JSON in the shape of `spock check --json`'s trace steps. Rust types
  that mirror the spec's serialize to it with serde's defaults, and a map from serde reads
  as a whole map.
- **Order:** the order of the lines is the order of the calls. A concurrent system must
  record a step while it still holds whatever makes the step atomic, such as the lock or
  the critical section. Then no other step can come between the change and its line
  [XM §4.2.1, EWD998].
- **Cost:** recording is a serialization and a push under a lock. A release build can leave
  it out behind a feature.

### Ownership

- **The front end:**
  - the contract types in `spock_ir`, and `Value` and its printer;
  - the parser, `spock_types::trace(&Program, path, text)`;
  - the `spock trace` command and its JSON report;
  - wherever the model names hidden actions.
- **The engine:** `validate`, its search and report, and `spock_trace`.

### Invariants

- **Soundness:** every state a set holds is the end of a behavior of the model that matches
  the lines so far. Each is reached from an initial state by steps of `next` only.
- **Completeness:** every such state is in the set. Nothing is cut, except by `max_states`,
  which is an error and never a rejection.
- **The witness is a real behavior:** following the parents gives states joined by steps of
  `next` or stutters, and each state after a line matches that line.
- **Determinism:** the same trace and model give the same report: the same sets in the
  same order, and the same behavior and misses.
- **An event's values are of their places' types.** The engine reads a word by the type of
  the field or argument it is in, so an event is checked when it is read: a value of
  another kind than its place (a Bool for an integer, an atom the type lacks, a struct with
  a field missing) is refused there, with what was expected. The front end only makes
  values of the types it reads them at, but `Event` is a public type, and `validate` and a
  session take any (the audit's P1-AG: such a value was looked up in the store as an entry
  it wasn't). An integer outside its range is still a state outside its types, the model's
  to refuse. A negative integer at a `Nat` place, in a line, a nested value or an action's
  argument, is refused when it is read, in a trace file and in a session's public events
  alike ([RFD0018](RFD0018-natural-numbers.md)). Behind that, the store panics on a word
  that names no entry, which a check reports, instead of reading the memory its bits name.

### Testing and validation

- **Unit tests** on small specs, each against an answer worked out by hand: the guide's
  counter, a lossy channel with hidden losses, partial maps, sequences and structs, stutters,
  states outside their types, a spec that fails, and `max_states`
  (`crates/spock_engine/tests/trace.rs`).
- **A brute-force oracle:** `lost_update` written again in plain Rust, whose search tries
  every path and shares no code with the engine's sets, deduplication or hidden closure.
  1,000 random traces are random walks seen in part: fields, map keys, arguments and action
  names left out at random, maps in any order, and half of them with one event changed.
  A third hide the reads. The engine's `matched` must be the oracle's, and a behavior it
  returns must be a real one: each state a step or stutter of the Rust model, matching its
  event.
- **Mutation checks** on the matcher and the search, as for the engine's other parts. Of 30
  mutants, the tests catch every one.
- **End to end:** `crates/spock_trace/tests/counter.rs` runs the counter above. The locked
  version is accepted over 20 runs of two threads, and the lost update is rejected at line 3
  with the message above.
- **Against TLC:** EWD998ChanTrace.ndjson is a Java implementation's log that TLC accepts
  against EWD998Chan. Once logs written in the system's own terms are mapped (a later
  slice), spock must give TLC's answer on it and on mutated copies.

### Rollout

1. **Slice 1, built on 2026-11-30:**
   - The contract (0005d09), and `validate` with named and unnamed lines, partial states,
     stutters, hidden actions and misses (41c4f90).
   - The parser (1e41480), the model's `hidden` (ce7eac6), and `spock trace` (11deebe).
   - `spock_trace` with `check` (9b1b3da).
2. **Slice 2:** logs in a system's own terms, mapped to steps by a spock action, checked
   against TLC on EWD998ChanTrace.
3. **Slice 3, on the fork branch `rfd0008-slice3-merge` (not upstream):** several logs of one
   run, searched in every order their clocks and ids allow, and a depth-first mode. See
   "Several logs" below.
4. **Slice 4:** test generation from the spec: behaviors written out to drive an
   implementation, and the actions a set of traces covers.

### Several logs (slice 3)

A run of a distributed system writes several logs, each in its own order: a process's, a
node's, a service's. No sort of them is exact. TLA+ trace validation merges logs into one
order before TLC checks it, by a scalar clock [TV], by one file on one machine [ETCD], or by
one topological sort of vector clocks that breaks ties as a hash map iterates
(EWD998ChanTrace's `CausalOrder`). Each is right only when the actions it puts in an order
they didn't take commute in the spec. spock searches every order instead.

```console
$ spock trace inbox.spock --log trusted=trusted.jsonl --log orchestrator=orchestrator.jsonl
in the order trusted:2 trusted:3 orchestrator:2 orchestrator:3 orchestrator:4 orchestrator:5
two: ok, a behavior matches all 8 states of 2 logs (at most 1 candidate, 11 generated in 0.00 s)
```

- **What orders the logs.** Each log's own order, and edges between them, from keys a JSON
  line may have besides its event:
  - `"clock": {"a": 3, "b": 1}`, a vector clock: the line follows every line of `b` whose own
    entry is at most 1. A log whose lines carry no entry of their own counts its steps from 1.
    A log gives its own entry on every step or on none: one that mixes them is an error, as
    no count for the lines without one agrees with the lines that have one. A log's own clock
    that goes back is an error. A clock that counts events the log doesn't write down still
    works, since a line follows the last line the entry covers.
  - `"sends": "d-17"` and `"receives": "d-17"`: each receive follows the id's send. An id is
    sent once, unless `--at-least-once` says the run retries: then one log may send an id
    again, and each receive follows the first send. Sends of one id from two logs are an
    error either way, since a receive follows one of them and an edge can't say which. A
    receive no log sends is a warning, orders nothing, and is listed in the JSON report's
    `unmatched_receives`.

  Nothing else orders them. Timestamps don't, as RFD0014 says of telemetry: different
  machines' clocks disagree. The front end makes the edges, `spock_ir::Logs { logs, edges }`,
  each with what it rests on (`Order::Clock`, `Order::Join(id)`, `Order::Given`), and the
  engine reads no clock. `Event` and `Trace` are unchanged.
- **Matching.** A behavior matches the logs when it matches some interleaving of their events
  that keeps each log's order and every edge. Every log's first event is what it saw of the
  initial state, and the initial state matches all of them. Hidden steps come between any two
  events, as in one trace. A match needs none after the last event, and the states hidden
  steps reach after it are checked, for one trace and several alike (the reference
  semantics above).
- **The search.** Over pairs of a state and a cut, how many events of each log are matched,
  as linearizability checkers search a state and the operations linearized (Lowe; Porcupine).
  Two orders that reach the same state at the same cut are the same from there on, so each
  pair is kept once, and the answer stays exact. An event is ready when the cut covers its
  required cut: every event before it by the edges, closed transitively. Edges that order an
  event before itself are an error. Breadth first goes a layer at a time, every cut with the
  same number of events matched, and with one log is slice 1's search: `step_many` takes the
  events ready at a cut together, and runs `next` once a state for all of them.
- **Depth first** (`--depth-first`, one trace too) keeps every (state, cut) it has seen.
  When the model checks no invariant or step property it stops at the first behavior that
  matches every event: CCF's case, where breadth first took an hour and depth first under a
  second [CCF §6.4]. Otherwise it visits every pair, as a rejection always does, so it gives
  breadth first's answer (the reference semantics above). The report says which search ran.
- **A rejection** names the event the furthest order stops at, why from the states there, as
  for one trace, and every cut that far: each log's position, whether its next event is
  ready, and whether any state takes it. `matched` is the most events any order matched.
- **Cost.** The cuts are at most the product of the logs' lengths, and with few logs that
  are mostly ordered, far fewer: deciding a match is NP-complete in general, and tractable for
  a fixed number of logs (Gibbons and Korach; Lee Zheng Han and Umang Mathur, "Fixed Parameter Tractable
  Linearizability Monitoring", DOI 10.1145/3808315, arXiv 2509.05586: O(c^k·poly(n)), with at
  most 1 + n·2^(k−1) cuts for k logs). A partial-order reduction, taking only a log's next
  event when it is independent of every other log's, is not planned: measured on matching
  and on rejecting logs (redteam/perf/multilog/README.md), an ideal one saves under 3x on
  the one case that takes over a second (Paxos, 5 acceptors, ballots to 6: 14 s rejecting),
  whose cost is the width of a cut, not the interleavings: the same log with each
  acceptor's line showing the ballot it moved to takes 0.04 s. On a rejecting log depth
  first visits every pair breadth first does, so it is no faster there.
- **Not yet:** `Session` takes one order, so several logs are batch only, until #28 decides
  what a session's frontier is; coverage gates (`--require-*`, `--max-stutters`) apply to one
  trace searched breadth first, and `--log` or `--depth-first` refuse them.

## Drawbacks

- **Acceptance is only as strong as the trace.** A trace that says little can match a
  behavior the system didn't take, so a wrong run can be accepted [TV §4.5]. The report
  shows how many states the run could have been in, to make that visible.
- **Logging at the right points is the user's work.** If the system logs a step at the
  wrong moment, or in the wrong order across threads, the trace is rejected for a reason in
  the instrumentation, not the code. TV, CCF and MongoDB all report this as the main cost
  [TV §4.3, CCF §6.5, XM §4.2].
- **The front end and the engine both grow,** and there is a new crate to keep.
- **Breadth first can be slow when lines say little:** it keeps every state the run could
  be in, where depth first could find one matching behavior quickly. CCF measured under a
  second against about an hour [CCF §6.4]. That's slice 3.

## Rationale and alternatives

- **A trace spec in spock, as TLA+ writes one (rejected for slice 1).** The user would
  write an action per kind of line, with its constraints, as TLA+'s `IsX` predicates. That
  is general, but it's a second spec to write and debug, and the rejections TLC users
  struggle with come from it. Lines in the spec's own terms need none, and slice 2's
  mapping action covers the general case when it's needed.
- **Compiling each line into a step predicate (rejected).** The front end could turn each
  line into an IR function `fn(self, next) -> Bool` that the engine compiles. It reuses the
  checks, but making machine code takes 0.2 to 1 ms a function. A 100,000-line trace would
  spend 20 to 100 s compiling before it checks anything. Lines as data, matched against
  decoded states, cost nothing up front.
- **Refinement (rejected).** Checking that every behavior the trace allows is the spec's
  needs a refinement mapping for whatever the trace leaves out [PR]. TLA+ users check that
  some behavior matches instead [TV §4.1].
- **Depth first by default (deferred).** It finds one matching behavior faster when lines
  say little, but a rejection must still exhaust everything. Breadth first gives the first
  line no behavior explains directly, and the sets the misses are drawn from. Depth first
  with a seen set of (state, line) is a later mode.
- **ITF as the trace format (deferred).** Apalache's and Quint's JSON format holds whole
  states with tagged values. A system logging partial states and action names fits it
  badly, but it is the right format for writing behaviors out for test generation [ITF].
- **Doing nothing.** Users would write TLC-style trace specs by hand against spock's
  behaviors, with no tool support.

## Prior art

- **TLA+ trace validation with TLC** [TV, CCF, EWD998, ETCD]:
  - A trace spec extends the spec. It reads the log with the Json module, and constrains
    each step with `IsEvent` and the logged values.
  - A VIEW with the level lets a state repeat, and a postcondition on the diameter decides
    acceptance.
  - TLC added action composition, depth-first search and debugger support for it.
  - Lessons spock takes:
    - partial logs with event names and arguments;
    - stuttering for system steps the spec lacks;
    - composed or hidden actions for different grains of atomicity;
    - a single order from a test driver.
- **Pressler's composition of a trace with the spec** [PR]: trace checking as asking
  whether the composed spec contains the trace, with stutters on either side. spock's hidden
  steps are the spec's side, limited to the actions named.
- **MongoDB's eXtreme Modelling** [XM]:
  - Trace checking failed on a large server with a spec too abstract for its code, and
    locking that made consistent logging hard.
  - Test generation succeeded on a 1,000-line function written from its spec.
  - Lessons spock takes: trace modules in unit tests, and build the checking in.
- **PObserve** [P]: runtime monitoring of P specs over service logs, which are parsed into
  events and sequenced by timestamp. It checks monitors, not a spec's behaviors.
- **Porcupine and Knossos** [PC]: linearizability checking of a concurrent history against
  a sequential model. They take histories with overlapping operations, where spock takes
  one order.
- **ITF and itf-rs** [ITF]: a JSON trace format for behaviors, read into Rust types for
  model-based tests.

## Unresolved questions

### Before acceptance (for Leo)

1. **Where hidden actions are declared:** settled, (a), by Leo, 2026-11-30: a model
   setting, `hidden = [State::lose];`. The model documents how the system is instrumented,
   next to the spec, and every run checks the same way. There is no CLI flag.
2. **Invariants on the trace:** settled, (b), 2026-12-02 (after Poneglyph feedback). Every
   state a matching behavior can reach — initial, hidden, or after an event — is checked in
   `spock check`'s order: types first, then `invariants`, then initial parts of `properties`
   on line 1, and `step_properties` (plus safety parts of `properties` and `refines`) on
   every changing step. Violations return `InvariantViolated` (exit 12) or `PropertyViolated`
   (exit 13).
3. **An unnamed line:**
   - (a) any step of `next`, or a stutter;
   - (b) a step only, with a stutter written as such.

   Recommendation (a), as TLA+ allows stuttering anywhere. A resend is then a line with no
   action.

### During implementation

- **Misses shown:** settled at the first 3 states before the event (`MISSES = 3`), with up
  to 8 argument lists (`ARGUMENTS = 8`) and at most 10,000 successors compared
  (`CANDIDATES = 10_000`).
- **Default of `max_states`:** settled at 1,000,000 (holds about 100 MB of states).

### Out of scope

- Online checking while the system runs, and blocking unsafe steps as a monitor would.

## Future possibilities

- **Logs in the system's own terms.** A spock action takes a line of the system's log, a
  value of a type the user declares, and yields the spec steps it stands for. It can call
  the spec's actions, compose them, require what the line says of the state, or stutter.
  The engine checks that each step it yields is a step of `next`. EWD998ChanTrace, checked
  against TLC, is its test.
- **Several logs.** Merge nodes' logs in an order their vector clocks allow, as
  EWD998ChanTrace's `CausalOrder` does, or search over the orders they allow.
- **Depth first,** with a seen set of (state, line), for traces that say little.
- **Coverage:** which actions, and which of their branches, a set of traces exercised, so CI
  can say when the tests stop finding new behavior [EWD998, TODO A].
- **Test generation:** write behaviors out, as ITF or as these lines, for a test harness to
  replay against the implementation [XM §5, ITF].
- **More languages:** a recorder for TypeScript, Go and others writing the same lines.

## References

- [R] ai-research, `personal/spock/trace-validation`: the research note, sources and saved
  copies.
- [TV] H. Cirstea, M. A. Kuppe, B. Loillier, S. Merz. Validating Traces of Distributed
  Programs Against TLA+ Specifications. arXiv:2404.16075, 2024.
- [CCF] H. Howard, M. A. Kuppe, E. Ashton, A. Chamayou, N. Crooks. Smart Casual
  Verification of the Confidential Consortium Framework. NSDI 2025, arXiv:2406.17455.
- [PR] R. Pressler. Verifying Software Traces Against a Formal Specification with TLA+ and
  TLC. 2018. https://pron.github.io/files/Trace.pdf
- [XM] A. J. J. Davis, M. Hirschhorn, J. Schvimer. eXtreme Modelling in Practice. PVLDB
  13(9), 2020, arXiv:2006.00915.
- [EWD998] tlaplus/Examples, `specifications/ewd998/EWD998ChanTrace.{tla,cfg,md,ndjson}`.
- [ETCD] etcd-io/raft, `tla/README.md` and `tla/Traceetcdraft.tla`.
- [ITF] Apalache ADR-015, the Informal Trace Format, and informalsystems/itf-rs.
- [P] The P language, PObserve.
- [PC] anishathalye/porcupine.
