# F0010 - Steps a rig doesn't drive: own actions, and the system that stays silent

- Feature Name: `inputs` (named `driven` before F0011), `environment`, `owes`
- Status: Draft (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-07
- Builds on: [RFD0001](RFD0001-spock-language.md), [RFD0006](RFD0006-liveness.md),
  [RFD0008](RFD0008-trace-validation.md), [RFD0016](RFD0016-test-generation.md) (fork:
  [extensions](F0001-fork-extensions.md)), [F0004](F0004-concurrent-drivers.md) (whose Future
  possibilities defer "Steps a rig doesn't drive" to its own RFD)

Code references are to this branch at 221b648 (`test-generation` merged in), and to
conformance-testbed branch `claude/project-thread-sa8h4a` at 2a6eab4 (harness, the job-queue and
relay rigs, `eval/quiescence`). No TLC, Apalache or generic checker is involved.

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

1. Model settings `inputs` and `environment` (§2); [F0011](F0011-who-takes-a-step.md) makes
   them, with `hidden`, one role per action that every reader derives from.
2. `Session::owes`, `Session::mark` and `Session::rewind`, and the matching
   `spock trace --session` operations (§3).
3. In the testbed harness: `Target::own`, `Target::wait`, `Waited`, the waits, and
   `Kind::Quiescent` (§4).
4. A job-queue rig with pre-registered blind mutants (§5). The first pre-registered run fell
   below its bar (1 of 4 silent mutants). After the harness change that analysis found, a
   second blind set killed 3 of 4 with no clean failure in 1,000 runs. The second agent wrote
   the same three bug shapes as the first, so this shows the harness catches those shapes, not
   others.
5. A second evaluation, pre-registered in the testbed's `eval/quiescence/PREREG.md` (§5.3):
   `owes` checked against an independent fair-component oracle on 10,000 random models (0
   unsound answers, and 0 incomplete after `owes` became a fair-component search); a lossy
   request/reply rig with hidden network and server steps; and every single-statement mutant of
   the job queue and the relay, labelled beforehand by exhaustive exploration against a hand
   oracle. After two adversarial reviews and a pre-registered amendment: `owes` gave 0 unsound
   answers in every variant tested (idle lines, binder fairness, partly logged lines, the
   budget); the harness killed 8 of 8 silent mutants as quiescent and 0 of 16 equivalent ones.
   The 8 are only 4 distinct behaviours, below the registered 8, so the evidence supports
   soundness and these four bug classes, not high recall in general.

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
    inputs = [Jobs::enqueue];          // inputs a test gives
    environment = [Net::lose];         // hidden steps the environment takes
}
```

Each action then has an owner and a visibility:

| | Seen (a line) | Not seen (`hidden`) |
|---|---|---|
| **Environment** | **D**, `inputs` | **E**, `environment` |
| **System** | **O**, own: every other visible action | **I**, every other hidden action |

Rules, checked by `spock_ir::validate` (`crates/spock_ir/src/validate.rs:669`):

- A driven action takes `self`, is not `init` or `next`, and is not hidden: a test gives only
  what it sees.
- `environment` needs `inputs`, and lists only hidden actions.
- Without `environment`, every hidden action is the environment's. Without `inputs`, nothing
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

`Session::owes(last: Last) -> Result<Owes, Outcome>` (`crates/spock_engine/src/trace.rs`)
answers for the run so far. Let F be the frontier: the states the run could be in after its
last line, closed under hidden steps (RFD0008) after `Last::Line`, and not after `Last::Idle`,
which says the last line saw the system idle: an idle system takes no step of its own, hidden
or not (§3.3), so closing again would add states the observation excluded. `spock trace
--session` asks them as `{"owes": true}` and `{"owes": "idle"}`. For each c in F, take the graph of environment steps from
c. c **owes** iff no behavior that stays in that graph, taking environment steps or stuttering
forever, meets every condition of Φ_sys. That is RFD0006's fair-component search (Emerson and
Lei): weak fairness is met in a component by a state where it isn't enabled or a step of it
inside, strong fairness by a step of it inside or no state where it is enabled, else the
component is searched again without those states; every state may stutter, so each is a
component too. An environment step counts as a step of a fair action when it is one (the same
transition under two names), so an environment cycle of such steps meets that fairness. Past
10,000 states, or at a state outside its types, c is **undecided**.

`holds` is **All** when every c owes, **None** when none owes and none is undecided, and
**Some** otherwise. `Last::Idle` is refused unless the last line is unnamed: after a step the
system may have moved unseen before going idle. `Owes` also carries `owing`, `undecided`,
`candidates`, and `obligations`: each Φ_sys condition (action name and
binder values, expanded over finite binder domains) enabled at some owing c itself, which a
system that stays at c leaves unmet.

The first version of this slice owed only where one condition was enabled in every state of
the environment's closure and the closure had no cycle; `redteam/engine/owes_diff.py` (§5.3)
found that sound but incomplete on 30.7% of the queries where every state owes, and the
search above replaced it.

A model without `inputs`, or with mixed-owner fairness, makes `owes` an error, not an answer.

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
3. c owes: no behavior made of environment steps and stuttering from c meets Φ_sys, and the
   system's continuation is such a behavior.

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
usual), and stops on `Idle`, `Elapsed` (counted, never a failure), `Unsupported`,
or 64 own steps ("busy", counted). Then it rewinds, on every path.

On `Idle` the harness first pushes an unnamed line, `{"action": null, "args": [],
"state": observed}`: what the idle system shows, a stutter or hidden steps of no action in
particular. It narrows the frontier to the states that agree with the idle observation before
`owes` is asked; a frontier with no such state fails the run as a wrong idle state. Then it asks
`owes` with `Last::Idle`. After `Elapsed` it asks with `Last::Line`: the system may still be
moving unseen.

A rig that logs only some of the model's fields says so (`Target::fields` returns
`Fields::Logged`, default `Fields::Every`), and the harness then omits
`--require-all-fields`. The relay rig (§5.3) logs the client and not the network.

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

### 5.3 Second evaluation: oracle, hidden steps, mechanical mutants

Pre-registered in the testbed's `eval/quiescence/PREREG.md` (c702c0c) before any code for it,
after the review graded §5.2 4/5 and listed six items. Results there, summarized here.

**Provenance.** `spock --version` prints the commit it was built from
(`crates/spock/build.rs`), and every result line records it.

**`owes` against an oracle.** `redteam/engine/owes_diff.py` generates random models (driven,
two hidden environment, two own and one hidden internal action; random weak or strong
fairness, sometimes over a closure) and random traces, and compares `owes` after each line
with a Python Emerson–Lei fair-SCC oracle over the environment-only graph. A sample of the
oracle's answers is checked against spock's own liveness checker on a derived model. Over
10,000 models and 30,581 queries: 0 unsound `All` or `None`, 500 of 500 oracle checks agree.
The earlier rule (§3.1) was incomplete on 30.7% of the queries where every candidate owes; the
fair-component search that replaced it is complete within its budget on the same queries.

**A rig with hidden steps.** `specs/relay/relay.spock`: the client's `send` is driven, the
network's `lose` is hidden environment, the server's `deliver` is hidden and the system's,
`reply` and `retransmit` are own; weak fairness per request over the system's steps.
The rig logs the client's fields only, so after a send the run may be in flight, lost or
received. Over 1,000 clean runs: 0 failures; 21.6% of idle waits had a frontier of more than
one state, all inconclusive (bar: frontier above one on at least 30%, inconclusive at most
25%). A second mode that also logs the server's inbox changed no count. The review found why:
`owes` then closed the frontier under every hidden step after the idle line, the system's
`deliver` included, so a state with the request in the inbox came back after the rig logged
the inbox empty. `Last::Idle` (§3.1) fixed it.

**Mechanical mutants.** Every single-statement deletion and guard negation of the job queue
(25) and the relay (19), switched at run time by id and recording whether their site ran
(reach). Labels came first, by exhaustive exploration (all input sequences up to 6, 10 seeds)
against a hand reference with no harness or spock: 6 silent, 2 busy, 1 crash, 15 unsafe, 20
equivalent.

| | job queue | relay |
|---|---|---|
| silent, killed as quiescent | 4 of 4 | 2 of 2 |
| equivalent, killed | 0 of 12 | 0 of 8 |
| unsafe, killed (any kind) | 8 of 8 | 6 of 7 |

Every relay quiescent kill came on a frontier of more than one state. W0 killed no silent
mutant. No run killed a mutant whose site it did not reach; 5 equivalent job-queue mutants and
1 relay mutant were never reached. The relay's one unsafe mutant W did not kill drops delivered
requests, which the model cannot tell from loss. The v2 bugs of §5.2 now report reach too:
StopsEarly's deviation runs in 98 of 120 runs and is never killed, a delay the model allows.

**Amendment 1** (pre-registered in the same file after a 4.5/5 re-review). `owes` after an idle
line; the relay retransmits at most twice; seeds made distinct; three more mutant operators
(never-match an `if let`, boundary flip, delete a bare `return;`/`break;`); `owes_diff`
variants for idle lines, binder fairness, partly logged lines and the budget. Results:

- `owes_diff`, 2,000 models per variant: 0 unsound answers in each; 500 of 500 oracle checks
  agree in each. Past the budget `owes` first said `None` where the truth was `All` on about a
  quarter of the budget models; a candidate past the budget is now undecided, and all 2,000
  answer `Some`.
- Clean relay, 1,000 runs: 0 failures, 8.9% of waits inconclusive (21.6% before; the drop is
  the two-retransmission relay and the distinct seeds, not `Last::Idle`).
- With the inbox logged, the mutant whose server never takes from its inbox goes from only
  inconclusive to killed in every run, 18 of them as quiescent: the never-match operator and
  the logged inbox, not `Last::Idle`. A control with the old frontier gives the same verdicts
  on every line; `Last::Idle` turns inconclusive waits into settled ones in the inbox arm.
- 47 mechanical mutants: 8 of 8 silent killed as quiescent, 0 of 16 equivalent killed. The 8
  are 4 distinct behaviours (no wakeup, no worker, no timer, no retry), below the bar of 8: the
  recall claim rests on 4, a 95% lower bound of 39.8%.

## 6. What it misses

- **Livelock.** Any own step discharges the wait, so a job that fails forever passes as busy.
  A query over a chosen subset of own actions could catch it where fairness alone forces that
  subset.
- **Delays the model allows.** S3, both times.
- **Obligations behind hidden choices** come out `Some`, inconclusive. RFD0008's remedy
  applies: log more. On the relay, 8.9% of clean waits stay inconclusive.
- **An unnamed line may follow any step.** RFD0008's unnamed line lets the system have taken a
  visible step too, so an idle line's frontier can be wider than "hidden steps only" (188 of
  the 2,000 idle-line queries in `owes_diff`): `All` and `None` get rarer, never wrong.
- **Environment graphs past the budget.** `owes` gives up past 10,000 environment states from
  a candidate and calls it undecided: inconclusive, never a failure or settled.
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
- **Ownership by action instance** (`inputs` taking closures), for a rig that drives one
  process and waits for another.
- **Free mode**: own steps at any time, through F0004 lanes joined to the system's log.
- **`Waited` generated by `spock types --driver`**, as `Applied` and `DriverError` are.
- **The Typed TLA lemma** for §3.3, on top of `frontier_sound_and_complete`.
- **A third system, for the recall claim (follow-up work).** No rig outside the job queue and
  the relay, both written for this RFD, has own actions, and their silent mutants are only
  four distinct behaviours. So this RFD claims soundness (`all` is a real failure) and the four
  bug classes §5 measured, not high recall. Earning recall needs a third system not written
  for it, pre-registered like amendment 1; Star's Durable Object alarms and QuePaxa's timers
  are the candidates F0004's research names. Josh chose on Dec 8 to merge with the narrowed
  claim and leave this as follow-up work.
- **Trigger goals (follow-up work, Dec 8).** A goal family that reaches each binding's
  trigger (`p` of `leads_to(p, q)`, or the enabling state of a fair system action) so that
  the harness waits there. Closed for now: on both rigs arm W already kills every silent
  mutant (job queue v2 3 of 3 not equivalent, mechanical 4 of 4; relay 2 of 2), and the
  weak fairness both rigs owe is triggered in states the action witnesses already reach. The
  one low rate, LostWakeup at 13 of 120, depends on the worker's timing, which no spec-state
  goal chooses. Reopen with a rig for a spec whose trigger walks reach in under 30 of 100
  runs (the fork's acp_nb, acp_sb, sync_td, async_td and huang) and a silent mutant arm W
  misses; the third system above may be one. Evidence: the project report "Uncovered property
  triggers", sections 5 and 7.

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
