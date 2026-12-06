# Guard coverage while `spock trace` checks a run

Status: prototype on branch `trace-goals` (off `test-generation` e00a31a). Report only.

## Question

A pinned guard case (`ACTION.guardK.json`, from `spock check --cover guards --pin DIR`) is
only inputs: the actions and arguments of a shortest behavior to a state where guard K alone
refuses an input, then that input. The implementation supplies the observations. Nothing
guarantees the replay gets to the state the case was pinned for: an implementation whose own
choices differ from the witness's (a model choice no argument names, a hidden step, a
concurrent interleaving) can end in another state the model allows, and the trace still
matches. The case then passes without testing its guard. How often does that happen?

## What `spock trace --cover guards` does

It checks the trace exactly as before, and also reports, for every goal of `--cover guards`,
the lines after which it held and with which arguments.

- The program gets the same goal actions `--cover guards` searches for (`requires::augment`):
  `a@k(args)` is a stutter that `next` binds wherever it binds `a`, enabled exactly where
  require `k` of `a` alone refuses `a(args)`.
- The trace check already runs `next` from every state the run could be in, hidden steps
  included, to match the next line. A successor whose step is a goal action is recorded
  `(goal, line, args)` and then dropped. It never matches a line, so the verdict, the matched
  behavior and `generated` are the plain check's (a unit test checks this).
- After the last line, `next` runs once more from the final states, for the goals that hold at
  the end. That is where a guard case's goal is.
- Each record counts the states it held in out of the states the run could be in after that
  line: `held` when it held in all of them, `possibly_held` when in some.
- The goal's form is an input (`--guard-form unique_cause|short_circuit`). See the first
  finding below.

JSON: `guards: {form, held, total, goals: [{action, require, part, hidden, status, hits:
[{line, after, args, states, of}]}]}`. The exit code is unchanged: this is a report, not a gate
(RFD0016 question 4). A gate would use exit 16, as the other trace coverage gates do.

Goals of hidden actions are kept. Model checking ignores `hidden`, and the guards of a hidden
action are as much the spec's as any other, but a refusal of one is not an input a test can try:
the system takes the action by itself. So `requires::augment` makes their goals like the
rest, and flags them: `"hidden": true` on the goal (`check --cover guards` and
`trace --cover guards` both; `false` otherwise), and ` (hidden)` after the action's name in the
text. `--pin` writes no case for a hidden action's goal: its probe would be that action. Its
witness trace is the same as for any goal. (`--cover conditions` still makes no rows for hidden
actions.) Before this, `augment` dropped hidden actions from the actions it made goals for,
with no reason on record.

A case reached its target when its goal held after its last line, with its probe's arguments,
in every state the run could be in.

## Results on Multi-Paxos (conformance-testbed `small`, 22 guard cases, 24 goals)

Measured with `cargo xtask runs multipaxos DIR` and `scripts/hit_rate.py`.

| run | cases that reached their goal |
|---|---|
| correct implementation | 22 of 22 |
| 10 of the 12 mutants | 22 of 22 |
| ack-new-value, propose-duplicate | 19 of 22 (the 3 cases that miss are the ones that fail first) |
| correct runs, replica state left out of every line | 22 of 22 |
| correct runs, only actions and arguments after the first line | 22 of 22 |

1. **A goal's identity includes its form.** `--cover guards` on Multi-Paxos falls back to
   short-circuit goals (a unique-cause goal is undefined in some state). Checked as
   unique-cause goals, the same correct runs reached only 11 of 22. A pin file name says
   `ACTION.guardK` and not the form, so a replay can't tell which goal it was for. The pin
   (or the directory) must record the form.
2. **The five mutants no guard case catches reached all 22 goals.** peak-lowest-vote,
   forget-voted-slot, prepare-keeps-accepting, refuse-later-notice and lead-known-ballot
   (equivalent) are not missed because the replays went elsewhere. The replays got there and
   the bugs are in what a step writes. That is evidence for the write-coverage direction, not
   for better reach.
3. **A goal that held is not a goal that was tested.** The `--cover actions` runs pass
   through 17 of the 24 goals but catch 1 of 12 mutants. They never try the input the guard
   refuses there. The trace can't see a refused input today, because the harness doesn't log
   one. A refusal line would make "tested" checkable (the action, its arguments, a marker
   that the system refused it).
4. **This testbed can't show the risk.** The lifted Multi-Paxos spec is input-deterministic:
   every action's arguments name the message it handles, so the inputs alone determine the
   state. Even with only actions and arguments observed, the run could be in exactly 1 state
   after every line. The sans-IO implementation is sequential. A 100% hit rate here is by
   construction. Measuring the open risk needs a target where the model has choices no
   argument names, hidden steps, or real concurrency: Star's inbox loop, or QuePaxa.

## What waits on Slice 2

Nothing in the recorder depends on how a line becomes a state. It hooks the successor loop
that matches lines. With Slice 2 a line is mapped by the model's `log` action before it is
matched, and the recorder sees the same candidate sets. What waits:

- **Measuring on real logs** (Star): the lines come from the system's own log through the
  Slice 2 mapper, and partial observation makes `possibly_held` real.
- **Mapper chains (phase B):** a line that maps to several steps has intermediate states. A
  goal can hold between two steps of one line. Record those against the line, with the
  step's position.
- **Slice 3 merged logs:** the candidate set after a merged line is over interleavings, so
  `held` (in every state) is the claim that survives any order the edges allow.

## Next

- Record the form in pins (`ACTION.guardK.FORM.json`, or a `form` file in the pin directory)
  and have `--cover guards` on trace read it.
- `--cover conditions` the same way (`conditions::augment`, one goal per row).
- Union across runs (#52): one report for a directory of traces.
- A refusal line kind, so "held and tried" is checkable.
- Measure on a target with real nondeterminism once Slice 2 lands.
