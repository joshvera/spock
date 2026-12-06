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

Four pieces, none of which changes what a model means:

1. **Lanes.** A lane's log is a Slice 3 log: one line per input, in the order the lane gave
   them, with a `clock` that is the driver's own record of which inputs had returned. It is
   the interval order of Herlihy and Wing, `a` before `b` when `a` returned before `b` was
   issued, counted by the driver instead of read from a clock.
2. **Barriers.** When every lane is idle the driver may read the whole state, and probes and
   a case's last input run there, alone. `spock trace --strict` judges a refusal at a
   barrier over the states every order could be in.
3. **Aim.** A case's inputs don't make a concurrent system reach the goal; another legal
   order can take the run elsewhere. The harness compares each input's `expect` with what
   the engine says of it and reports a run that missed its goal as *missed*, never green and
   never a failure.
4. **Ownership.** A model says which of its actions the environment takes,
   `environment = [...]`, and a model block per rig says which of those this driver takes,
   `driven = [...]`. A case input of an environment action the rig doesn't drive is awaited,
   not issued.

Pieces 1 to 3 need no new verdict, exit code or case field. Piece 2 needs `--strict` under
`--log` at a barrier; piece 4 needs two model settings.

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
- **What a line says decides the cost.** On a rejecting five-acceptor Paxos run, lines that
  named the ballot cut the check from 14.3 s to 0.04 s and the widest point from 72,046
  states to 52, against an ideal partial-order reduction's 2.8x (`redteam/perf/multilog/`,
  spock PR 32). A concurrent driver writes the lines, so it can make them say enough.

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
  the driver's own records allow.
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
  physically holds (a message it delivers, a timer it fires); everything else is observed.
- Logs in a system's own terms (RFD0008 Slice 2). Lanes write steps in the spec's terms.
  Joining lanes to a system's own logs is an open question (question 3).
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

The harness deals the cases' inputs, except each case's last one, to lanes, keeping each
case's inputs in its order on one lane. Each lane gives its inputs one at a time. When lane
`b` issues `phase1b(a2, 1)`, lane `a` has seen two inputs return and lane `c` none, so lane
`b` writes:

```json
{"action": "State::phase1b", "args": ["a2", 1], "clock": {"a": 2},
 "state": {"max_bal": {"a2": 1}}}
```

The line names the step and what the step method's own result says about the state (here,
the ballot `a2` promised; a driver reads that from the step's response, not from a
snapshot). It says nothing about other acceptors, which other lanes may be changing.

When all three lanes are idle, the harness reads the whole state and writes it as a barrier
line, then gives each case's last input alone. A guard case's last input is a probe the
model refuses at the goal; the implementation refuses it, and the harness writes a refused
line. Then:

```console
$ spock trace specs/paxos.spock --model three_acceptors --strict \
    --log a=run/a.jsonl --log b=run/b.jsonl --log c=run/c.jsonl --log barrier=run/barrier.jsonl
three_acceptors: ok, a behavior matches all 14 events of 4 logs (at most 9 candidates)
strict: 2 refusals, 2 passed (enabled in none of F)
```

Both probes passed with the input enabled in none of the states the run could be in, which
is what each case aimed at, so both cases are *hit*. Had a third probe's input been enabled
in every state (the run took a legal order where the guard holds), the case would be
*missed*: the system did nothing wrong, and nothing was tested. Had the implementation
refused an input every order enables, the run *fails*, as it does sequentially.

With `--lanes 1` the run is one log with no clocks: RFD0016's replay, unchanged.

## Reference-level explanation

### Lanes and their clocks

A run has lanes `1..k` and one driver process. The driver keeps one counter per lane,
`returned[l]`, the number of lane `l`'s inputs whose step method has returned (with `Took`,
`Refused` or `Unsupported`), read and written under one lock. A lane:

1. takes its next input; if a case input before it on this lane was refused or unsupported,
   it stops this case's inputs (the case is *missed*, Aim);
2. reads `returned` for every other lane under the lock, as `clock`;
3. issues the input and waits for the step method to return;
4. writes its line, and increments `returned[l]` under the lock.

A lane's line for an input that returned `Took` is a named step line: `action`, `args`, and
`state` with only the fields the step method's result shows (the response the system sent
for that input). An input that returned `Refused` or `Unsupported` writes no line, since
neither is a step; the run record keeps it, and its case stops there (Aim). An `Unsupported`
input is counted, as in RFD0016. A lane's log starts with an empty first line, what it saw of the
initial state: nothing.

The clock is RFD0008's: `"clock": {"b": 3}` orders the line after lane `b`'s first three
lines. A lane gives no own entry, so its own lines count from 1.

**Why the edges are sound.** Let `a` on lane `b` be the third input that lane returned, and
`x` the input whose clock says `"b": 3`. Lane `b` incremented its counter after `a`'s method
returned, and `x`'s lane read it before issuing `x`. `Took` means `a`'s step had taken
effect by its return, and the system couldn't take `x`'s step before it was given `x`. So
`a`'s step came before `x`'s, which is what the edge says. A `Refused` input changed
nothing, so ordering it orders no step. The argument needs three things, and each is a rule
of this RFD:

- **One counter domain.** The counters live in one process under one lock. Two driver
  processes need a barrier between them, or their lanes are unordered (no edges).
- **The contract.** A step method returns `Took` only once the effect shows. A driver for a
  system that acknowledges before applying (a queue that accepts a message, a workflow
  signal the server stores) waits inside the method, or the model has an accept step and
  the lane drives that instead (Ownership).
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
when another order the records allow is fine, passes. This is linearizability against the
model [HW], and it is the price of not reading clocks. A failure is stronger than a
sequential one: no allowed order matches.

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

### Barriers

A barrier is a line in a log of its own, `barrier`, whose clock covers every lane's lines
written so far. When no input is in flight, `observe` is sound again: nothing else can be
changing the state. The barrier line is unnamed, with the observed state. RFD0008 lets an
unnamed line match a stutter or any step of `next`; under lanes every driven step has a
lane line, and every other non-hidden step is the system's own, so a barrier absorbs at
most a step the system took without being asked, which it would match anyway. A rig can
write one every `n` inputs to keep the search narrow; a barrier is where the open states
collapse.

**Strict refusals at a barrier.** Today `--log` refuses `--strict`, because a refused line
needs one set of states, F, and several logs have one per cut. At a barrier the cut is
unique: every lane's lines before it are matched, and the states at that cut, closed under
hidden steps, are F. The proposal: `--strict` under `--log` accepts a refused line in the
`barrier` log whose clock covers every other log's lines so far, and judges it as RFD0008
does (failed if enabled in all of F, passed in none, inconclusive in some, exit 18 past
`--max-inconclusive`). A refused line anywhere else under `--log` stays an error. This is
the one engine change pieces 1 to 3 need.

A case input refused mid-flight is not judged at all: its F depends on the order, and
the batch search has no single F to ask; nor can the harness check that the refusal changed
nothing, since other lanes are changing the state. It is in the run record only, and its
case is missed. RFD0016 already says a refusal without strict is never a failure; a
refused *witness* step, which fails a sequential run, only misses a concurrent case, and
a suite whose concurrent runs keep missing a case should run it at `k = 1`, which judges
it.

### Aim

A case's inputs were the shortest behavior to a goal. Under concurrency the system may take
a legal branch the case didn't aim at, and the case's last input then lands somewhere the
goal doesn't hold. The verdict is still exact, but the test tested something else.

The harness gives each case one of three aims, from what it already has (the case's
`expect` on its last input, what the step method returned, and the strict report):

| Last input `expect` | Returned | Engine says | Aim |
|---|---|---|---|
| `refused` | `Refused` | enabled in none of F | hit |
| `refused` | `Refused` | in some | inconclusive (RFD0008's, counted) |
| `refused` | `Refused` | in all | the run fails (strict) |
| `refused` | `Took` | the line matches | missed: the model took it in this order |
| `taken` | `Took` | the line matches | hit, for guards and conditions; see below |
| `taken` | `Refused` | enabled in none | missed |
| `taken` | `Refused` | in all | the run fails (strict) |
| any | stopped early (an input before it refused or unsupported) | | missed |

A case is *hit* only if every input before the last returned `Took`. Rules for a runner:

- **Missed is never green.** Osmocom stopped using TTCN-3's inconclusive because JUnit
  showed it as passed [OS]. A runner reports missed cases as failures of the suite's
  *aim* gate, separate from verdict failures, and a suite with any missed case and no
  retry left exits nonzero. RFD0013's rule, "no positive skip policy", applies.
- **Retry `none`, not `some`.** A missed case reruns with a fresh lane assignment, up to a
  stated number of attempts, and is hit if any attempt is. An inconclusive refusal (enabled
  in some states) won't change on a rerun; it needs a line that says more, or a barrier
  earlier.
- **Last inputs run alone.** A case's last input always runs after a barrier, so its F is
  one cut's. Only the prefix runs concurrently.

**The limit of `expect`.** For a write case (`--cover writes`), the goal is a state where a
wrong write would differ, and its last input is one the model takes. A matching line says
the input was taken, not that the state before it was a distinguishing one. With `k = 1`
the prefix fixes that state; with `k > 1` it may not. Telling them apart needs a goal
predicate evaluated over F before the last input, the `--goal` that Phase 4 removed for
want of a consumer. Write cases therefore run with `k = 1` for their prefix until a
concurrent consumer exists (question 4).

### Ownership

A case's inputs include every step of its behavior, the system's and the environment's.
A sans-IO driver gives all of them; a driver over a real network gives the client inputs
and can only wait for a delivery. Two settings say which is which:

```
model checked { ...; hidden = [State::lose];
                environment = [State::propose, State::deliver, State::tick]; }
model sansio  { ..checked; driven = [State::propose, State::deliver, State::tick]; }
model network { ..checked; driven = [State::propose, State::tick]; }
```

- `environment` lists actions the environment takes. No `environment` means every action
  is an input, as today.
- `driven`, in a model block per rig, lists the environment actions this rig's driver
  takes. `driven ⊆ environment`, and `driven ∩ hidden = ∅`; the front end checks both, and
  that every name is an action `next` takes steps of, in the pass that checks `hidden`.
- `spock check` and `spock prove` ignore both: what a model means doesn't change. A goal's
  id digests the model its search ran on, so cases are generated from the base model and
  shared by every rig; the rig block is named only when the test runs `spock trace`.
- A lane issues a case input only if its action is in `driven`. Any other non-hidden input
  is *awaited*: the system takes it, logs it, and the harness waits for it with a
  timeout. A timeout ends the run and hands the logs to `spock trace`; it is never a
  verdict by itself.
- A case is drivable on a rig if no input is hidden (as today) and every awaited input is
  one the system logs. A rig whose system logs nothing it isn't driven to do can only run
  cases whose inputs are all driven.

This is Leo's reason for putting `hidden` in the model (RFD0008, settled question 1): the
model says how the system is instrumented, "and every run checks the same way". Who drives
a step changes verdicts the same way: a lane may write lines only for `driven` actions, and
`spock trace --model network` refuses a lane line naming `State::deliver`.

Awaiting needs the system's own log lines in the same run, so ownership below `driven ==
environment` needs joining lane logs to system logs (question 3). Until then, a rig drives
every environment action of the cases it runs.

### Run records

Nothing about a concurrent run goes into a case file. Cases are byte-compared regression
tests and never replaced (RFD0016). A run writes a record beside its logs: the cases by id,
the lane each input went to, the seed that dealt them, `k`, the barriers, each case's aim,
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
- **Two new model settings.** `environment` and `driven` are test metadata in the spec's
  file. Their benefit is that every run checks the same way; their cost is a model block per
  rig.
- **Barriers serialize.** The probes and last inputs, where guard cases test what they
  test, run alone. Concurrency only reaches the prefixes.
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
  Question 3 keeps it as the way to join system logs, not as the default.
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
- **Ownership in a harness file beside the cases.** Keeps the spec free of test metadata,
  but every tool that judges a refusal or validates a lane log needs it, as an extra input
  per run: the flag path RFD0008 rejected for `hidden`.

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
3. **Joining lanes to a system's own logs.** Awaited inputs, and systems that log their own
   steps under their own locks, need lane lines and system lines for the same step joined
   without counting it twice. Options: (a) the lane writes no step line for an input the
   system logs, only `sends: <input id>`, and the system's line `receives` it, which needs a
   line that is not a step; (b) the model has a client `submit` action the lane drives and
   the system's line is the step it causes, joined by `Order::Join(id)`. Proposal: (b), on a
   testbed with a real network, before anything else.
4. **Aim for write cases under concurrency.** Needs a goal predicate over F before the last
   input. Proposal: run write prefixes at `k = 1` until the mutant eval (Phase 3b) shows a
   write case missed only concurrently.
5. **Retries per missed case.** Three is a guess. The run records give the miss rate per
   case and `k` to set it.

## Rollout

Nothing here is built. The order, each step with its experiment:

1. **The edge-soundness experiment.** On the conformance testbed's Paxos, a debug-only
   global lock that records the true order, lanes with `k ∈ {1, 2, 4}`, and the existing
   mutants. Check that every lane edge holds in the true order (100% or the design is
   wrong), that correct runs pass, and how many seeded bugs a concurrent run catches that
   `k = 1` doesn't. Contract test: a driver that returns `Took` before applying must fail.
2. **`--strict` at a barrier under `--log`.** The one engine change; tests against the
   single-log strict on the same run written as one order.
3. **The `Lane` trait** in `spock types`, Rust and TypeScript.
4. **`environment` and `driven`.** Front end checks, `spock trace` refusing a lane line for
   an undriven action, and the testbed's three blocks (fully driven, network-only,
   monitor). Check that adding a block doesn't change the base model's goal ids.
5. **Joining system logs** (question 3), on a networked target.

## Future possibilities

- **Choosing orders.** Hold some lanes to make a chosen overlap likely, as PCT's priority
  changes do, with the seed in the run record.
- **An adaptive driver.** Ask `Session::enabled` before each input and stop a case that
  can no longer hit. It needs a session over several logs (#28); at barriers, the batch
  check answers it now.
- **Interval traces from elsewhere.** A system that records `[start, end]` per thread from
  one machine's counter, as Specular's harnesses do, could be turned into lane logs by the
  same rule; RFD0014's reasons against timestamps across machines still apply.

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
