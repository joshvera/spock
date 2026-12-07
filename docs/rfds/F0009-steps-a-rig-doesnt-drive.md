# F0009 - Steps a rig doesn't drive: own actions, and the system that stays silent

- Feature Name: `driven`, `environment`, `owes`
- Status: Draft (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-07
- Builds on: [RFD0001](RFD0001-spock-language.md), [RFD0006](RFD0006-liveness.md),
  [RFD0008](RFD0008-trace-validation.md), [RFD0016](RFD0016-test-generation.md) (fork:
  [extensions](F0001-fork-extensions.md)), [F0004](F0004-concurrent-drivers.md) (whose Future
  possibilities defer "Steps a rig doesn't drive" to its own RFD)

Code references are to `test-generation` at 8abb309 plus this branch's commits 5bf75e1 and
b64ed03, and to conformance-testbed branch `claude/project-thread-sa8h4a` at 62f7732 (harness
and the job-queue rig). No TLC, Apalache or generic checker is involved.

## Summary

Every generated test today gives the system every visible step. F0001 drives each witness
input, and F0004 lists "steps the driver doesn't give" as a non-goal. A system's own
responses (timers, background workers, retransmissions) are either driven, hidden, or folded
into the input that causes them. None of these can judge a system that never responds: a
model with fairness says a queued job is eventually run, yet a worker that does nothing after
an input conforms forever, because a finite trace cannot refute `eventually`.

This RFD lets a model say which actions a test gives, so that the rest are the system's own.
The harness then waits for own steps instead of giving them, checks each one as a trace line,
and asks the engine one new question when the system certifies it is idle: does the model's
fairness of the system's own actions forbid stopping here? If every state the run could be in
says yes, the run fails as **quiescent**.

Implemented in this slice:

1. Model settings `driven` and `environment` (§2).
2. `Session::owes`, `Session::mark` and `Session::rewind`, and the matching
   `spock trace --session` operations (§3).
3. In the testbed harness: `Target::own`, `Target::wait`, `Waited`, the waits, and
   `Kind::Quiescent` (§4).
4. A job-queue rig with pre-registered blind mutants (§5). The first pre-registered run fell
   below its bar (1 of 4 silent mutants). After the harness change that analysis found, a
   second blind set killed 3 of 4 with no clean failure in 1,000 runs. The second agent wrote
   the same three bug shapes as the first, so this shows the harness catches those shapes, not
   others; and the rig has no hidden actions, so the environment half of the design is tested
   only by engine unit tests.

Proposed, not built: `must_move` for rigs that can only say "nothing came in time", background
driven actions during a wait, unnamed wait lines, ownership by action instance, free-running
own steps through F0004 lanes, and a Typed TLA lemma for §3.3 (§7).

## 1. Motivation

A model with fairness makes promises about the system, not only about the steps a test
can give. The design note (project report "Quiescence verdicts for silent implementations",
rev 2) showed at 8abb309:

- **E1.** A form whose model owes `notify` or `reject` after `submit`, traced as "submit, then
  nothing", matches (exit 0).
- **E2.** If the driver waits for `notify`, records it refused, and the system rejects
  instead, `spock trace --strict` fails a correct system (exit 14): own actions must never be
  probed.
- **E3.** Spock's liveness checker already answers "must the system act from here?" per
  candidate state, on a derived model.

So the obligation is already in the model; what is missing is a way to ask it of a running
system and a driver contract that can tell "idle" from "slow".

## 2. Who owns each action

A model gains two optional settings:

```spock
model small {
    ...
    driven = [Jobs::enqueue];          // inputs a test gives
    environment = [Net::lose];         // hidden steps the environment takes
}
```

Each action then has an owner and a visibility:

| | Seen (a line) | Not seen (`hidden`) |
|---|---|---|
| **Environment** | **D**, `driven` | **E**, `environment` |
| **System** | **O**, own: every other visible action | **I**, every other hidden action |

Rules, checked by `spock_ir::validate` (`crates/spock_ir/src/validate.rs:669`):

- A driven action takes `self`, is not `init` or `next`, and is not hidden: a test gives only
  what it sees.
- `environment` needs `driven`, and lists only hidden actions.
- Without `environment`, every hidden action is the environment's. Without `driven`, nothing
  below applies and every existing model behaves as before.

Ownership is by leaf action. A closure or wrapper action that calls others (`work`, `end`,
`next`) belongs to whoever owns the actions it reaches. A leaf that a driven or environment
action takes a step of is theirs, even where the system's actions call it too, so a fairness of
it is assumed, not owed: that errs toward owing less (`crates/spock_engine/src/trace/owes.rs`).

### 2.1 The system's fairness

**Φ_sys** is the model's fairness conditions whose actions are all the system's (O ∪ I).
Fairness of D or E actions is dropped: a waiting test gives no inputs, and nothing promises
the network keeps acting. This is the I/O-automaton reading F0001 already takes ("fairness on
an input action only assumes the environment keeps sending").

A fairness over actions of different owners, such as `weakly_fair(State::next)`, cannot be
split without weakening it, since WF of a disjunction is weaker than the WFs of its disjuncts.
`owes` refuses such a model and names the condition, so the author splits it. 15 of the 62 fork
specs with fairness write a fairness of `next`.

## 3. The engine: `owes`, `mark`, `rewind`

### 3.1 `Session::owes`

`Session::owes() -> Result<Owes, Outcome>` (`crates/spock_engine/src/trace.rs:761`) answers
for the run so far. Let F be the frontier: the states the run could be in after its last line,
closed under hidden steps (RFD0008). For each c in F, take the closure of c under environment
steps only. Then:

- c **owes** if the closure has no cycle and one condition of Φ_sys is enabled in every state
  of it;
- c is **free** if some state of that closure enables no condition of Φ_sys.

The cycle rule is needed because an environment step may also be a step of a fair own action
(the same transition under two names): a cycle of them satisfies the fairness while the
system stays put. Deciding owing over a cycle needs RFD0006's fair-cycle search, which this
slice does not do, so such a c does not owe. Without a cycle, every environment-only
continuation from c ends stuttering in some state of the closure, where the condition is
enabled and, from then on, never taken.

`holds` is **All** when every c owes, **None** when every c is free, and **Some** otherwise
(including a c that is neither, which an environment cycle alternating obligations can make).
`Owes` also carries `owing`, `candidates`, and `obligations`: each Φ_sys condition (action
name and binder values, expanded over finite binder domains) that some owing c owes.

A model without `driven`, or with mixed-owner fairness, makes `owes` an error, not an answer.

### 3.2 `mark` and `rewind`

The harness waits on a copy of the system and checks the copy's own steps as lines on the same
session. `Session::mark()` records where the run is; `Session::rewind(mark)` forgets every line
pushed since. Marks nest. A rewind restores the frontier exactly, so a later line is checked as
if the branch never happened.

`spock trace --session` gains three operations: `{"owes": true}` answers
`{"kind": "owes", "holds": "all"|"some"|"none", "owing", "candidates", "obligations"}`;
`{"mark": true}` and `{"rewind": true}` push and pop marks
(`crates/spock/src/trace/session.rs`).

### 3.3 Why `All` is a sound failure

Assume the system truthfully certifies that it is idle: absent input, it takes no step of its
own, visible or hidden, at any future time.

1. The system's abstract state c is in F, by frontier completeness (RFD0008).
2. Its continuation is environment steps only, then stuttering: the test gives nothing and
   the system does nothing.
3. c owes, so its environment closure is acyclic: the continuation takes finitely many
   environment steps and then stutters forever in a state where some condition of Φ_sys is
   enabled. A weakly or strongly fair condition enabled forever from some point and never
   taken after it is broken.

So no behavior of the model that satisfies its system fairness matches the run plus its
certified tail. This is Lynch and Tuttle's rule for fair finite executions (an execution
ending where some locally controlled class is enabled is not fair), applied to a frontier.
`Some` is never a failure: the run cannot tell which candidate it is in.

The query ignores the model's `constraints`. A constraint bounds verification, not the
system, and `spock trace` does not apply constraints today.

## 4. The harness: waiting for own steps

The testbed's `Target` trait gains two methods with defaults, so existing rigs are unchanged
(`crates/harness/src/lib.rs`):

```rust
/// The actions the system takes by itself, which the harness waits for, never gives.
fn own(&self) -> &'static [&'static str] { &[] }
/// Gives no input and lets the system take at most one step of its own.
fn wait(&mut self) -> Result<Waited, DriverError> { Ok(Waited::Unsupported) }

pub enum Waited { Stepped(Input), Idle, Elapsed, Unsupported }
```

- **`Stepped`**: one own step, named; its effects show in `observe()`.
- **`Idle`**: the certificate of §3.3. A rig gives it only when no own step is enabled at any
  future time absent input: no runnable task, no armed timer at any deadline.
- **`Elapsed`**: nothing came in the rig's budget, with no certificate. Never a failure: weak
  fairness bounds no time.
- One step per call: a rig releases own steps one at a time ("held" mode), so a handler that
  takes two model steps atomically must be modelled as one action.

### 4.1 Where the harness waits

`quiet::settle` (`crates/harness/src/quiet.rs`) waits on a clone of the system:

- at every state the run reaches (once per observed state);
- after every probe the system **refused**, on the probed clone: the model's state is the
  same, so the system owes the same, but the refusal may have changed what the model cannot
  see;
- after every probe the system **took**, on the probed clone: a probe's state is a state of
  the run.

Waits at the run's own states are never skipped as seen: states the model cannot tell apart
may differ in what the system has armed. Waits after probes follow the probes' own dedup.

Each wait marks the session, pushes each `Stepped` line (a line no behavior takes fails as
usual), and stops on `Idle` (ask `owes`), `Elapsed` (counted, never a failure), `Unsupported`,
or 64 own steps ("busy", counted). Then it rewinds, on every path.

A copy that took own steps is thrown away. A copy that was idle without a step is **kept**:
the model cannot tell it from the system before the wait, and a real system sits there
between a client's inputs. Throwing it away hides bugs in going idle itself (§5.2).

Witnesses and walks name own steps too. The harness waits for them instead of giving them.
If the system takes another own step, or none, the witness's aim is lost: later own steps are
skipped and refused inputs are not judged, since the model may not enable them on the path the
system took. The final verdict judges the inputs the run actually took.

### 4.2 Verdicts

| Wait ends | `owes` | Counted as | Verdict |
|---|---|---|---|
| `Idle` | None | settled | pass |
| `Idle` | Some | inconclusive | pass, counted |
| `Idle` | All | quiescent | **fail**, `Kind::Quiescent` |
| `Elapsed` | None | settled | pass |
| `Elapsed` | Some or All | inconclusive | pass, counted |
| 64 steps | – | busy | pass, counted |
| `Unsupported` | – | unsupported | pass, counted |

A `Quiescent` failure's signature has `whys = {"quiescent"}`, the unmet obligations' action
names as `fields`, and as its trigger the test's last input before the wait (the refused or
taken probe, for a wait after a probe); the own steps taken during the wait are in its detail.
So a lost wakeup (owes `start`) and a lost timer (owes `retry`) have different signatures; two
bugs that leave the same obligation unmet after the same input do not.

## 5. Evaluation: a job queue

### 5.1 Target and pre-registration

`specs/jobs/jobs.spock`: `enqueue(j)` is driven; `start`, `finish`, `fail` and `retry` are the
worker's own; fairness is weakly fair `start`, `end` (finish or fail) and `retry`. Models
`small` (jobs a, b; 24 states) for witnesses and `wide` (a, b, c; 112 states) for walks.

`consensus::jobs::Worker` runs on a virtual clock. `Worker::step` takes its next step or
returns `None`, so `Idle` is a fact, not a timeout. A failed job waits `10 × failures` ticks,
and fails at most twice.

Arms, all with strict probes of every `enqueue`:

- **W**: waits for own steps, certifies `Idle`.
- **W0**: the same, but reports `Elapsed` where W reports `Idle`.
- **D**: today's style: the test gives own steps and the rig forces them.

Runs per subject: 5 action witnesses × worker seeds 0..20, plus 20 walks of 30 steps:
120 per arm. Bar, written before any mutant (`specs/jobs/PREREG.md`): at least 3 of the 4 silent
mutants killed in W as quiescent and in neither W0 nor D; 0 clean failures in every arm and
in a separate 1,000-run clean W check; inconclusive under 5% of clean waits; the livelock
mutant an expected survivor.

Mutants were written blind by a separate agent from `BRIEF.md`, which describes the bug
classes (S1 lost wakeup, S2 retry not armed, S3 stops early, S4 lost timer, L1 fails forever)
and says nothing about the spec or the harness.

### 5.2 Results

**v1 (harness 9abde9c): below the bar.** W killed S2 only (54/120, quiescent). Clean 0
failures in every arm, 0 inconclusive clean waits, L1 busy. Reading the bugs afterwards:

- S3 parks the worker after a failure until the retry timer fires, then works again. The
  model's fairness allows that delay, so it is equivalent for this spec.
- S1 (a worker that parks on an empty queue misses the next enqueue in the same tick) and S4
  (a refused re-enqueue of a job in backoff drops its timer) are bugs of going idle and of
  refusals. The v1 harness only waited on throwaway copies at the run's own states, so the
  run's worker never parked, and no copy was waited on after a probe.

**v2 (harness fa11923, §4.1 as written above).** Applied to the v1 bugs it killed S1, S2 and
S4, but that was fitted. A new blind agent wrote a fresh set into a second clean copy of the
worker (`consensus::jobs_v2`):

| Subject | W | W0 | D |
|---|---|---|---|
| clean | 0 failed | 0 | 0 |
| S1 lost wakeup | **13/120 quiescent** | survives | survives |
| S2 retry not armed | **85/120 quiescent** | survives (728 inconclusive) | survives |
| S3 stops early | survives | survives | survives |
| S4 lost timer | **64/120 quiescent** | survives (97 inconclusive) | survives |
| L1 fails forever | survives (1,270 busy) | survives | survives |

The 1,000-run clean W check failed 0 runs over 19,616 waits, none inconclusive. The bar is
met, with two caveats. The second agent got the same brief and wrote the same three bug shapes
as the first (per-tick wakeup coalescing, no timer on the last allowed failure, a refused
re-enqueue dropping the timer), so the kill counts equal the fitted run's: v2 shows the frozen
harness catches these shapes written afresh, not other shapes. And the rig has no hidden
actions, so the frontier is always one state, `Some` cannot occur, and the inconclusive bar is
vacuous here.

The controls cannot fail on silence by construction: W0 never fails an `Elapsed`, and D's
forced steps bypass the wakeups and timers the bugs live in. They show that none of these bugs
breaks a step of the model, so only the quiescence verdict sees them. A hand-written
drain-and-assert oracle would catch the same bugs; quiescence derives that oracle from the
model's fairness, with no per-target code.

**v2.1, after review.** The review found waits at the run's states were skipped when another
run had seen the same observed state, so kills depended on sharing the seen set (LostWakeup
13 per run, 2 shared). With waits at every visit (§4.1) and spock b64ed03, the v2 bugs give
13, 85 and 64 kills per run and 13, 81 and 64 with the seen set shared; the clean check fails
0 of 1,000 runs over 20,701 waits (`specs/jobs/PREREG.md`).

## 6. What it misses

- **Livelock.** Any own step discharges the wait, so a job that fails forever passes as busy.
  A query over a chosen subset of own actions could catch it where fairness alone forces that
  subset.
- **Delays the model allows.** S3, both times.
- **Obligations behind hidden choices** come out `Some`, inconclusive. RFD0008's remedy
  applies: log more.
- **Responses that need the environment to act first** (a raft election needs driven ticks).
- **Wall-clock rigs** get `Elapsed` and inconclusive answers at best.
- **Interleavings of own steps with inputs.** Held mode releases own steps only during waits.

## 7. Not built

- **`must_move`** for `Elapsed`: every Φ_sys-fair quiet continuation from c contains a visible
  step, a fair-cycle search over invisible quiet steps (RFD0006 machinery). Only useful with a
  bound in the rig's own time; build it when a wall-clock rig needs it.
- **Background driven actions** (`background = [tick]`): the harness keeps giving them fairly
  during a wait, so their fairness can stay; a failure then needs a bound counted in those
  steps.
- **Unnamed wait lines** (`Stepped(None)`) matching only O steps: needs a line flag in the
  engine. Every rig here names its steps.
- **Ownership by action instance** (`driven` taking closures), for a rig that drives one
  process and waits for another.
- **Free mode**: own steps at any time, through F0004 lanes joined to the system's log.
- **`Waited` generated by `spock types --driver`**, as `Applied` and `DriverError` are.
- **The Typed TLA lemma** for §3.3, on top of `frontier_sound_and_complete`.
- **Fair-cycle `owes`** over a cyclic environment closure, which this slice answers
  conservatively (not owing).
- **A rig with hidden environment and system steps**, so that the frontier, `Some` and the
  inconclusive rate are measured, not only unit-tested.
- **A real target.** No rig outside the job queue has own actions. Star's Durable Object alarms
  and QuePaxa's timers are the candidates F0004's research names.

## 8. Open questions

1. Should hidden actions not in `environment` default to the system's when `environment` is
   unsaid? The implementation defaults them to the environment, which can only weaken
   obligations.
2. Should mixed-owner fairness be split automatically? The implementation refuses; splitting
   changes the model's meaning.
3. Should a kept idle copy also be kept after `Elapsed`? Not without a certificate: the system
   may still be working.
4. `Session::rewind` trusts its mark; only `spock trace --session` checks that one was taken.
   Should the library check it too?

## References

- N. Lynch, M. Tuttle. An Introduction to Input/Output Automata. CWI Quarterly 2(3), 1989.
- J. Tretmans. Model Based Testing with Labelled Transition Systems. 2008.
- L. Brandán Briones, E. Brinksma. A Test Generation Framework for Quiescent Real-Time Systems.
  FATES 2004.
- W. Stokkink, M. Timmer, M. Stoelinga. Divergent Quiescent Transition Systems. TAP 2013.
- B. Alpern, F. Schneider. Defining Liveness. IPL 21(4), 1985.
- D. Wang et al. Model Checking Guided Testing for Distributed Systems (Mocket). EuroSys 2023.
- Bombadil, github.com/antithesishq/bombadil, 9b4d1e2.
