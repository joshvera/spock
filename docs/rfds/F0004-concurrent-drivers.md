# F0004 - Driving concurrent systems with random walks in lanes

- Feature Name: `concurrent_drivers`
- Status: Accepted (Josh, 2026-12-06): walks in lanes plus barrier probes, guard cases
  at `k = 1`
- Number: F0004 (fork-only; drafted as RFD0019)
- Author: Josh Vera (drafted with Claude; the soundness arguments below are reasoning, not
  published results, except where cited; the experiment in Evidence was built and run by
  Claude)
- Start Date: 2026-12-06
- Builds on: [RFD0008](RFD0008-trace-validation.md) (`--strict`, several logs),
  [F0001](F0001-fork-extensions.md) (case files, probes, driver contract v2)
- Followed by: [F0006](F0006-keyed-case-lanes.md), guard cases in lanes on separate keys
  (explored; a complement to walks, feature RFD warranted)

## Summary

F0001 replays a case's inputs one at a time: a step method returns `Took` once its
effects show in `observe`, the test reads the state, and the run is one total order. That
works when the driver holds all of a system's nondeterminism, as a sans-IO Paxos does. It
stops working when the system has its own threads: one input at a time can't find a bug
that needs two in flight, and a state read after step *a* may already include step *b*.

This RFD lets a driver keep several inputs in flight without making `spock trace` guess an
order. The driver runs `k` *lanes*, each a seeded random walk over the model's inputs. Each
lane gives its inputs one at a time and writes its own log, and before it issues an input
it records how many inputs each lane has seen return. Those counts are a vector clock,
which RFD0008's Slice 3 already reads. An input that returned before another was issued
took its step first; nothing else is ordered, and `spock trace` searches every order the
counts allow.

Three pieces, none of which changes what a model means:

1. **Lanes.** A lane's log is a Slice 3 log: one line per input the system took, in the
   lane's order, with a `clock` that is the driver's own record of which inputs had
   returned. It is Herlihy and Wing's interval order, `a` before `b` when `a` returned
   before `b` was issued, counted by the driver instead of read from a clock.
2. **One barrier, then probes alone.** When every lane has finished, the driver reads the
   whole state once, on a line that matches only a stutter, and then gives every input of
   the model once, one at a time, in a seeded order: F0001's probes, at the one point of a
   concurrent run where the state is a single set. `spock trace --strict` judges each
   refusal there.
3. **Guard cases stay at `k = 1`.** The generated cases run as F0001 replays them, one per
   fresh instance, observed after every input. Lanes don't carry them: a guard case aims at
   a state its prefix builds, and other lanes change that state (Evidence).

Case files, goal ids, verdicts and exit codes stay as they are. The RFD adds two things to
`spock trace` (a stutter-only line, and `--strict` under `--log` after the barrier), a
generated `Lanes` trait, and a run record the harness writes. The worked example's runs
(`f0004-example/`) use today's `spock trace --log`, unchanged. The first three are prototyped on
branch `claude/rfd0019-prototype`; the run record's schema is not. On a threaded bank store no correct run failed in 1,600;
walks in lanes caught each of the three seeded state bugs, none of which showed in any
one-lane run (torn transfer in 35-49% of the runs where it showed, by `k`); barrier probes
caught a bug that mostly shows as wrong refusals (14 runs of 123 where it showed, 12 of
them by a strict refusal verdict, against 1 of 122 without them); and held contract tests on a deposit caught each broken driver rule
in every run.

### Terms

- A *lane* is one sequence of inputs the driver gives one at a time. `k` lanes give at most
  `k` inputs in flight.
- An input is *in flight* between its *issue* (the driver hands it to the system) and its
  *return* (the step method returns).
- A *walk* is a lane's inputs: drawn from `Action::all()` with a seeded generator, given
  whatever the system returns.
- The *barrier* is the point after every lane has finished, where no input is in flight
  and the driver has read the state.
- A *barrier probe* is one input given after the barrier, alone, through `Driver`.

F0001's terms carry over: *taken*, *refused*, *probe*, *strict*, *drivable*.

## Motivation

F0001's tests pass for the Paxos and Raft testbeds, whose implementations are sans-IO: the
driver delivers every message and calls every timer, so it owns one total order, and
RFD0008's easy case applies. A store with a lock per key, a replicated log with its own
threads, or a runtime that interleaves handlers at every `await` is not like that. Driving
one input at a time tests only the orders a serialized client produces, and Lowe found that
a global lock in the test harness "masked the lack of synchronization in the datatype"
[L17].

Three facts on the trunk make concurrency cheap to add now:

- **The driver contract says when a step happened.** `Took` means the step's effects show
  in `observe` when the method returns (F0001, Drivers), so a step that returned took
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

- Run random walks with up to `k` inputs in flight, and check the run with `spock trace`:
  accepted iff some behavior of the model matches some order the driver's records allow,
  given the driver keeps the rules below.
- Judge refusals where a concurrent run can: after the barrier, against every state the run
  could be in.
- No timestamps, no inferred order, no order a driver claims but didn't wait for.
- Keep case files, goal ids and the driver contract as they are.
- Keep F0001's sequential replay as it is. In this RFD, `k = 1` *means* that replay: one
  case per fresh instance, one trace, with its gates (`--require-all-fields --max-stutters
  0`), and no lanes or barrier. Lanes start at `k = 2`.

## Non-goals

- Generated cases in lanes. Their aim doesn't survive a shared store (Evidence); F0006
  explores whether running them on separate keys brings it back.
- Exploring schedules. Lanes and `k` decide what may overlap; which order the system then
  takes is the system's.
- Steps the driver doesn't give. Every non-hidden step is driven, as in F0001. Rigs that
  only wait for some steps (a real network's deliveries) are future work.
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

After the barrier the harness probes. It gives each of the model's inputs once, alone,
through `Driver`, in an order drawn from the run's seed. A taken probe is a step with the
full observed state after it; the example's `taken` run adds two and matches "in the order
a:2 b:2 a:3 last:2 last:3 last:4". A refused probe is a refused line, and with this RFD's
second change `spock trace --strict --log ...` judges it over F, the states at the cut
where every lane is done: passed if the input is enabled in none of F, a failure if in all,
inconclusive if in some. The example's `probe` run is the same check on the order `spock
trace` found, written as one trace, which trunk's `--strict` takes today: refusing
`transfer(B, A, 2)` passes (B holds 1), and refusing `deposit(A, 1)` fails, exit 14,
"enabled in 1 of 1 state the run could be in: no behavior refuses it".

Why probe at all: a walk's refusals in flight can't be judged (below), so without probes a
concurrent run never judges a refusal, and a bug that only refuses what it should take, or
takes what it should refuse without a visible state change, goes unseen. The bank store's
`leaked_hold` is one: its reservations race and mostly change only which transfers are
refused.

## Reference-level explanation

### Lanes and their clocks

A run has lanes `1..k` and one driver process. The driver keeps one counter per lane,
`returned[l]`, the number of lane `l`'s inputs whose step method has returned (with any
result), read and written under one lock. A lane, for each input of its walk:

1. reads `returned` for every lane, under the lock;
2. issues the input and waits for the step method to return;
3. increments `returned[l]` under the lock and, if the system took the step, writes its
   line: `action`, `args`, the `state` fields the step's own result shows, and `clock`
   holding the counts read in step 1 for the other lanes and its own entry, the new
   `returned[l]`.

A refused or unsupported input writes no line, since neither is a step; the run record
keeps it, and the walk goes on. A lane's log starts with an empty first line,
`{"state": {}}`: what it saw of the initial state is nothing.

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

The verdicts need one more rule, about what the lines say rather than how they are
ordered:

- **`Shown` from inside the step.** What a lane line says is produced inside the step's
  atomic section ("What a lane line says"). A value read after the return may include
  another lane's step, and fails a correct run or passes a wrong one. No contract test
  checks this rule; a rig's review does.

**Which errors are safe.** A clock read *earlier* than step 1, or a counter incremented
*later* than step 3, counts fewer returns and drops edges: the check gets weaker, never
wrong. A clock read *after* the issue, or a counter incremented *before* the return, can
count a return that came after the issue, which adds an edge the run didn't follow, and a
correct run fails (the example's `late` run) [CCF §6.5]. A wrong edge shows only on the
schedules where the two inputs overlapped, so the contract tests that check it hold one
input at a point inside the system until the other returns.

**Contract tests.** Spock can't see a broken rule: on the bank store a driver that read its
clock late or counted early failed 0-26% of unforced walk runs, by `k` (Evidence).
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
satisfy some of them; a hold it can always meet waits several times longer than one it
can't, so it never times out behind one, and the test records which holds were met. A test
passes only if the run passes and every hold a correct driver can meet was met: all of them
in *clock read late*, all but lane 2's wait in *return before effect*. Otherwise it is an
error, not a pass, since a loaded machine can time a hold out. A rig that can't offer the
hooks can't show it keeps the rules, and runs at `k = 1` only.

**What a pass means.** With `k = 1` the lane's order is the run's, and a pass says the run
that happened is a behavior of the model. With `k > 1` a pass says some order the driver's
records allow is a behavior. A bug that shows only in the order the system actually took,
when another order the records allow is fine, passes. That is like linearizability against
the model [HW], and weaker, since refusals in flight are dropped rather than ordered. A
failure says no allowed order matches; it rests on the driver keeping the rules above.

### What a lane line says

A line with only `action` and `args` leaves the most states open, and open states are what
Slice 3's search pays for. A lane line says what the step's own result shows: the balance a
deposit wrote, the value a read returned, the id a create assigned. It must not say
anything read after the step, which another lane may already have changed. That is
RFD0008's rule that a concurrent system records a step while it holds what makes the step
atomic, applied to the driver: a step's result is produced inside the step, a later
`observe` is not.

### Walks

Each lane's walk is `n` inputs drawn uniformly from `Action::all()` by a generator seeded
from the run's seed and the lane's index, the same draw F0001's random walks make, split
over lanes. A walk doesn't stop at a refusal or an unsupported input: it gives the next
input. The harness keeps the walk's inputs and what each returned in the run record, so a
failing run's inputs can be given again (not its order, which the system chose).

**Refusals in flight are unjudged.** A walk input refused while other lanes run has no single
F, and the harness can't check that the refusal changed nothing, since other lanes are
changing the state. It writes no line, and the run record lists it as unjudged. Probes
after the barrier are where refusals are judged.

### The `Lanes` trait

The generated `Driver` returns `Applied` from a step and gives state only through
`observe`, with `&mut self`. Lanes call steps at once and need each step's result, so
`spock types --lanes` adds a second trait. A rig implements all of both: `Lanes` for walk
inputs, which lanes give at once, and `Driver` for `init`, the barrier's `observe`,
`close`, and the probes, which run after the barrier through `Driver`'s step methods, each
followed by `observe`, as in F0001:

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

`DriverError` aborts the run in both, as in F0001.

### The barrier and the probes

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
3. the probes: every input of `Action::all()` once, in an order drawn from the run's seed,
   each given alone through `Driver` and followed by `observe`. A taken probe is a named
   step with the full observed state. A refused one is a refused line, then a stutter-only
   line with the state observed after it, so a refusal that changed something fails
   (F0001: a refused input must change nothing). An unsupported one writes nothing and is
   counted.

A taken probe moves the state, so the probes after it are judged in another state. That is
why the order is drawn from the seed: a fixed order probes the same inputs in the same
states every run. On the bank store a fixed order gave the deposits first, filled both
accounts, and caught nothing (Evidence).

F0001 probes every input at each state a sequential run reaches, cloning or replaying the
driver to get back there. A concurrent run can't be replayed to the barrier, since its order
was the system's, so the probes run in sequence from the barrier. Probing every input at
the barrier's own state needs a rig that can snapshot and restore; Future possibilities.

**Hidden steps.** As before any line, hidden steps may come before the barrier line and
before each line after it: F at each line is closed under hidden steps (RFD0008), and the
stutter itself changes nothing. So under hidden actions a refused probe's stutter line may
follow hidden steps, and "changed nothing" means only that the observed state is one hidden
steps reach. The bank store has no hidden actions, so this path is specified but untested,
and no probe in Evidence was inconclusive.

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

The check stops at the first failed refusal, as at a line no behavior matches. The harness
passes `--max-inconclusive` equal to the number of refused probes, so inconclusive ones are
counted, not stopping, and reads each probe's verdict from `strict` by its line.

**Inconclusive probes.** A refused probe is inconclusive when the input is enabled in some
states of F and not others: the run left more than one state open. The barrier line holds
the full observed state, so without hidden actions F is one state after the barrier, and a
probe is never inconclusive; with hidden actions, the closure may leave several. A runner
reports the count per run beside the verdict; a suite whose probes are mostly inconclusive
judges few refusals, which is a reason to observe more, not a failure.

### Guard cases at `k = 1`

The generated cases run as F0001 runs them: each alone, on a fresh instance, through
`Driver`, observed after every input, one trace with `--strict --require-all-fields
--max-stutters 0`. Nothing about them changes. A suite runs them before any lane run on the
same build, so a bug a sequential run can show is reported as a sequential failure, which
is easier to read and to shrink (F0003), before a lane run shows it among other inputs.

### Run records

Nothing about a concurrent run goes into a case file: cases are byte-compared regression
tests and never replaced (F0001). A run writes `run.json` beside its logs;
`f0004-example/taken/` has one, with the `trace.json` it points at (it shows two of the
probes; a full run probes every input):

```json
{"version": 1, "spec": "bank.spock", "model": "two_accounts", "k": 2, "seed": 1,
 "inputs": [
   {"lane": "a", "index": 0, "action": "deposit", "args": ["A", 2], "returned": "took", "line": 2},
   {"lane": "b", "index": 0, "action": "deposit", "args": ["A", 1], "returned": "took", "line": 2},
   {"lane": "a", "index": 1, "action": "transfer", "args": ["A", "B", 1], "returned": "took", "line": 3}],
 "probes": [
   {"action": "transfer", "args": ["B", "A", 1], "returned": "took", "line": 3},
   {"action": "deposit", "args": ["B", 1], "returned": "took", "line": 4}],
 "counts": {"unjudged": 0, "unsupported": 0, "probes": 2, "probe_budget": null,
            "passed": 0, "inconclusive": 0},
 "trace": {"exit": 0, "report": "trace.json"}}
```

| Field | Meaning |
|---|---|
| `version` | 1 |
| `spec`, `model` | what `spock trace` ran against |
| `k`, `seed` | lanes, and the seed that drew the walks and the probe order: a diagnostic, never an oracle |
| `inputs[]` | each walk input, in its lane's order: `lane`, `index` in the walk, `action`, `args`, `returned` (`took`, `refused`, `unsupported`), `line` in the lane's log when it wrote one, `unjudged: true` for a refusal |
| `probes[]` | each probe, in the order given: `action`, `args`, `returned`, `line` in `last` (for a refused probe, its refused line), and its `verdict` (`passed`, `inconclusive`, `failed`, or `unjudged` after a failure) from the report's `strict` entries |
| `counts` | walk inputs refused in flight (`unjudged`) and unsupported; probes given, and the budget if `Action::all()` was sampled (Open question 1, else `null`); refused probes passed and inconclusive |
| `trace` | `spock trace`'s exit code, and its `--json` report's path |

A run has no id beyond its record's path.

## Drawbacks

- **A concurrent pass is weaker than a sequential one.** It says some allowed order is a
  behavior, not that the order that happened is. Hence `k = 1` first, and kept.
- **The rules are a driver's to keep.** A count raised early, or a clock read late, makes a
  wrong edge that nothing in Spock can see. Usually the run still passes, since the wrong
  edge joins steps that commute or didn't overlap; sometimes a correct run fails. A `Took`
  before the effect usually fails, without a wrong edge, when a later step sees the effect
  missing. Only the contract tests catch all three reliably.
- **Walks aim at nothing.** A walk finds what its draws and the system's orders happen to
  reach; it carries no goal, so no coverage claim attaches to a lane run. Coverage stays
  with the `k = 1` cases.
- **Refusals are judged only after the barrier.** A bug whose wrong refusal happens only
  with another input in flight, and leaves no trace once all inputs return, is not seen.
  Barrier probes see a guard-only bug only after it has left a lasting mark (the bank
  store's leaked hold changes `pending`, which later refusals read).
- **No coverage gates.** `--log` refuses `--require-all-fields` and `--max-stutters`, which
  F0001's replays use, so a run with lanes can't ask that every field be seen. The `k = 1`
  runs keep them.
- **Breadth first only.** `--strict` refuses depth first, so a concurrent run pays breadth
  first's cost, which on wide cuts is seconds to minutes (Motivation).
- **Probes cost one input each.** `Action::all()` is finite but can be large (Open question 1).
- **Every step is driven.** A rig over a real network can't run this yet.
- **`Shown` is unchecked.** A step result read outside the step's atomic section makes lines
  that no contract test catches.

## Rationale and alternatives

- **Guard cases in lanes, with an aim outcome per case.** The previous draft dealt the
  generated cases to lanes, gave each case's last input after the barrier, and called a case
  whose last input didn't get its expected outcome *missed*. Measured on the bank store, the
  balance-dependent guard cases were as expected in 0-6% of runs at `k = 4`, and the cases
  overlapped only deposits, so they never showed two of the three seeded state bugs that
  walks caught (Evidence). Cases aim at guards, not at overlaps.
- **Cases grouped on separate keys** (first framed as F0002's footprints), so each keeps
  the state its prefix built. It removes exactly the conflicts the seeded bugs need, so it
  can catch only bugs where operations the model calls independent interfere in the
  implementation (a shared lock, a global counter). Whether that class is worth the
  machinery, or walks already catch it, is F0006's staged question.
- **Walks without probes.** Cheaper, and they caught every state bug as well (Evidence). But
  no refusal is ever judged in a lane run, and the guard-only bug was caught in 1 of 122
  runs where it showed, against 14 of 123 with probes.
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
- **Edges or seeds in the case file.** A case is the model's witness and stays valid while
  the model does; what overlapped is in the run record. A stored order goes stale silently.
- **Timestamps.** Specular's intervals come from one machine's counter [SP]; the driver's
  counters give the same order within one process and claim nothing across processes.
- **Barriers every `n` inputs,** with probes at each. Would judge refusals mid-run and
  narrow the search, but a barrier is only a unique cut if every later lane line comes
  after it, which needs a barrier entry in every lane's clock. One barrier at the end needs
  none. Worth measuring if probes at one barrier prove too late (Open question 2).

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
  random command branches checked against every interleaving [PR]. Walks in lanes are the
  same shape, with clocks narrowing the interleavings, and the barrier probes play the
  sequential suffix's role.

## Unresolved questions

### Settled (2026-12-06)

1. **What lanes give, and where guard cases run** (was open questions 1 and 2; Josh,
   2026-12-06): random walks in lanes, probes of every input after one barrier, guard cases
   at `k = 1` only. Cases in lanes on separate keys went to F0006, an exploration.
2. **Acknowledgements:** no per-action declaration; `Took` means applied (driver contract
   v2), and a system that can't show its effect isn't driven concurrently.
3. **Case files:** unchanged. Run records hold walks, seeds and probe verdicts.
4. **Ownership** (`environment`, `driven`, now `inputs`): out of this RFD; see [F0010](F0010-steps-a-rig-doesnt-drive.md) and [F0011](F0011-who-takes-a-step.md).
5. **The barrier:** one, after every lane, as a stutter-only line; probes after it, in a
   seeded order.
6. **The step's result:** a second generated trait, `Lanes`, not a field on `Applied::Took`,
   so existing drivers don't change. It returns `Shown`, not `Observation`, so a step can say
   one key of a map (found building the testbed's driver).
7. **The stutter line:** a `stutter: true` key, not a new line kind.
8. **`k = 1` first** means F0001's per-step replay, not one lane observed at the barrier: the
   latter missed an ack-before-apply driver the replay caught (Evidence).
9. **The clock rules hold in practice** (in part): on the bank store no correct run failed
   and each broken rule failed its contract test in every run, on the one writing step held,
   deposit (Evidence). That a driver keeps the contract stays its own claim, which only its
   contract tests check. The rule stands as written, every writing step held: the lane
   runner (Rollout 4) holds transfer too before it is a template.
10. **Dropped with cases in lanes:** the aim table, *missed* as an outcome, last inputs
   ordered refused-first, and the goal's predicate over F. None has a consumer under walks.

### Open

1. **How many probes.** The bank store has 13 inputs; a model with wide argument domains
   may have thousands, each a driver call and, if refused, two lines. Proposal: probe all
   up to a budget (default 256), else a seeded sample of that size, recorded in the run
   record. Decided by the raft-rs run's input count.
2. **Where probes catch.** At one barrier, a guard-only bug is caught only if it left a
   lasting mark (14 of 123 runs where the bank store's showed). Whether more barriers, or
   probes with one other lane still running (unjudged but state-checked), catch more is
   open; measure on raft-rs before adding either.
3. **The stop rule for raft-rs,** set before the run. Three seeded concurrency bugs,
   chosen and written down before the run, one of them guard-only. Lanes stay if walks at
   `k > 1` catch at least one in at least 10 of 200 seeds (100 at `k = 2` plus 100 at
   `k = 4`) that walks and cases at `k = 1` catch in none. Probes stay if, for at
   least one, walks with probes catch it in at least 10 more of 200 seeds (100 at `k = 2`
   plus 100 at `k = 4`) than the same walks without, in each of two reruns. The bar is set
   above the noise seen on the bank store, where the same walks with and without probes
   differed by up to 6 runs in 200 on bugs probes can't see (`late_clock`, 33 against 27); the bank store's `leaked_hold` gives
   +13. Otherwise that piece stops at the bank store.

## Evidence

The bank-store experiment is conformance-testbed's `crates/drivers/bank` (`README.md`,
`results/`), run on the prototype branch at 100 seeds. `results.md` holds the aggregates;
`runs.csv.gz` has one row per lane run (exit, failure kind, edges, wrong edges, whether the
bug showed, unmet holds), written by the crate's `scripts/runs_csv.py`, from which the
per-run claims below are counted (replays write no row: the `1 replay` counts are in
`results.md`; the fixed-order probe trial was not kept). The store has a lock per account and
takes a ticket from one global counter when each operation takes effect (the torn transfer
has no linearization point; its ticket is at the credit). The tickets are the true order,
which no log or verdict reads. Lanes follow "Lanes and their clocks"; operations hold their
locks 0-300 µs and return 0-300 µs after letting go, and a bug's window is 300 µs. Seeds fix
the walks, delays and probe order, not the OS schedule, so a rerun's counts differ by a few
runs. Workloads:

- `walks`: 12 inputs drawn uniformly from the model's 13, split evenly over the lanes, at
  `k` = 2, 4, and as *one lane* (every input through the lane code, observed only at the
  barrier; not F0001's replay). A refusal in flight is unjudged and the walk goes on.
- `walks + probes`: the same walks, then every input once after the barrier in a seeded
  order: this RFD's design.
- `cases`: the seven `--cover guards` cases of `specs/bank`'s `two_accounts`, dealt to
  lanes, all on one store, each case's last input after the barrier (the previous draft's
  design), at `1 replay` (F0001's replay), `1 fresh` (each case alone through the lane code,
  observed only at the barrier), `1 shared` (one lane, every case, one store), `k` = 2, 4.
- `held_return` and `held_apply`: the two contract tests (*return before effect*, *clock
  read late*), on a deposit and an audit. Transfer, the other writing step, is not held.

Store bugs: `lost_update` (a deposit reads and writes without the lock), `overdraft` (a
transfer checks the balance before taking the lock), `torn_transfer` (one account's lock at
a time, with a read between), and `leaked_hold` (a transfer reserves and releases its amount
in an unlocked `pending` counter that the guard reads: a lost update there changes only
which inputs are refused; a lost release can drive the counter negative and let a transfer
overdraw, which a lane line shows). Driver bugs: `late_clock` (clock read after the
return), `early_count` (own count raised before the return), and `ack_before_apply`
(deposits handed to an applier thread that applies later, `Took` returned at once and
showing nothing), with `applier_waits`, the same applier with the step waiting, as its
control.

Caught, out of runs where the bug showed:

| Store bug | cases k=2 | cases k=4 | walks k=2 | walks k=4 | walks + probes k=2 | walks + probes k=4 |
|---|---|---|---|---|---|---|
| lost_update | 97/97 | 100/100 | 57/57 | 70/70 | 58/58 | 70/70 |
| overdraft | never showed | never showed | 14/14 | 28/28 | 10/10 | 30/30 |
| torn_transfer | never showed | never showed | 22/61 | 33/67 | 21/60 | 31/67 |
| leaked_hold | never showed | never showed | 0/44 | 1/78 | 5/43 | 9/80 |

No seeded store bug showed in any one-lane or `k = 1` run. "Showed" for `torn_transfer` also counts
steps an order may explain (not classified); for `leaked_hold` it counts a reservation write
another lost, or a nonzero counter at the end.

| Claim | Result |
|---|---|
| A driver that keeps the contract makes no wrong edge | 14,996 edges, 0 wrong, from the two contract-keeping drivers over every store (10,250 of them in buggy-store runs). True by construction here: every ticket is taken before its step returns. It checks the lane code, not the contract |
| A correct run passes | 0 of 1,600 runs at `k > 1` with a correct store and a contract-keeping driver failed: 400 walks with probes (this design), 400 walks, 400 cases, 400 held. No buggy-store run failed unless its bug showed |
| Walks in lanes catch state bugs one lane can't | every lost update and overdraft that showed, in every workload; torn transfer in 35-49% of the runs it showed in, by `k` (22/61, 33/67; with probes 21/60, 31/67) |
| Cases in lanes don't | lost update only: the cases' one taken transfer never overlaps another transfer or an audit |
| Probes catch a guard-only bug | 14 of 123 runs where `leaked_hold` showed, against 1 of 122 for the same walks without probes; they change nothing for the state bugs (within a few runs, the rerun noise). Of the 14, 12 are a refused probe the model enables (`failure` in `runs.csv.gz`), 1 a taken probe's line (`mismatch_probe`) and 1 a lane line no order matches; the one no-probe catch is a lane line, an overdraw after a lost release. So the catch rests on `--strict` under `--log` |
| Probe order matters | a fixed order (deposits first) caught `leaked_hold` in 0 of 20 trial runs, before the seeded order (not kept in `results/`): the deposits filled both accounts and every later guard passed |
| The contract tests catch a broken rule | `early_count` and `ack_before_apply` fail *return before effect* 100/100, `late_clock` fails *clock read late* 100/100, every hold met and each with a wrong edge; the controls pass 400/400 with every hold they can meet met (0 errors). A hold a correct driver can always meet waits five times as long as one it can't |
| Without them, a broken count or clock mostly passes | out of 200 runs at `k > 1`: `early_count` failed 12 case runs, 26 walk runs and 26 walk-and-probe runs (0 of each 100 walks at `k = 2`, 26 at `k = 4`); `late_clock` 19, 33 and 27 (13 and 20, 12 and 15 by `k`); every failure with a wrong edge. 40 walk runs and 42 walk-and-probe runs with a wrong edge passed |
| A `Took` before the effect mostly fails anyway | `ack_before_apply` failed 200 of 200 case runs (60 with no wrong edge) and 138 of 200 walk runs (33) at `k > 1`, and 69 of 100 one-lane walks: a later step saw the deposit missing |
| `k = 1` first means F0001's replay | `ack_before_apply` passed all 700 `1 fresh` runs and failed 500 of 700 `1 replay` runs, every case with a deposit; the applier was held until the step's state was read, so the catch doesn't rest on timing |
| Cost | about 6 ms per `spock trace`; at most 6 candidate (state, cut) pairs |

**Why cases left the lanes.** As expected out of 100 runs, correct store and driver:

| Case | Last input | 1 fresh | 1 shared | k = 2 | k = 4 |
|---|---|---|---|---|---|
| `3a66fffcb7ad` | `audit()` taken | 100 | 100 | 100 | 100 |
| `3d7a9302dffb` | `deposit(A, 1)` taken | 100 | 100 | 100 | 100 |
| `5692ef8c2d28` | `transfer(A, B, 1)` taken | 100 | 54 | 68 | 90 |
| `7561ccb56ef4` | `transfer(A, A, 1)` refused | 100 | 48 | 67 | 93 |
| `6003b282d603` | `transfer(B, A, 2)` refused | 100 | 42 | 30 | 5 |
| `fb8282bbdd51` | `deposit(A, 2)` refused | 100 | 40 | 21 | 6 |
| `d569ec77c43a` | `transfer(A, B, 1)` refused | 100 | 0 | 0 | 0 |

`audit()` and `deposit(A, 1)` are as expected at every `k`, and `transfer(A, A, 1)` is
refused in every state, so none of the three tests anything balance-dependent once reached.
The three balance-dependent guard cases fall to 0-6% at `k = 4`, and to 0-42% already at
`1 shared`: another case's deposits change the balance they need. `d569ec77c43a` has an
empty prefix and needs A = 0, so no shared store can aim it. The previous draft's stop rule
(half the cases as expected at `k = 2`) passed on its letter, at 55%, and failed on its
intent, since the cases a suite runs lanes for are the ones that missed.

**What it found in the design.** A lane that took nothing blocked every refusal after the
barrier (fixed: first lines count as before); `Observation` couldn't say one map key
(`Shown`); a sequential run through lanes, observed only at the barrier, misses an
ack-before-apply driver that F0001's per-step replay catches; and a fixed probe order
probes nothing useful once taken probes move the state.

What it doesn't show: a system with threads of its own beyond locks, hidden steps (so no
inconclusive probe), wide cuts, many inputs, or lanes in more than one process. raft-rs is
the next target for those.

## Rollout

Prototyped on spock branch `claude/rfd0019-prototype`: the stutter-only line (a `stutter`
flag on `Event` with the parse-time checks, merged as the flag; turning `Event`'s action
into a `Step | Any | Stutter` enum is a follow-up), `--strict` under `--log` after every other log, and `spock types --lanes`. The
worked example (`f0004-example/`) runs on today's `spock trace --log`, and the prototype's
tests (`crates/spock/tests/rfd0019.rs`) turn its `absorb` run into one that must fail. The
order:

1. **The bank-store experiment** (done, Evidence).
2. **The two `spock trace` changes:** the stutter-only line (a flag now, the `Event` enum as a follow-up), and
   `--strict` after the barrier with the RFD0008 and `docs/exit-codes.md` text; the
   example's `absorb` run a test that must fail, and the `probe` run's two verdicts the same
   under `--log` as in one trace. Both merge with this RFD: the barrier needs the first, the
   probes the second.
3. **`spock types --lanes`:** Rust and TypeScript, with `Shown`; the `redteam/codegen`
   corpus compiles it for every model (205 Rust modules, 410 TypeScript files).
4. **A lane runner in the testbed,** from the bank crate's: walks, barrier, probes, the
   run record, and the two held tests per writing step as a template a rig fills in, with
   transfer held as well as deposit. The record's `probes[]` and `counts` are specified here
   but not prototyped: the bank crate writes its own `truth` and `last` fields.
5. **raft-rs with lanes,** against Open question 3's stop rule, once its contract-v2 driver
   exists, with a threaded transport around it. The Paxos testbed is the wrong target: its
   implementation is sans-IO and single-threaded, so no bug there needs two inputs in
   flight.

## Future possibilities

- **A rig's own assertions in lane runs.** In F0006's stage 1, the same walks with
  assertions on implementation state the model lacks caught three bugs F0004 caught in
  5-72% of runs. Two caveats: those walks also had 64 calls in lanes against F0004's 24, and
  two of the catches were inconsistent bookkeeping, not a wrong guard decision seen. A rig
  could run its own assertions on a consistent snapshot after each lane step and at the
  barrier, and report them beside the trace verdict. Such a failure is the rig's claim, not
  a model verdict. This is a different question from which inputs to give, which is F0006's.
- **Guard cases in lanes on separate keys** (F0006): a different input strategy that
  reached deep guard boundaries under concurrency that walks rarely reach. In F0006's stage
  1b it caught a bug that uniform walks never did, and none that needs two operations on
  one key. It complements walks; a feature RFD is warranted.
- **Concentrated walks.** In the same experiment, walks confined to a seeded pair of keys
  beat uniform walks on most bugs. Weighting or confining a lane's draws is a small change
  to Walks, to measure on raft-rs.
- **Probing from the barrier's state.** A rig that can snapshot and restore its system
  could probe every input from the barrier's own state, as F0001 does per state, instead of
  in sequence.
- **Steps a rig doesn't drive.** A rig over a real network gives client inputs and only
  waits for deliveries. That needs the model to say which actions each rig drives (the
  research proposed `environment` and `driven` model settings, by RFD0008's reason for
  `hidden`) and lanes joined to the system's own logs without counting a step twice. It
  reopens F0001's non-goal of blame between environment and system, so it is its own RFD: [F0010](F0010-steps-a-rig-doesnt-drive.md), which builds the sequential, held-mode slice.
- **Shrinking a concurrent failure** into a sequential case. F0003 reads no logs today; a
  walk's inputs, given again at `k = 1`, are the first thing to try.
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
- Research notes: "Concurrent drivers for generated tests" and "Open questions for
  concurrent drivers" (project research reports, Dec 2026), which this RFD revises for case
  files and driver contract v2.
