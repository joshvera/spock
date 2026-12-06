# F0004 - Driving concurrent systems from case files

- Feature Name: `concurrent_drivers`
- Status: Draft
- Number: F0004 (fork-only; drafted as RFD0019)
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
(`f0004-example/`) use today's `spock trace --log`, unchanged. All three are prototyped on
branch `claude/rfd0019-prototype`. On a threaded store no correct run failed, lanes caught a
lost update that one input at a time can't, held contract tests caught each broken driver
rule in every run, and the balance-dependent guard cases mostly missed their aim (Evidence).
That last result sends lane assignment back (open question 2): if guard cases stay at
`k = 1`, pieces 2 and 3 above are dropped and lanes carry random walks instead.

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

- Run several cases (or, depending on open question 2, random walks) with up to `k` inputs
  in flight, and check the run with `spock trace`:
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

`f0004-example/bank.spock` is a store of two balances, each operation one atomic step:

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

**Contract tests.** Spock can't see a broken rule: on the bank store a driver that read its
clock late or counted early failed only 7-10% of unforced case runs at `k > 1`, and 12-17% of random ones (Evidence).
So each rig ships two hand-written held tests for each kind of step that writes, beside
the generated `Lanes` trait, which generates none: lane 1 gives that step and lane 2 a
step that reads what it wrote.

- *Return before effect* (counts early, acks before applying): lane 2 starts once lane 1's
  count says it returned, and lane 1's input reaches the system only after lane 2's step
  took effect.
- *Clock read late:* lane 2 starts once lane 1's step took effect, and lane 1's step
  returns only after lane 2 returns.

Each needs hooks the rig owns: a point to hold an input before the system gets it, a point
to hold a return, and a way to see that a step took effect (the bank store's operation
count). A hold waits with a time limit, since a driver that keeps the rules can never
satisfy some of them; a hold it can always meet waits several times longer than one it can't, so it never times out behind one, and the test records which holds were met. A test passes only if
the run passes and every hold a correct driver can meet was met: all of them in *clock read
late*, all but lane 2's wait in *return before effect*. Otherwise it is an error, not a
pass, since a loaded machine can time a hold out. A rig that can't offer the hooks can't
show it keeps the rules, and runs at `k = 1` only.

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
tests and never replaced (RFD0016). A run writes `run.json` beside its logs; `f0004-example/taken/` has one, with the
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
- **The rules are a driver's to keep.** A count raised early, or a clock read late, makes a
  wrong edge that nothing in Spock can see. Usually the run still passes, since the wrong
  edge joins steps that commute or didn't overlap; sometimes a correct run fails. A `Took`
  before the effect usually fails, without a wrong edge, when a later step sees the effect
  missing. Only the contract tests catch all three reliably.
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
4. **Barriers** (if open question 2 picks (b); under (a) only the barrier line remains):
   one, after every lane, as a stutter-only line; last inputs after it, refused
   ones first.
5. **The step's result:** a second generated trait, `Lanes`, not a field on `Applied::Took`,
   so existing drivers don't change. It returns `Shown`, not `Observation`, so a step can say
   one key of a map (found building the testbed's driver).
6. **The stutter line:** a `stutter: true` key, not a new line kind.
7. **`k = 1` first** (RFD0016's per-step replay, Evidence), and missed is never green (the
   latter only if open question 2 keeps last inputs in lanes).
8. **The clock rules hold in practice** (was open question 1, in part): on the bank store no
   correct run failed and each broken rule failed its contract test in every run
   (Evidence). That a driver keeps the contract stays its own claim, which only its
   contract tests check.

### Open

1. **What lanes give.** The bank store's generated cases overlapped only deposits: they
   caught lost update and never showed overdraft or torn transfer, which random inputs over
   the same lanes caught. Cases aim at guards, not at overlaps. Proposal: lanes give
   RFD0016's random walks, specified as lanes (a refusal continues the walk, unjudged), and
   guard cases stay at `k = 1`.
2. **Lane assignment.** On one shared store the balance-dependent guard cases fall to 0-4%
   as expected at `k = 4`, and to 0-42% already at `1 shared`: a guard case's aim needs the
   state its prefix built, which other cases' inputs change. Options: (a) guard cases at
   `k = 1` only, with walks in lanes; (b) cases whose footprints (F0002's read and write
   sets) are disjoint run together, so each keeps its state; (c) a store per case, which
   leaves nothing to overlap and is rejected.

   What survives each: lanes, clocks, the stutter-only barrier, `Shown`, the run record
   and the contract tests survive (a) and (b). `--strict` under `--log`, the last inputs
   after the barrier and the Aim table judge last inputs, and walks have none, so they
   survive only (b); under (a) they are dropped, as `--goal` was for want of a consumer.

   **The next stop rule,** set before the redesign's run and raft-rs. (b) needs a suite
   with at least two balance-dependent guard cases whose footprints are disjoint; the bank
   store's seven all touch A, so it is `three_accounts` with cases generated per account,
   or raft-rs. Cases with an empty prefix aim at the initial state, which only `k = 1`
   keeps, and are left out. Each remaining guard case must be as expected in at least 80%
   of runs at `k = 2` and no more than 5 points below its own `1 shared` rate, or (b) is
   dropped for (a). (a) is already met on the bank store (random inputs at `k = 2` caught
   lost update, which no `k = 1` run did), so its test is raft-rs: walks in lanes must find
   at least one of three seeded concurrency bugs, chosen and written down before the run,
   that walks and cases at `k = 1` don't, or lanes stop at the bank store.
3. **The goal's predicate over F,** for "as expected" to mean "reached", and for write cases
   at `k > 1`. Waits for a measured case that a `k > 1` run misses only for want of it.
4. **Reruns of missed cases:** whether, and how many, from the measured miss rates.

## Evidence

The bank-store experiment (Rollout 1) is conformance-testbed's `crates/drivers/bank`
(`README.md`, `results/`), run on the prototype branch at 100 seeds. The store has a lock
per account and takes a ticket from one global counter when each operation takes effect
(the torn transfer has no linearization point; its ticket is at the credit). The tickets
are the true order, which no log or verdict reads. Lanes follow "Lanes and their clocks";
operations hold their locks 0-300 µs and return 0-300 µs after letting go, and a bug's
window is 300 µs. Seeds fix dealing and delays, not the OS schedule. Workloads:

- `cases`: the seven `--cover guards` cases of `specs/bank`'s `two_accounts`, last inputs
  after the barrier, at `1 replay` (RFD0016's replay: each case alone, one trace, observed
  after every input, `--strict --require-all-fields`), `1 fresh` (each case alone through
  the lane code, observed only at the barrier), `1 shared` (one lane, every case, one
  store), `k = 2` and `k = 4`;
- `random`: 12 random inputs split over the lanes. It goes on after a refusal and has no
  barrier probes, so it is not this RFD's design; it stands in for random walks;
- `held_return` and `held_apply`: the two contract tests of "Contract tests" (*return
  before effect*, *clock read late*), on a deposit and an audit. Transfer, the other
  writing step, is not held.

Driver bugs: `late_clock` (clock read after the return), `early_count` (own count raised
before the return), and `ack_before_apply` (deposits handed to an applier thread that
applies later, `Took` returned at once and showing nothing), with `applier_waits`, the same
applier with the step waiting, as its control.

| Claim | Result |
|---|---|
| A driver that keeps the contract makes no wrong edge | 7,058 edges, 0 wrong. True by construction here: every ticket is taken before its step returns. It checks the lane code, not the contract |
| A correct run passes | 0 of 1,200 runs at `k > 1` with a correct store and a contract-keeping driver failed; no buggy-store run failed unless its bug showed |
| Seeded bugs need `k > 1` | none showed at `k = 1` |
| Cases catch them | lost update in every run it showed in (97/100 at `k = 2`, 100/100 at `k = 4`); overdraft and torn transfer never showed: the cases' one taken transfer never overlaps another transfer or an audit |
| Random inputs catch them | lost update (57 and 74 runs at `k = 2`, `4`) and overdraft (9, 29) in every run each showed in; torn transfer 19 of 60 and 22 of 65, where "showed" also counts steps an order may explain (not classified) |
| The contract tests catch a broken rule | `early_count` and `ack_before_apply` fail *return before effect* 100/100, `late_clock` fails *clock read late* 100/100, every hold met and each with a wrong edge; the controls pass 400/400 with every hold they can meet met (0 errors). A hold a correct driver can always meet waits five times as long as one it can't, so the first never times out behind the second |
| Without them, a broken count or clock mostly passes | at `k > 1`, `early_count` failed 14 of 200 case runs and 33 of 200 random runs, `late_clock` 20 and 24, every failure with a wrong edge; 33 random runs with a wrong edge only between commuting steps passed |
| A `Took` before the effect mostly fails anyway | `ack_before_apply` failed 200 of 200 case runs and 138 of 200 random runs at `k > 1`; 92 of those 338 failures (58 case, 34 random) had no wrong edge: a later step saw the deposit missing, and 100 of 100 at `1 shared` |
| `k = 1` first catches what it can | `ack_before_apply` passed all 700 `1 fresh` runs and failed 500 of 700 `1 replay` runs, every case with a deposit; the applier was held until the step's state was read, so the catch doesn't rest on timing |
| Cost | about 6 ms per `spock trace`; at most 6 candidate (state, cut) pairs |

Aim, correct store and driver, as expected out of 100 runs:

| Case | Last input | 1 fresh | 1 shared | k = 2 | k = 4 |
|---|---|---|---|---|---|
| `3a66fffcb7ad` | `audit()` taken | 100 | 100 | 100 | 100 |
| `3d7a9302dffb` | `deposit(A, 1)` taken | 100 | 100 | 100 | 100 |
| `5692ef8c2d28` | `transfer(A, B, 1)` taken | 100 | 54 | 67 | 96 |
| `7561ccb56ef4` | `transfer(A, A, 1)` refused | 100 | 48 | 67 | 95 |
| `6003b282d603` | `transfer(B, A, 2)` refused | 100 | 42 | 29 | 3 |
| `fb8282bbdd51` | `deposit(A, 2)` refused | 100 | 40 | 23 | 4 |
| `d569ec77c43a` | `transfer(A, B, 1)` refused | 100 | 0 | 0 | 0 |

Over all cases that is 55% at `1 shared` and at `k = 2`, 57% at `k = 4`; 0 inconclusive
(every field observed, no hidden actions). The aggregate hides the split. `audit()` and
`deposit(A, 1)` are as expected at every `k`, and `transfer(A, A, 1)` is refused in every
state, so none of the three tests anything balance-dependent once reached. The three
balance-dependent guard cases fall to 0-4% at `k = 4`; `d569ec77c43a` has an empty prefix
and needs A = 0, so no shared store can aim it.

**The stop rule.** It passed on its letter: 55% is at least half, and lost update, the one
seeded bug the cases showed, was caught only at `k > 1`. On its intent it fails. Two
cases are as expected at any `k`, so the 50% bar had a floor near 2/7, and the guard cases
a suite runs lanes for are the ones that miss. The rule says lane assignment is redesigned
before anything is built; three pieces were prototyped to run this experiment, and each
merges only behind the open question it depends on (Rollout).

**What it found in the design.** A lane that took nothing blocked every refusal after the
barrier (fixed: first lines count as before); `Observation` couldn't say one map key
(`Shown`); and a sequential run through lanes, observed only at the barrier, misses an
ack-before-apply driver that RFD0016's per-step replay catches, so `k = 1` first means that
replay.

What it doesn't show: a system with threads of its own beyond locks, hidden steps, wide
cuts, or lanes in more than one process. raft-rs is the next target for those.

## Rollout

Prototyped on spock branch `claude/rfd0019-prototype`: the stutter-only line (a `stutter`
flag on `Event` with the parse-time checks; the `Step | Any | Stutter` enum is for the
merge), `--strict` under `--log` after every other log, and `spock types --lanes`. The
worked example (`f0004-example/`) runs on today's `spock trace --log`, and the prototype's
tests (`crates/spock/tests/rfd0019.rs`) turn its `absorb` run into one that must fail. The
order:

1. **The edge-soundness experiment** (done, Evidence; its stop rule sends open questions 1
   and 2 back, and gates 2 and 3 below), on a new conformance-testbed crate: the bank store of
   the example, in Rust, with a lock per account and threads, at `k ∈ {1, 2, 4}`.
   - Ground truth: a debug-only global sequence number taken while an operation holds its
     locks, when it takes effect (the torn transfer has no linearization point; its ticket
     is at the credit).
   - Seeded bugs that need two inputs in flight: a deposit that reads and writes without
     the lock (lost update), a transfer that checks the balance before taking the lock
     (overdraft), a transfer that takes one account's lock at a time with a concurrent read
     between (torn total).
   - Driver bugs: a clock read after issue, a count raised before the return, and a `Took`
     returned before an applier thread applies, each run under a schedule that forces the
     overlap, and with a contract-keeping control.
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
   run's two verdicts the same under `--log` as in one trace. The stutter-only line merges
   once open question 1 is answered, with the `Event` enum. `--strict` after the barrier
   merges only if open question 2 picks (b), with the RFD0008 and `docs/exit-codes.md`
   text.
3. **`spock types --lanes`** (prototyped; merges once open question 1 is answered, since
   walks in lanes need it too): Rust and TypeScript, with `Shown`; the
   `redteam/codegen` corpus compiles it for every model (205 Rust modules, 410 TypeScript
   files).
4. **raft-rs with lanes,** for open question 1, once its contract-v2 driver exists.

## Future possibilities

- **Steps a rig doesn't drive.** A rig over a real network gives client inputs and only
  waits for deliveries. That needs the model to say which actions each rig drives (the
  research proposed `environment` and `driven` model settings, by RFD0008's reason for
  `hidden`) and lanes joined to the system's own logs without counting a step twice. It
  reopens RFD0016's non-goal of blame between environment and system, so it is its own RFD.
- **Shrinking a concurrent failure** into a sequential case. F0003 reads no logs today.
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
