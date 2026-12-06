# RFD0019 - Driving concurrent systems from case files

- Feature Name: `concurrent_drivers`
- Status: Draft
- Author: Josh Vera (drafted with Claude; the soundness arguments below are unreviewed
  reasoning, not published results, except where cited)
- Start Date: 2026-12-06
- Builds on: [RFD0008](RFD0008-trace-validation.md) (`--strict`, several logs),
  [RFD0016](RFD0016-test-generation.md) (case files, driver contract v2),
  [RFD0001](RFD0001-spock-language.md) (model blocks)

## Summary

RFD0016 replays a case's inputs one at a time: a step method returns `Took` once its
effects show in `observe`, the test reads the state, and the run is one total order. That
works when the driver holds all of a system's nondeterminism, as a sans-IO Paxos or raft-rs
does. It stops working when the system has its own threads, network or runtime: one input
at a time hides the bugs that need two in flight, and a state read after step *a* may
already include step *b*.

This RFD lets a driver keep several inputs in flight without making `spock trace` guess an
order. The driver runs `k` *lanes*. Each lane takes inputs one at a time and writes its own
log, and when it issues an input it records how many inputs each other lane has seen
return `Took`. That count is a vector clock, which RFD0008's Slice 3 already reads. An input
that returned before another was issued took its step first; nothing else is ordered, and
`spock trace` searches every order the counts allow.

Three pieces, none of which changes what a model means:

1. **Lanes.** A lane's log is a Slice 3 log: one line per input the system took, in the
   order the lane gave them, with a `clock` that is the driver's own record of which inputs
   had returned. It is the interval order of Herlihy and Wing, `a` before `b` when `a`
   returned before `b` was issued, counted by the driver instead of read from a clock.
2. **One barrier, then the last inputs alone.** When every lane has finished its prefixes,
   the driver reads the whole state once, writes it as a line that matches only a stutter,
   and gives each case's last input one at a time, as RFD0016 does. `spock trace --strict`
   judges each refusal there over the one set of states every allowed order ends in.
3. **Aim.** A case's inputs don't make a concurrent system reach the goal; another legal
   order can take the run elsewhere. The harness compares the last input's `expect` with
   what the engine says of it and reports a case that missed its goal as *missed*: never
   green, and never a failure of the implementation.

No new verdict, exit code, case field or model setting. Two small changes to `spock trace`:
a line that matches only a stutter, and `--strict` under `--log` for a refused line every
other event comes before.

### Terms

- A *lane* is one sequence of inputs the driver gives one at a time. `k` lanes give at most
  `k` inputs in flight.
- An input is *in flight* between its *issue* (the driver hands it to the system) and its
  *return* (the step method returns).
- A *barrier* is a point where no input is in flight and the driver has read the state.
- A case's *aim* is the goal its inputs were generated for: its last input taken where the
  model takes it, or refused where the model refuses it (RFD0016, Case files).

RFD0016's terms carry over: *taken*, *refused*, *probe*, *strict*, *drivable*.

## Motivation

RFD0016's tests pass for the Paxos and Raft testbeds, whose implementations are sans-IO:
the driver delivers every message and calls every timer, so it owns one total order, and
RFD0008's easy case applies. Most systems worth testing are not like that. A replicated
log over a real network delivers messages when it delivers them; a workflow engine runs
handlers in an order its runtime picks; a Durable Object interleaves requests at every
`await` that isn't a storage call. Driving any of them one input at a time is possible, by
waiting for quiescence after every input, but it tests only the orders a fully serialized
client produces, and Lowe found that a global lock in the test harness "masked the lack of
synchronization in the datatype" [L17].

Three facts on the trunk make concurrency cheaper to add now than when it was first
researched:

- **The driver contract says when a step happened.** `Took` means the step's effects show
  in `observe` when the method returns (RFD0016, Drivers). So a step that returned took
  effect before the return. That is the half of an interval a driver can vouch for, and it
  is the half that used to need a per-action "ack" declaration: a driver that can't wait
  for the effect (a message the server accepts but hasn't delivered) breaks the contract,
  not the check.
- **Slice 3 searches several logs.** `spock trace --log name=path ...` matches a behavior
  against every interleaving that keeps each log's order and every edge, where edges come
  only from vector clocks, message ids, or the logs as given (`Order::Clock`,
  `Order::Join(id)`, `Order::Given`), and never from a timestamp (RFD0008, Several logs).
- **What a line says decides the cost.** On a matching five-acceptor Paxos run with ballots
  to 6, lines with only actions and ids left a cut 465,565 states wide and took 50.1 s
  breadth first, against an ideal partial-order reduction's 4.55x
  (`redteam/perf/multilog/README.md`). On a rejecting run, lines that also named the ballot
  cut the check from 14.3 s to 0.04 s and the widest point from 72,046 states to 52, against
  the ideal reduction's 2.8x (spock PR 32, open when this was written). A concurrent driver
  writes the lines, so it can make them say enough.

Specular, the closest published pipeline, handles lock-free code the same way: each thread
writes a file of `[start, end]` intervals read from the CPU's timestamp counter, and a
thread may step "iff no other thread has a pending event that completed before this
thread's next event started", with the state read after `end` [SP]. That is the interval
order this RFD uses. The difference is where the order comes from: Spock reads no
timestamps (RFD0014: machines' clocks disagree), so the driver counts returns itself, in one
process, and writes the counts as Slice 3's clocks.

## Goals

- Run a case's inputs, or several cases' inputs, with up to `k` in flight, and check the
  run with `spock trace` exactly: accepted iff some behavior of the model matches some order
  the driver's own records allow, given the driver keeps the rules below.
- No timestamps, no inferred order, no order a driver claims but didn't wait for.
- Keep case files, goal ids and the driver contract as they are. A concurrent run reads the
  same `DIR/<id>.json` a sequential run does.
- Keep `k = 1` exactly RFD0016's sequential replay, so every existing test still means what
  it means.
- Report a run that went somewhere legal but missed its case's goal, so a suite can't pass
  on runs that tested nothing.

## Non-goals

- Exploring schedules. Lanes and `k` decide what may overlap; which order the system then
  takes is the system's. Choosing orders on purpose (PCT, CHESS) is future work.
- Controlling a system's internal scheduling. The driver owns its inputs and what the rig
  physically holds (a message it delivers, a timer it fires); everything else is the
  system's.
- Steps the driver doesn't give. Every non-hidden step of a case is driven, as in RFD0016.
  A rig that drives client inputs but only waits for a real network's deliveries needs to
  say which actions it drives, and to join its lanes to the system's own logs; both are a
  later RFD (Future possibilities).
- Logs in a system's own terms (RFD0008 Slice 2). Lanes write steps in the spec's terms.
- Live telemetry and monitors (RFD0014, RFD0015). A lane log is a test artifact; it is never
  evidence for a monitor.
- New verdicts or exit codes.

## Guide-level explanation

A test with three lanes replays two guard cases of the Paxos testbed against an
implementation that runs its acceptors on threads. `cases/` is what `spock check --cover
guards --cases cases/` wrote.

```sh
spock check specs/paxos.spock --model three_acceptors --cover guards --cases cases/
cargo test -- --lanes 3   # the harness picks cases, lanes and a seed, and records them
```

Every case has passed at `k = 1` first. The harness deals the cases to lanes, one case per
lane, each case's inputs but its last in order. Each lane gives its inputs one at a time.
When lane `b` issues `phase1b(a2, 1)`, its second input, lane `a` has seen two inputs
return and lane `c` none, so lane `b` writes:

```json
{"action": "State::phase1b", "args": ["a2", 1], "clock": {"b": 2, "a": 2},
 "state": {"max_bal": {"a2": 1}}}
```

The line names the step and what the step method's own result says about the state (here,
the ballot `a2` promised; a driver reads that from the step's response, not from a
snapshot). It says nothing about other acceptors, which other lanes may be changing.

When all three lanes are done, the harness reads the whole state and writes it in a fourth
log, `last`, as a line that matches only a stutter, with a clock covering every lane. Then
it gives each case's last input alone, writing to `last` as RFD0016's sequential replay
does. A guard case's last input is a probe the model refuses at the goal; the
implementation refuses it, and the harness writes a refused line. Then (output abridged):

```console
$ spock trace specs/paxos.spock --model three_acceptors --strict \
    --log a=run/a.jsonl --log b=run/b.jsonl --log c=run/c.jsonl --log last=run/last.jsonl
```

reports a match, and for each refused line its verdict over F. Both probes passed, the
input enabled in none of the states the run could be in, which is what each case aimed at,
so both cases are *hit*. Had a third probe's input been enabled in every state (the run took
a legal order where the guard holds) and the implementation taken it, the case would be
*missed*: the step was legal, and the guard wasn't tested. Had the implementation refused
an input every order enables, the run *fails*, as it does sequentially.

With `--lanes 1` the run is one log with no clocks: RFD0016's replay, unchanged.

## Reference-level explanation

### Lanes and their clocks

A run has lanes `1..k` and one driver process. The driver keeps one counter per lane,
`returned[l]`, the number of lane `l`'s inputs whose step method has returned (with any
result), read and written under one lock. A lane:

1. takes its next input; if an input before it in the same case was refused or
   unsupported, it skips the rest of that case's inputs (Aim);
2. reads `returned` for every other lane under the lock;
3. issues the input and waits for the step method to return;
4. increments `returned[l]` under the lock, and, if the system took the step, writes its
   line with `clock` holding the other lanes' counts from step 2 and its own entry, the
   new `returned[l]`.

A lane's line for an input that returned `Took` is a named step line: `action`, `args`, and
`state` with only the fields the step method's result shows (the response the system sent
for that input). An input that returned `Refused` or `Unsupported` writes no line, since
neither is a step; the run record keeps it, and its case stops there (Aim). An `Unsupported`
input is counted, as in RFD0016. A lane's log starts with an empty first line, what it saw of the
initial state: nothing.

The clock is RFD0008's: `"clock": {"b": 3}` orders the line after every line of lane `b`
whose own entry is at most 3. Every lane line gives its own entry, its return count, which
counts the refused and unsupported inputs it wrote no line for: Slice 3 allows a clock that
counts events a log doesn't write down (`crates/spock_types/src/logs.rs`). Without the own
entry a lane that refused one input would number its lines differently from its counter,
and `"b": 3` would point at a line that hadn't returned: a wrong edge.

**Why the edges are sound.** Let `a` on lane `b` be the third input that lane returned, and
`x` the input whose clock says `"b": 3`. Lane `b` incremented its counter after `a`'s method
returned, and `x`'s lane read it before issuing `x`. `Took` means `a`'s step had taken
effect by its return, and the system couldn't take `x`'s step before it was given `x`. So
`a`'s step came before `x`'s, which is what the edge says. A refused or unsupported input
has no line, and an entry that counts it covers only the lines before it. The argument
needs three things, and each is a rule of this RFD:

- **One counter domain.** The counters live in one process under one lock. Two driver
  processes need a barrier between them, or their lanes are unordered (no edges).
- **The contract.** A step method returns `Took` only once the effect shows. A driver for a
  system that acknowledges before applying (a queue that accepts a message, a workflow
  signal the server stores) waits inside the method, or the model has an accept step the
  lane drives and handles the message in a step it lists as `hidden`.
- **No reused input.** A driver that retries an input inside a step method retries the
  same step; if the system applied it twice, the second is a step no line names, and the
  run diverges, which is right.

An error the driver makes in one direction is safe and in the other is not. A clock read
late or a counter incremented late *drops* edges: the check gets weaker, never wrong. A
counter incremented before the step returned, or a `Took` returned before the effect,
*adds* a wrong edge, and a correct run can fail [CCF §6.5]. The harness's contract tests
should include one that breaks the second rule on purpose and expects a failure.

**What a pass means.** With `k = 1` the lane's order is the run's, and a pass says the run
that happened is a behavior of the model. With `k > 1` a pass says some order the driver's
records allow is a behavior. A bug that shows only in the order the system actually took,
when another order the records allow is fine, passes. This is like linearizability against
the model [HW], and weaker than it, since refused inputs are dropped rather than ordered;
it is the price of not reading clocks. A failure says no allowed order matches, which is as
strong as a sequential failure only if the driver kept the rules above.

### What a lane line says

Lines with only `action` and `args` leave the most states open, and the open states are
what Slice 3's search pays for (Motivation). A lane line should say whatever the step's own
result shows: the value a read returned, the ballot a promise carries, the id a create
assigned. It must not say anything read separately after the step, which another lane may
already have changed. That is RFD0008's rule that a concurrent system records a step while
it holds what makes the step atomic, applied to the driver: a step method's result is
produced inside the step; a later `observe` is not.

The generated `Driver` doesn't expose a step's result today: step methods return `Applied`
and state comes only from `observe`. A concurrent driver needs a step to return what it
saw. The proposal is a second method per action on a new generated trait, `Lane`, with
`&self` (several lanes call it at once) and a result carrying an `Observation`:

```rust
pub trait Lane: Sync {
    fn phase1b(&self, a: Acceptor, b: Ballot) -> Result<Stepped, DriverError>;
    ...
}
pub enum Stepped { Took(Observation), Refused(String), Unsupported(String) }
```

`Driver` stays as it is for `k = 1`. A rig implements `Lane` for the actions it drives. The
TypeScript form is the same with `Promise<Stepped>`.

### The barrier and the last inputs

When every lane has given its last prefix input, no input is in flight and `observe` is
sound again: nothing else changes the state. The harness then writes a log of its own,
`last`:

1. its first line, the initial state: the full observation `Driver::init` started from, as
   any log's first line (RFD0008, Several logs);
2. the barrier: the full state from `observe`, on a line that matches only a stutter,
   with a clock holding every lane's final count;
3. each case's last input, one at a time, as RFD0016's sequential replay writes them: a
   named step with the full observed state if taken, a refused line if refused.

**A line that matches only a stutter.** RFD0008 lets an unnamed line match a stutter or any
step of `next` (its question 3, option (a)). A barrier written that way could absorb a step
the system took without a line: a `phase1b(a2, 1)` that wrongly also raised `a3`'s ballot
would pass as an unlogged `phase1b(a3, 1)`, where at `k = 1` the named full-state line
diverges. The barrier needs option (b) for one line: `{"stutter": true, "state": ...}`
matches a stutter only. This is the first of the two changes to `spock trace`.

**Strict refusals after the barrier.** Today `--log` refuses `--strict`, because a refused
line needs one set of states, F, and several logs have one per cut. In `last`, every event
of every lane comes before the barrier, so after it the cut is unique: every event is
matched, and F is the states at that cut, closed under hidden steps. The second change:
under `--log`, `--strict` accepts a refused line that every event of every other log comes
before, by the edges, and judges it as RFD0008 does (failed if enabled in all of F, passed
in none, inconclusive in some, exit 18 past `--max-inconclusive`). A refused line has no
clock of its own; it stands after the event before it in its log, as in one trace. Any
other refused line under `--log` stays an error, and RFD0008's text that `--log` refuses
`--strict` changes to say so.

**Mid-run refusals are unjudged.** A case input refused while other lanes run has no single
F, and the harness can't check that the refusal changed nothing, since other lanes are
changing the state. It writes no line, is listed in the run record as *unjudged*, and its
case's remaining inputs are skipped. This is why a case must pass at `k = 1` before it runs
concurrently (Aim): a refusal that is a bug sequentially is caught there.

### Aim

A case's inputs were the shortest behavior to a goal. Under concurrency the system may take
a legal branch the case didn't aim at, and the case's last input then lands somewhere the
goal doesn't hold. The verdict is still exact, but the test tested something else.

Concurrent runs need `--strict`: only the engine's count of F says whether a refused last
input landed where the goal is. The harness gives each case one aim, from the case's
`expect` on its last input, what the step method returned, and the strict report:

| Last input `expect` | Returned | Engine says | Aim |
|---|---|---|---|
| `refused` | `Refused` | enabled in none of F | hit |
| `refused` | `Refused` | in some | inconclusive (RFD0008's, counted) |
| `refused` | `Refused` | in all | the run fails |
| `refused` | `Took` | the line matches | missed: this order enables it |
| `refused` | `Took` | no behavior matches | the run fails |
| `taken` | `Took` | the line matches | hit, for guards and conditions; see below |
| `taken` | `Took` | no behavior matches | the run fails |
| `taken` | `Refused` | enabled in none | missed |
| `taken` | `Refused` | in some | inconclusive |
| `taken` | `Refused` | in all | the run fails |
| any | an earlier input refused mid-run | | missed (the refusal unjudged) |
| any | an input unsupported | | skipped and counted, as RFD0016 |

Rules for a runner:

- **`k = 1` first.** A case runs concurrently only after it passes at `k = 1` on the same
  build, as PropEr runs a parallel case only where its sequential prefix is valid [PR]. A
  suite keeps its `k = 1` runs; concurrent runs add to them.
- **Missed is never green.** Osmocom stopped using TTCN-3's inconclusive because JUnit
  showed it as passed [OS]. A runner reports missed cases under an aim gate of their own,
  apart from verdict failures, with the miss rate per case and `k`, and RFD0013's "no
  positive skip policy" applies. Whether a missed case reruns, and how often, waits for
  measured miss rates (question 4).
- **Last inputs run alone,** after the barrier. Only the prefixes run concurrently.

**The limit of `expect`.** For a write case (`--cover writes`), the goal is a state where a
wrong write would differ, and its last input is one the model takes. A matching line says
the input was taken, not that the state before it was a distinguishing one. With `k = 1`
the prefix fixes that state; with `k > 1` it may not. Telling them apart needs a goal
predicate evaluated over F before the last input, the `--goal` that Phase 4 removed for
want of a consumer. Write cases therefore run with `k = 1` for their prefix until a
concurrent consumer exists (question 4).

### Run records

Nothing about a concurrent run goes into a case file. Cases are byte-compared regression
tests and never replaced (RFD0016). A run writes a record beside its logs: the cases by id,
the lane each input went to, the seed that dealt them, `k`, the unjudged refusals, each case's aim,
and the spec's digest. When several cases share a run, each is still named by its own id;
a run has no id of its own beyond its record's file name.

A run that fails in a concurrent order keeps its evidence in its logs and record. Turning
it into a regression test means writing the order that failed as a sequential case:
RFD0018's shrinker reads the logs, takes one order `spock trace` reported, and shrinks
that. That case replays at `k = 1`; its `source` names where it came from (RFD0018).

## Drawbacks

- **A concurrent pass is weaker than a sequential one.** It says some allowed order is a
  behavior, not that the order that happened is. Suites should keep `k = 1` runs beside
  concurrent ones.
- **The rules are a driver's to keep.** A step method that returns `Took` early, or a
  counter incremented early, makes a wrong edge and a false failure. Nothing in Spock can
  see it. The contract tests catch only the drivers they test.
- **The barrier serializes.** The probes and last inputs, where guard cases test what they
  test, run alone. Concurrency only reaches the prefixes, and one barrier at their end
  leaves the search wide until it.
- **Every step is driven.** A rig over a real network can't run this until a later RFD
  says which actions a rig drives and joins its lanes to the system's logs.
- **Cost grows with `k`.** Deciding a match for `k` logs is tractable for fixed `k` and
  exponential in it [LM]. Lines that say little make each cut wide. A rig should start at
  `k = 2`.

## Rationale and alternatives

- **The driver's own log as edge-only records** (a log of issue and return events whose
  lines order other lines and are never steps). Most expressive, and what Knossos and
  Porcupine check, but RFD0008 has no edge-only line: an unnamed line matches a step or a
  stutter, so issue records fed as lines could absorb real steps. Lanes need none: each
  lane line is the step, and the edges are clocks.
- **The client's operations as model actions** (`invoke`, `respond`), joined to node logs
  by ids. Fits Slice 3 with no change, but makes every spec model its test client.
  It stays the likely way to join system logs (Future possibilities), not the default.
- **Total order only.** Sound, simple, RFD0008's easy case, and the right default; it is
  `k = 1`. It can't test what two inputs in flight do.
- **A per-action ack declaration** (`applied` or `accepted`). The earlier research proposed
  it, to say whether a return proves the step happened. Driver contract v2 settles it:
  `Took` means applied, and an accepted-only acknowledgement is a step the model must have.
- **Inconclusive as a trace verdict.** The engine already has one where it can decide one
  (strict, exit 18). A missed aim is a fact about a test's intent, which only the case
  knows, so it is the harness's, computed from engine facts, never from a snapshot.
- **Edges or seeds in the case file.** A case is the model's witness and stays valid while
  the model does. Which inputs may overlap is recomputed per run, and the order that ran is
  in the run record. A stored order goes stale silently when the model changes.
- **Timestamps.** Specular's intervals come from the CPU's counter on one machine [SP].
  Spock reads no timestamps (RFD0014); the driver's counters give the same order within
  one process, and nothing across processes.
- **Barriers every `n` inputs.** Would narrow the search mid-run, but a barrier is only a
  unique cut if every later lane line comes after it, which needs a barrier entry in every
  lane's clock. One barrier at the end needs none; more wait for a measured need.

## Prior art

- Herlihy and Wing's linearizability: an operation that returned before another was
  invoked precedes it [HW]. Jepsen's and Elle's real-time and process orders are the same
  edge [EL]; Elle proves its inferred dependency edges sound, not these.
- Knossos and Porcupine check histories of overlapping client intervals against a model.
  Lowe's checker is linear in the history and exponential in threads [L17].
- Specular's lock-free traces: per-thread `[start, end]` intervals from rdtsc, a thread may
  step only if no other has a pending event that ended before its next one started [SP].
- CCF: a deterministic driver that serialized execution, and a note that vector clocks would
  have given the order but needed a message format change [CCF].
- PropEr and quickcheck-state-machine's parallel tests: a prefix run sequentially, then
  branches in parallel, checked against every interleaving; preconditions must hold in
  every interleaving or the case runs sequentially [PR].
- TTCN-3 and TGV's inconclusive verdict, for a run that behaved correctly but missed its
  test purpose; Osmocom's report that runners show it as a pass [OS].

## Unresolved questions

1. **Lane assignment.** One case per lane keeps each case's order but overlaps only
   different cases; splitting a case's independent inputs over lanes overlaps more but
   needs a dependence relation, which RFD0017's footprints would give. Proposal: one case
   per lane first; measure the hit rate before splitting.
2. **A `Lane` trait or an observation on `Took`.** Adding the step's observation to
   `Applied::Took` changes every existing driver; a second trait doesn't. Proposal: a second
   trait.
3. **Aim for write cases under concurrency.** Needs a goal predicate over F before the last
   input. Proposal: run write prefixes at `k = 1` until the mutant eval (Phase 3b) shows a
   write case missed only concurrently.
4. **Reruns of missed cases.** Whether to rerun, and how many times, from the miss rates
   the run records give per case and `k`.
5. **The stutter line.** `{"stutter": true}` is RFD0008's question 3 option (b) for one
   line kind; whether it is a key, or a separate line kind beside `refused`.

## Rollout

Nothing here is built. The order, each step with its experiment:

1. **The edge-soundness experiment.** On the conformance testbed's Paxos, a debug-only
   global lock that records the true order, lanes with `k ∈ {1, 2, 4}`, and the existing
   mutants. Check that every lane edge holds in the true order (100%, or the design is
   wrong), that correct runs pass, and how many seeded bugs a concurrent run catches that
   `k = 1` doesn't. Contract tests: a driver that returns `Took` before applying, and one
   whose lane writes no own entry after a refusal, must each fail a correct run.
2. **The two `spock trace` changes,** the stutter line and `--strict` after the barrier,
   tested against the single-log strict on the same run written as one order.
3. **The `Lane` trait** in `spock types`, Rust and TypeScript.

## Future possibilities

- **Steps a rig doesn't drive.** A rig over a real network gives client inputs and only
  waits for deliveries. That needs the model to say which actions each rig drives (the
  research proposed `environment = [...]` in the model and `driven = [...]` in a derived
  block per rig, by the reason RFD0008 gave for `hidden`: every run checks the same way),
  and lanes joined to the system's own logs without counting a step twice, most likely by
  a client `submit` action the lane drives, joined to the system's line by
  `Order::Join(id)`. It reopens RFD0016's non-goal of blame between environment and
  system, so it is its own RFD.
- **Choosing orders.** Hold some lanes to make a chosen overlap likely, as PCT's priority
  changes do, with the seed in the run record.

## References

- [HW] M. Herlihy, J. Wing. Linearizability: A Correctness Condition for Concurrent
  Objects. TOPLAS 12(3), 1990.
- [EL] P. Alvaro, K. Kingsbury. Elle: Inferring Isolation Anomalies from Experimental
  Observations. VLDB 2020, arXiv:2003.10554.
- [L17] G. Lowe. Testing for Linearizability. Concurrency and Computation 29(4), 2017.
- [LM] Lee Zheng Han, U. Mathur. Fixed Parameter Tractable Linearizability Monitoring.
  DOI 10.1145/3808315, arXiv:2509.05586.
- [CCF] H. Howard et al. Smart Casual Verification of the Confidential Consortium
  Framework. NSDI 2025, arXiv:2406.17455.
- [SP] Specular (formerly Specula), github.com/specular-org/Specular, v1.6.0, and its
  harness-generation skill; arXiv:2607.25333.
- [PR] PropEr `proper_statem`; quickcheck-state-machine, `Test.StateMachine.Parallel`.
- [OS] osmo-ttcn3-hacks, gerrit-log, March 2018: inconclusive shown as passed in JUnit XML.
- Research notes: "Concurrent drivers for generated tests" and "Open questions for
  concurrent drivers" (project research reports, Dec 2026), whose recommendations this
  RFD revises for case files and driver contract v2.
