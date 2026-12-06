# RFD0019 - Driving concurrent systems from case files

- Feature Name: `concurrent_drivers`
- Status: Draft
- Author: Josh Vera (drafted with Claude; the soundness arguments below are reasoning, not
  published results, except where cited; the experiment in Evidence was built and run by
  Claude)
- Start Date: 2026-12-06
- Builds on: [RFD0008](RFD0008-trace-validation.md) (`--strict`, several logs),
  [RFD0016](RFD0016-test-generation.md) (case files, driver contract v2)

## Summary

RFD0016 replays a case's inputs one at a time: a step method returns `Took` once its
effects show in `observe`, the test reads the state, and the run is one total order. That
works when the driver holds all of a system's nondeterminism, as a sans-IO Paxos does. It
stops working when the system has its own threads: one input at a time can't find a bug
that needs two in flight, and a state read after step *a* may already include step *b*.

This RFD lets a driver keep several inputs in flight without making `spock trace` guess an
order. The driver runs `k` *lanes*. Each lane gives inputs one at a time and writes its own
log, and before it issues an input it records how many inputs each lane has seen return.
Those counts are a vector clock, which RFD0008's Slice 3 already reads. An input that
returned before another was issued took its step first; nothing else is ordered, and
`spock trace` searches every order the counts allow.

Three pieces, none of which changes what a model means:

1. **Lanes.** A lane's log is a Slice 3 log: one line per input the system took, in the
   lane's order, with a `clock` that is the driver's own record of which inputs had
   returned. It is Herlihy and Wing's interval order, `a` before `b` when `a` returned
   before `b` was issued, counted by the driver instead of read from a clock.
2. **One barrier, then the last inputs alone.** When every lane has finished, the driver
   reads the whole state once, on a line that matches only a stutter, and gives each case's
   last input one at a time, as RFD0016 does. `spock trace --strict` judges each refusal
   there, over the one set of states every allowed order ends in.
3. **Aim.** A case's inputs don't make a concurrent system reach the goal: another legal
   order can take the run elsewhere. The harness compares the last input's `expect` with
   what the engine says of it and reports a case whose last input didn't get the expected
   outcome as *missed*: never green, and never a failure of the implementation.

Case files, goal ids, verdicts and exit codes stay as they are. The RFD adds two things to
`spock trace` (a stutter-only line, and `--strict` under `--log` after a barrier), a
generated `Lanes` trait, and a run record the harness writes. The worked example's runs
(`rfd0019-example/`) use today's `spock trace --log`, unchanged. All three are prototyped on
branch `claude/rfd0019-prototype`, and a threaded store driven by lanes found no wrong edge
in 5,802 and no failed correct run in 100 seeds (Evidence).

### Terms

- A *lane* is one sequence of inputs the driver gives one at a time. `k` lanes give at most
  `k` inputs in flight.
- An input is *in flight* between its *issue* (the driver hands it to the system) and its
  *return* (the step method returns).
- The *barrier* is the point after every lane has finished, where no input is in flight
  and the driver has read the state.
- A case's *prefix* is its inputs but the last; its *last input* is the one its goal is
  about: taken where the model takes it, or refused where the model refuses it (RFD0016,
  Case files).

RFD0016's terms carry over: *taken*, *refused*, *probe*, *strict*, *drivable*.

## Motivation

RFD0016's tests pass for the Paxos and Raft testbeds, whose implementations are sans-IO: the
driver delivers every message and calls every timer, so it owns one total order, and
RFD0008's easy case applies. A store with a lock per key, a replicated log with its own
threads, or a runtime that interleaves handlers at every `await` is not like that. Driving
one input at a time tests only the orders a serialized client produces, and Lowe found that
a global lock in the test harness "masked the lack of synchronization in the datatype"
[L17].

Three facts on the trunk make concurrency cheap to add now:

- **The driver contract says when a step happened.** `Took` means the step's effects show
  in `observe` when the method returns (RFD0016, Drivers), so a step that returned took
  effect before its return. That is the half of an interval a driver can vouch for.
- **Slice 3 searches several logs.** `spock trace --log name=path ...` matches a behavior
  against every interleaving that keeps each log's order and every edge, where edges come
  from vector clocks, message ids or the logs as given, never from a timestamp (RFD0008,
  Several logs).
- **What a line says decides the cost.** On a five-acceptor Paxos run whose lines named only
  actions and message ids, one cut kept 465,565 states and breadth first took 50.1 s, while
  an ideal partial-order reduction would have saved at most 4.55x
  (`redteam/perf/multilog/README.md`). A lane writes its own lines, so it can make them say
  enough.

Specular, the closest published pipeline, handles lock-free code the same way: each thread
writes `[start, end]` intervals from the CPU's timestamp counter, and a thread may step "iff
no other thread has a pending event that completed before this thread's next event
started" [SP]. Spock reads no timestamps (RFD0014: machines' clocks disagree), so the
driver counts returns itself, in one process, and writes the counts as Slice 3's clocks.

## Goals

- Run several cases with up to `k` inputs in flight, and check the run with `spock trace`:
  accepted iff some behavior of the model matches some order the driver's records allow,
  given the driver keeps the rules below.
- No timestamps, no inferred order, no order a driver claims but didn't wait for.
- Keep case files, goal ids and the driver contract as they are.
- Keep RFD0016's sequential replay as it is. In this RFD, `k = 1` *means* that replay: one
  case per fresh instance, one trace, with its gates (`--require-all-fields --max-stutters
  0`), and no lanes or barrier. Lanes start at `k = 2`.
- Report a case whose last input didn't get its expected outcome, so a suite can't pass on
  runs that tested nothing.

## Non-goals

- Exploring schedules. Lanes and `k` decide what may overlap; which order the system then
  takes is the system's.
- Steps the driver doesn't give. Every non-hidden step of a case is driven, as in RFD0016.
  Rigs that only wait for some steps (a real network's deliveries) are future work.
- Logs in a system's own terms (RFD0008 Slice 2). Lanes write steps in the spec's terms.
- Live telemetry and monitors (RFD0014, RFD0015). A lane log is a test artifact.
- New verdicts or exit codes.

## Guide-level explanation

`rfd0019-example/bank.spock` is a store of two balances, each operation one atomic step:

```rust
action deposit(self, a: Account, n: Int) -> State {
    require n >= 1 && n <= 2;
    require self.bal[a] + n <= 4;
    Self { bal: self.bal.update(a, self.bal[a] + n) }
}
action transfer(self, from: Account, to: Account, n: Int) -> State { ... }
```

A Rust store with a lock per account implements it. Each operation returns the balances it
wrote, read while it holds the locks. A test with two lanes gives lane `a` the inputs
`deposit(A, 2)` then `transfer(A, B, 1)`, and lane `b` the input `deposit(A, 1)`. Lane `b`
issues its deposit while lane `a`'s is in flight, so the clock it read says nothing about
`a`; lane `a` issues its transfer after both deposits returned:

```json
// a.jsonl
{"state": {}}
{"action": "State::deposit", "args": ["A", 2], "state": {"bal[A]": 2}, "clock": {"a": 1}}
{"action": "State::transfer", "args": ["A", "B", 1], "state": {"bal[A]": 2, "bal[B]": 1}, "clock": {"a": 2, "b": 1}}
// b.jsonl
{"state": {}}
{"action": "State::deposit", "args": ["A", 1], "state": {"bal[A]": 3}, "clock": {"b": 1}}
// last.jsonl: the full initial state, then the barrier
{"state": {"bal": {"A": 0, "B": 0}}}
{"state": {"bal": {"A": 2, "B": 1}}, "clock": {"a": 2, "b": 1}}
```

`spock trace` (trunk fa0c0b1, today) finds the order:

```console
$ spock trace bank.spock --model two_accounts --log a=a.jsonl --log b=b.jsonl --log last=last.jsonl
search: breadth first
in the order a:2 b:2 a:3 last:2
two_accounts: ok, a behavior matches all 7 states of 3 logs (at most 1 candidate, 38 generated in 0.00 s)
```

A store whose deposit reads and writes without the lock lets `b` overwrite `a`'s 2 with 1,
and `b`'s line says so. No order matches, exit 14:

```console
error: no order of the logs has a behavior of two_accounts that matches b line 2
 --> lost/b.jsonl:2:1
the spec's State::deposit(A, 1) gives bal[A] = 3, and the line says bal[A] = 1
```

That bug needs two deposits in flight: at `k = 1` every deposit sees the last one's write.
The example's other runs show the two rules a driver must keep. A lane that reads the
counts *after* issuing claims an order that didn't happen and fails a correct run (`late`,
exit 14; the same run read before issuing passes, `early`). And a barrier written as an
unnamed line lets a step no line names pass: a deposit that also adds 1 to B, which its
response doesn't show, matches, because the barrier line is read as `deposit(B, 1)`
(`absorb`, exit 0). That is why the barrier must match only a stutter.

After the barrier the harness gives each case's last input alone, through `Driver`. A
taken one already works on trunk: the example's `taken` run adds two last inputs to `last`
and matches "in the order a:2 b:2 a:3 last:2 last:3 last:4". A guard case's last input
is a probe the model refuses at the goal. The implementation refuses it, and the harness
writes a refused line after the barrier in `last`. With this RFD's second change,
`spock trace --strict --log ...` judges it over F, the states at the cut where every lane is
done: refused as expected if the input is enabled in none of F, a failure if in all,
inconclusive if in some. The example's `probe` run is the same check on the order `spock
trace` found, written as one trace, which trunk's `--strict` takes today: refusing
`transfer(B, A, 2)` passes (B holds 1), and refusing `deposit(A, 1)` fails, exit 14,
"enabled in 1 of 1 state the run could be in: no behavior refuses it".

## Reference-level explanation

### Lanes and their clocks

A run has lanes `1..k` and one driver process. The driver keeps one counter per lane,
`returned[l]`, the number of lane `l`'s inputs whose step method has returned (with any
result), read and written under one lock. A lane, for each of its inputs:

1. skips the input if an earlier input of the same case was refused or unsupported;
2. reads `returned` for every lane, under the lock;
3. issues the input and waits for the step method to return;
4. increments `returned[l]` under the lock and, if the system took the step, writes its
   line: `action`, `args`, the `state` fields the step's own result shows, and `clock`
   holding the counts read in step 2 for the other lanes and its own entry, the new
   `returned[l]`.

A refused or unsupported input writes no line, since neither is a step; the run record
keeps it. A lane's log starts with an empty first line, `{"state": {}}`: what it saw of the
initial state is nothing.

The clock is RFD0008's: `"clock": {"b": 3}` orders the line after every line of lane `b`
whose own entry is at most 3. Every lane line gives its own entry, its return count, which
also counts the inputs it wrote no line for: Slice 3 allows a clock that counts events a
log doesn't write down (`crates/spock_types/src/logs.rs`). Without the own entry, a lane
that refused one input would number its lines apart from its counter, and `"b": 3` would
point at a line that hadn't returned when the clock was read.

**Why the edges are sound.** Let `x`'s clock say `"b": 3`, and `a` be lane `b`'s input whose
return made the count 3. Lane `b` incremented the count after `a`'s method returned, and
`x`'s lane read it before issuing `x`. `Took` means `a`'s step had taken effect by its
return, and the system couldn't take `x`'s step before it was given `x`. So `a`'s step came
before `x`'s, which is what the edge says. An entry that counts a refused or unsupported
input orders only the lines before it. The argument needs three things, each a rule of this
RFD:

- **One counter domain.** The counters live in one process under one lock. Lanes in two
  processes are unordered.
- **The contract.** A step method returns `Took` only once the effect shows. A driver for a
  system that acknowledges before applying (a queue that accepts a message) waits inside
  the method until the effect is visible; a system whose effect it can't see can't be
  driven concurrently under this RFD.
- **No reused input.** A driver that retries inside a step method retries the same step; if
  the system applied it twice, the second is a step no line names, and the run diverges.

**Which errors are safe.** A clock read *earlier* than step 2, or a counter incremented
*later* than step 4, counts fewer returns and drops edges: the check gets weaker, never
wrong. A clock read *after* the issue, or a counter incremented *before* the return, can
count a return that came after the issue, which adds an edge the run didn't follow, and a
correct run fails (the example's `late` run) [CCF §6.5]. A wrong edge shows only on the
schedules where the two inputs overlapped, so the contract tests that check it hold one
input at a point inside the system until the other returns.

**What a pass means.** With `k = 1` the lane's order is the run's, and a pass says the run
that happened is a behavior of the model. With `k > 1` a pass says some order the driver's
records allow is a behavior. A bug that shows only in the order the system actually took,
when another order the records allow is fine, passes. That is like linearizability against
the model [HW], and weaker, since refused inputs are dropped rather than ordered. A failure
says no allowed order matches; it rests on the driver keeping the rules above.

### What a lane line says

A line with only `action` and `args` leaves the most states open, and open states are what
Slice 3's search pays for. A lane line says what the step's own result shows: the balance a
deposit wrote, the value a read returned, the id a create assigned. It must not say
anything read after the step, which another lane may already have changed. That is
RFD0008's rule that a concurrent system records a step while it holds what makes the step
atomic, applied to the driver: a step's result is produced inside the step, a later
`observe` is not.

### The `Lanes` trait

The generated `Driver` returns `Applied` from a step and gives state only through
`observe`, with `&mut self`. Lanes call steps at once and need each step's result, so
`spock types --lanes` adds a second trait. A rig implements all of both: `Lanes` for the
prefix inputs, which lanes give at once, and `Driver` for `init`, the barrier's `observe`,
`close`, and the last inputs, which run after the barrier through `Driver`'s step methods,
each followed by `observe`, as in RFD0016:

```rust
pub enum Stepped { Took(Shown), Refused(String), Unsupported(String) }

pub trait Lanes: Sync {
    fn deposit(&self, a: Account, n: i64) -> Result<Stepped, DriverError>;
    fn transfer(&self, from: Account, to: Account, n: i64) -> Result<Stepped, DriverError>;
}

pub fn dispatch_lanes<L: Lanes>(lanes: &L, step: &Action) -> Result<Stepped, DriverError>;
```

`Took(shown)` carries only what the step's result shows. That is usually one key of a map
field (`bal[A]`), which the generated `Observation` can't say: it holds whole fields. So
`--lanes` also generates `Shown`, a JSON object with a setter per field and one per key of
each map field whose key the trace reader takes in a path (atoms and integers, as `--lang ts
--driver` types them), and `From<Observation>`:

```rust
let shown = Shown::default().bal_at(&from, &f).bal_at(&to, &o); // {"bal[A]": 1, "bal[B]": 1}
```

What `Shown` leaves out is unknown. TypeScript needs no new type: `StateObservation` under
`--driver` already takes `"bal[A]"`.

```ts
export type Stepped =
  | { readonly kind: "took"; readonly observation: StateObservation }
  | { readonly kind: "refused"; readonly reason: string }
  | { readonly kind: "unsupported"; readonly reason: string };
export interface Lanes {
  deposit(a: Spock_Account, n: number): Promise<Stepped>;
  transfer(from: Spock_Account, to: Spock_Account, n: number): Promise<Stepped>;
}
export function dispatchLanes(lanes: Lanes, step: Action): Promise<Stepped>;
```

`DriverError` aborts the run in both, as in RFD0016.

### The barrier and the last inputs

When every lane has finished, no input is in flight. `observe` then reads a state no lane
is changing, provided the system takes no non-hidden step of its own when no input is in
flight (every non-hidden step of the model is driven) and `observe` reads the state
atomically, under the system's locks or from a snapshot. A model with hidden actions is in
scope: the system may still take hidden steps while idle, so the barrier's state is one of
the states hidden steps reach, which is what F's closure under hidden steps already
allows.

The harness writes a log of its own, `last`:

1. its first line, the full state `Driver::init` started from;
2. the barrier: the full state from `observe`, on a stutter-only line, with a clock holding
   every lane's final count;
3. each case's last input, one at a time, as RFD0016's sequential replay writes them: a
   named step with the full observed state after it if taken; if refused, a refused line,
   then a stutter-only line with the state observed after it, so a refusal that changed
   something fails (RFD0016: a refused input must change nothing).
   Cases whose last input expects `refused` go first, in case-id order, then those that
   expect `taken`, in case-id order: a refusal changes nothing, so a refused probe leaves
   the next one the same F; a taken input moves it.

**A stutter-only line.** RFD0008 lets an unnamed line match a stutter or any step of `next`
(its question 3, option (a)), and the example's `absorb` run shows the cost under lanes. The
change, in any trace or log:

- `{"stutter": true, "state": {...}}` matches only a stutter: the state before and after
  is the same, and it is what the line says. It may also have `clock`, `sends` and
  `receives`.
- It is an error for it to have `action` or `args`, for `stutter` to be anything but `true`,
  or to be a log's first line (exit 150, with the line).
- In one trace it counts toward `--max-stutters` like any stutter.
- `spock_ir::Event`'s `action: Option<..>` becomes an enum, `Step(action, args) | Any |
  Stutter`, so a named stutter can't be built. RFD0008's sentence that `Event` and `Trace`
  are unchanged by Slice 3 is amended, and `spock_ir` is the two sessions' contract, so the
  change is announced (AGENTS.md).
- The generated trace types (`spock types`) gain the stutter line; the JSON report needs
  nothing new: the line is reported as any line.

**Strict refusals after the barrier.** Today `--log` refuses `--strict`, because a refused
line is judged in one set of states, F, and several logs have one per cut. Once every event
of every other log comes before a line, the cut there is unique. The change:

- Under `--log`, a log may hold refused lines (`{"refused": true, "action": .., "args":
  ..}`, no clock). A refused line stands after the event before it in its log, as in one
  trace.
- Each must come after an event that every event of every other log precedes, by the edges
  transitively. Every log's first line, the initial state, counts as before it: the search
  matches all first lines before any step, so a lane that took nothing needs no clock entry.
  Any other refused line under `--log` is an error naming the first event not before it
  (exit 150).
- F is the states at that event's cut, closed under hidden steps, as RFD0008 defines it. The
  breadth-first search over (state, cut) already holds that set; the front end reads the
  refused lines (today `strict_trace` reads one file), and the engine judges each from its
  cut's states with the query `Session::enabled` uses. `Session` stays single-order.
- The verdicts are RFD0008's: failed if enabled in all of F (exit 14, `refused`), passed if
  in none, inconclusive if in some (counted; more than `--max-inconclusive`, exit 18). The
  JSON `strict` entries add `log`; `line` is the line in that log.
- `--depth-first --strict` stays an error, so these runs search breadth first, and coverage
  gates (`--require-*`, `--max-stutters`) stay refused under `--log`. RFD0008's text that
  `--log` refuses `--strict`, and `docs/exit-codes.md`'s row 18, change to "one trace, or
  after every other log under `--log`".

The check stops at the first failed refusal, as at a line no behavior matches. A harness
passes `--max-inconclusive` equal to the number of refused lines, so inconclusive ones are
counted, not stopping, and reads each case's verdict from `strict` by its line. Cases after
a failed refusal are *unjudged*, and the run has failed.

**Mid-run refusals.** A case input refused while other lanes run has no single F, and the
harness can't check that the refusal changed nothing, since other lanes are changing the
state. It writes no line, the run record lists it as unjudged, and its case's remaining
inputs are skipped. Two cases whose prefixes share an input (most Paxos cases start with
`phase1a`) can make one of them refused mid-run; lane assignment (open question 2) decides
how often.

### Aim

A case's inputs were the shortest behavior to a goal. Under concurrency the system may take
a legal branch the case didn't aim at, and its last input then lands somewhere the goal
doesn't hold. The verdict is still exact; the test tested something else.

A run with lanes always uses `--strict`: without it, a refused last input has no verdict
and no outcome. The harness gives each case one outcome, from the last input's `expect`,
what its step returned, and the engine's report:

| Last input `expect` | Returned | Engine says | Outcome |
|---|---|---|---|
| `refused` | `Refused` | enabled in none of F | as expected |
| `refused` | `Refused` | in some | inconclusive |
| `refused` | `Refused` | in all | the run fails |
| `refused` | `Took` | the line matches | missed |
| `refused` | `Took` | no behavior matches | the run fails |
| `taken` | `Took` | the line matches | as expected |
| `taken` | `Took` | no behavior matches | the run fails |
| `taken` | `Refused` | enabled in none | missed |
| `taken` | `Refused` | in some | inconclusive |
| `taken` | `Refused` | in all | the run fails |
| any | a prefix input refused mid-run | | missed (the refusal unjudged) |
| any | a prefix input unsupported | | skipped and counted, as RFD0016 |
| any | the last input returned `Unsupported` | | skipped and counted |
| any | after the run failed (a failed refusal, a taken line no behavior matches, or a lane line that diverged) | | unjudged |

**What "as expected" says.** The last input got the outcome its case expects in every state
the run could be in. It doesn't say the goal held: a guard goal is a state where one require
alone is false, and a probe refused in every state of F shows the action disabled there, not
that this require disabled it. In a fully observed `k = 1` run the prefix fixes the state
the goal was found in; at `k > 1` it may not. Telling them apart needs the goal's predicate
over F, the `--goal` that the 5/5 plan's Phase 4 removed for want of a consumer (open
question 3). Write cases, whose goal is a state where a wrong write would differ, run only at
`k = 1` until then.

Rules for a runner:

- **`k = 1` first.** A case runs concurrently only after it passes at `k = 1` on the same
  build, as PropEr runs a parallel case only where its sequential prefix is valid [PR]. A
  refusal that is a bug sequentially is caught there, so a mid-run refusal never hides one.
  A suite keeps its `k = 1` runs; concurrent runs add to them.
- **Missed is never green.** Osmocom stopped using TTCN-3's inconclusive because JUnit
  showed it as passed [OS]. A runner reports missed and inconclusive cases under an aim gate
  of their own, apart from verdict failures, with the rate per case and `k`; RFD0013's "no
  positive skip policy" applies.

### Run records

Nothing about a concurrent run goes into a case file: cases are byte-compared regression
tests and never replaced (RFD0016). A run writes `run.json` beside its logs; `rfd0019-example/taken/` has one, with the
`trace.json` it points at:

```json
{"version": 1, "spec": "bank.spock", "model": "two_accounts", "k": 2, "seed": 1,
 "lanes": {"a": ["0a1b2c3d4e5f"], "b": ["6f5e4d3c2b1a"]},
 "inputs": [
   {"case": "0a1b2c3d4e5f", "index": 0, "lane": "a", "returned": "took", "line": 2},
   {"case": "6f5e4d3c2b1a", "index": 0, "lane": "b", "returned": "took", "line": 2},
   {"case": "0a1b2c3d4e5f", "index": 1, "lane": "a", "returned": "took", "line": 3}],
 "last": [
   {"case": "0a1b2c3d4e5f", "expect": "taken", "returned": "took", "line": 3},
   {"case": "6f5e4d3c2b1a", "expect": "taken", "returned": "took", "line": 4}],
 "outcomes": {"0a1b2c3d4e5f": "as_expected", "6f5e4d3c2b1a": "as_expected"},
 "trace": {"exit": 0, "report": "trace.json"}}
```

| Field | Meaning |
|---|---|
| `version` | 1 |
| `spec`, `model` | what `spock trace` ran against |
| `k`, `seed` | lanes, and the seed that dealt cases to them: a diagnostic, never an oracle |
| `lanes` | each lane's cases, by id, in the order it gave them |
| `inputs[]` | each prefix input: `case`, `index` in the case, `lane`, `returned` (`took`, `refused`, `unsupported`), `line` in the lane's log when it wrote one, `unjudged: true` for a mid-run refusal |
| `last[]` | each last input, in the order given: `case`, `expect`, `returned`, `line` in `last` |
| `outcomes` | case id to `as_expected`, `missed`, `inconclusive`, `skipped` or `unjudged` (Aim) |
| `trace` | `spock trace`'s exit code, and its `--json` report's path |

Cases are named by their own ids (the ids above are illustrative); a run has no id beyond
its record's path. Nothing about a run goes into a case file.

## Drawbacks

- **A concurrent pass is weaker than a sequential one.** It says some allowed order is a
  behavior, not that the order that happened is. Hence `k = 1` first, and kept.
- **The rules are a driver's to keep.** A `Took` returned early, or a clock read late, makes
  a wrong edge and a false failure that nothing in Spock can see.
- **The barrier serializes.** The last inputs, where guard cases test what they test, run
  alone; concurrency reaches the prefixes only, and the search stays wide until the
  barrier.
- **No coverage gates.** `--log` refuses `--require-all-fields` and `--max-stutters`, which
  RFD0016's replays use, so a run with lanes can't ask that every field be seen. The `k = 1`
  runs keep them.
- **Breadth first only.** `--strict` refuses depth first, so a concurrent run pays breadth
  first's cost, which on wide cuts is seconds to minutes (Motivation).
- **Every step is driven.** A rig over a real network can't run this yet.

## Rationale and alternatives

- **The driver's log as edge-only records** (issue and return events that order other lines
  and are never steps), as Knossos and Porcupine check. RFD0008 has no edge-only line, and
  an unnamed one matches a step or a stutter. Lanes need none: each lane line is the step,
  and the edges are clocks.
- **The client's operations as model actions** (`invoke`, `respond`), joined to node logs by
  ids. Fits Slice 3 unchanged, but makes every spec model its test client.
- **Total order only.** Sound and RFD0008's easy case; it is `k = 1`, and it can't test two
  inputs in flight.
- **A per-action ack declaration** (`applied` or `accepted`), from the earlier research.
  Driver contract v2 settles it: `Took` means applied.
- **Inconclusive as a trace verdict for a missed goal.** The engine already has one where it
  can decide (strict, exit 18). Whether a case's last input got its expected outcome is the case's intent, so the
  harness decides it from engine facts, never from a snapshot.
- **Edges or seeds in the case file.** A case is the model's witness and stays valid while
  the model does; what overlapped is in the run record. A stored order goes stale silently.
- **Timestamps.** Specular's intervals come from one machine's counter [SP]; the driver's
  counters give the same order within one process and claim nothing across processes.
- **Barriers every `n` inputs.** Would narrow the search mid-run, but a barrier is only a
  unique cut if every later lane line comes after it, which needs a barrier entry in every
  lane's clock. One barrier at the end needs none.

## Prior art

- Herlihy and Wing's linearizability: an operation that returned before another was
  invoked precedes it [HW]. Jepsen's and Elle's real-time and process orders are the same
  edge; Elle proves its inferred dependency edges sound, not these [EL].
- Knossos and Porcupine check histories of overlapping client intervals against a model;
  Lowe's checker is linear in the history and exponential in threads [L17].
- Specular's lock-free traces [SP], above.
- CCF: a deterministic driver that serialized execution, and a note that vector clocks
  would have given the order but needed a message-format change [CCF].
- PropEr and quickcheck-state-machine's parallel tests: a sequential prefix, then parallel
  branches checked against every interleaving [PR].
- TTCN-3 and TGV's inconclusive verdict, and Osmocom's report that runners show it as a
  pass [OS].

## Unresolved questions

### Settled in drafting (Dec 2026; for Josh to confirm on review)

1. **Acknowledgements:** no per-action declaration; `Took` means applied (driver contract
   v2), and a system that can't show its effect isn't driven concurrently.
2. **Case files:** unchanged. Run records hold lanes, seeds and outcomes; cases keep their
   own ids (plan owner, Dec 6).
3. **Ownership** (`environment`, `driven`): out of this RFD; see Future possibilities.
4. **Barriers:** one, after every lane, as a stutter-only line; last inputs after it, refused
   ones first.
5. **The step's result:** a second generated trait, `Lanes`, not a field on `Applied::Took`,
   so existing drivers don't change. It returns `Shown`, not `Observation`, so a step can say
   one key of a map (found building the testbed's driver).
6. **The stutter line:** a `stutter: true` key, not a new line kind.
7. **`k = 1` first,** and missed is never green.
8. **Edge soundness** (was open question 1): the bank-store experiment found no wrong edge
   from a driver that keeps the rules, no failed correct run, every seeded bug only at
   `k > 1`, and every failure under a driver bug traced to a wrong edge (Evidence).

### Open

1. **What lanes give.** The bank store's seven generated cases overlapped only deposits:
   they caught lost update in 97 of 100 runs at `k = 2`, and never overdraft or torn
   transfer, which random inputs over the same lanes caught. Cases aim at guards, not at
   overlaps. Proposal: lanes give RFD0016's random walks as well as cases, and the walks'
   share of bugs found decides whether cases go in lanes at all. Needs a second system
   (raft-rs) before it is settled.
2. **Lane assignment and the aim metric.** As expected was 55% at `k = 2` and also 55% with
   one lane giving every case to one store (`1 shared`): the misses came from sharing a
   store (deposits fill accounts to `CAP`), not from overlap. The stop rule's 50% therefore
   measured the suite, not lanes; the rule should compare `k > 1` with `1 shared`. One case
   per lane stays; a fresh instance per case would remove overlap altogether.
3. **The goal's predicate over F,** for "as expected" to mean "reached", and for write cases
   at `k > 1`. Waits for a measured case that a `k > 1` run misses only for want of it.
4. **Reruns of missed cases:** whether, and how many, from the measured miss rates.

## Evidence

The bank-store experiment (Rollout 1) is conformance-testbed's `crates/drivers/bank`
(`README.md`, `results/`), run on the prototype branch. The store has a lock per account
and takes a ticket from one global counter at each operation's linearization point: the
true order, which no log or verdict reads. Lanes follow "Lanes and their clocks"; each
operation holds its locks 0-300 µs and returns 0-300 µs after letting go, and a bug's
window is 300 µs. Two workloads: the seven `--cover guards` cases of `specs/bank`'s
`two_accounts` on one store, and 12 random inputs split over the lanes. 100 seeds; seeds
fix dealing and delays, not the OS schedule.

| Claim | Result |
|---|---|
| Every lane edge is in the true order | 5,802 edges from the correct driver, 0 wrong |
| A correct run passes | 0 of 400 correct-store runs at `k > 1` failed; no buggy-store run failed unless its bug showed |
| Seeded bugs need `k > 1` | none showed at `k = 1` (per case, shared, or random) |
| ... and are caught there | lost update: every run it showed in (cases 97/100 at `k = 2`, 100/100 at `k = 4`; random 57 and 71 runs at `k = 2`, `4`); overdraft: every run it showed in (random 11 and 28); torn transfer: 25 of 62 and 30 of 63, where "showed" also counts a step that touched an account mid-transfer harmlessly |
| Driver bugs fail through wrong edges | every failure under `late_clock` or `early_count` had a wrong edge; case runs: 35 of 35 with one failed; random: 57 of 97 (the rest only between steps that commute) |
| Aim | as expected 100% at `k = 1` per case, 55% `1 shared`, 55% `k = 2`, 57% `k = 4`; 0 inconclusive (every field observed, no hidden actions) |
| Cost | about 6 ms per `spock trace`; at most 7 candidate (state, cut) pairs |

The stop rule holds: 55% is at least half, and every seeded bug was caught only at `k > 1`.
Its first half proved the weaker test (open question 2). Building it found one engine bug and
one design gap: a lane that took nothing blocked every refusal after the barrier (fixed:
first lines count as before), and `Observation` couldn't say one map key (`Shown`).

What it doesn't show: a system with its own threads beyond locks, hidden steps, wide cuts,
or lanes in more than one process. raft-rs is the next target for those.

## Rollout

Prototyped on spock branch `claude/rfd0019-prototype`: the stutter-only line (a `stutter`
flag on `Event` with the parse-time checks; the `Step | Any | Stutter` enum is for the
merge), `--strict` under `--log` after every other log, and `spock types --lanes`. The
worked example (`rfd0019-example/`) runs on today's `spock trace --log`, and the prototype's
tests (`crates/spock/tests/rfd0019.rs`) turn its `absorb` run into one that must fail. The
order:

1. **The edge-soundness experiment** (done, Evidence), on a new conformance-testbed crate: the bank store of
   the example, in Rust, with a lock per account and threads, at `k ∈ {1, 2, 4}`.
   - Ground truth: a debug-only global sequence number taken while an operation holds its
     locks, at its linearization point.
   - Seeded bugs that need two inputs in flight: a deposit that reads and writes without
     the lock (lost update), a transfer that checks the balance before taking the lock
     (overdraft), a transfer that takes one account's lock at a time with a concurrent read
     between (torn total).
   - Driver bugs: a clock read after issue, and a `Took` returned before an applier thread
     applies, each run under a schedule that forces the overlap.
   - Report: every lane edge in the true order (100%, or the design is wrong); correct runs
     pass; seeded bugs caught at `k > 1` and not at `k = 1`; driver bugs caught; outcome
     rates per case; `spock trace` time and widest cut.
   - Stop rule, set before the run: if fewer than half of the cases come out `as_expected`
     at `k = 2`, or no seeded bug is caught only at `k > 1`, lanes as specified test too
     little, and lane assignment (open question 2) is redesigned before anything is built.
     Every case shares one instance from one `init`, so prefixes interfere throughout, not
     only at shared inputs.

   The Paxos testbed is the wrong first target: its implementation is sans-IO and single
   threaded, so no bug there needs two inputs in flight, and lanes over it would only
   serialize behind one lock. raft-rs (a contract-v2 driver over `RawNode`, in progress) is
   the second target once its driver exists, with a threaded transport around it, as the
   first real system.
2. **The two `spock trace` changes** (prototyped): the stutter-only line and `--strict`
   after the barrier, the example's `absorb` run a test that must fail, and the `probe`
   run's two verdicts the same under `--log` as in one trace. Before merge: the `Event`
   enum, and the RFD0008 and `docs/exit-codes.md` text.
3. **`spock types --lanes`** (prototyped): Rust and TypeScript, with `Shown`; the
   `redteam/codegen` corpus compiles it for every model (205 Rust modules, 410 TypeScript
   files).
4. **raft-rs with lanes,** for open question 1, once its contract-v2 driver exists.

## Future possibilities

- **Steps a rig doesn't drive.** A rig over a real network gives client inputs and only
  waits for deliveries. That needs the model to say which actions each rig drives (the
  research proposed `environment` and `driven` model settings, by RFD0008's reason for
  `hidden`) and lanes joined to the system's own logs without counting a step twice. It
  reopens RFD0016's non-goal of blame between environment and system, so it is its own RFD.
- **Shrinking a concurrent failure** into a sequential case. RFD0018 reads no logs today.
- **Choosing orders.** Hold some lanes to make a chosen overlap likely, as PCT's priority
  changes do, with the seed in the run record.

## References

- [HW] M. Herlihy, J. Wing. Linearizability: A Correctness Condition for Concurrent
  Objects. TOPLAS 12(3), 1990.
- [EL] P. Alvaro, K. Kingsbury. Elle: Inferring Isolation Anomalies from Experimental
  Observations. VLDB 2020, arXiv:2003.10554.
- [L17] G. Lowe. Testing for Linearizability. Concurrency and Computation 29(4), 2017.
- [CCF] H. Howard et al. Smart Casual Verification of the Confidential Consortium
  Framework. NSDI 2025, arXiv:2406.17455.
- [SP] Specular (formerly Specula), github.com/specular-org/Specular, v1.6.0, and its
  harness-generation skill; arXiv:2607.25333.
- [PR] PropEr `proper_statem`; quickcheck-state-machine, `Test.StateMachine.Parallel`.
- [OS] osmo-ttcn3-hacks, gerrit-log, March 2018: inconclusive shown as passed in JUnit XML.
- Research notes: "Concurrent drivers for generated tests" and "Open questions for
  concurrent drivers" (project research reports, Dec 2026), which this RFD revises for case
  files and driver contract v2.
