# F0003 - Shrinking a failing input to the smallest one that shows the same bug

- Feature Name: `shrinking`
- Status: Accepted (2026-12-06)
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0008](RFD0008-trace-validation.md) (`spock trace`, its Slice 4),
  [RFD0013](RFD0013-test-runner-integrations.md), [RFD0015](RFD0015-continuous-trace-monitor.md),
  [RFD0016](RFD0016-test-generation.md) (fork: [extensions](F0001-fork-extensions.md))

## Summary

`examples/README.md` asks of every bug-hunting example for "the smallest input that still
shows the discrepancy, a nearby input that still passes, and the read that tells them
apart". RFD0016 gets that triple from a `seek_*` model per guard, whose witness is already
shortest. Some bugs only show after a long input, where no guard's witness goes: a window
that has to fill and wrap, a second notice after a first. A seeded random walk through the
model finds them, but its failing input is 14 to 60 steps long, and most of the steps have
nothing to do with the bug. This RFD cuts that input down.

Four pieces, none of which changes what a model means:

1. **`spock walk`** prints a seeded random walk through a model, as replay inputs, without
   the full search `spock check` does first.
2. **A failure signature**, taken from `spock trace --json`, says when a shorter input shows
   the *same* bug.
3. **A shrinker** deletes inputs, swaps and renames them, and replaces a prefix with a
   shorter path the model knows (`spock reach`), keeping a candidate only when
   (i) the model takes it, checked by an inputs-only `spock trace` that costs no
   implementation run, and (ii) replaying it shows the same signature.
4. **Pins**: the shrunk input, the nearby passing input and the read, written as spock-pin
   cases and never overwritten.

The model is the shrinker's validity check: every stateful property-based testing library
replays a model over each candidate and rejects one whose preconditions fail [PRS] [QSM]
[PSM]; in Spock that check is `require`, it is exact, and it runs before the implementation
does. Rollout says which pieces are built.

### Terms

This RFD uses Spock's words where it has them, and RFD0016's otherwise. A *witness* is a
behavior `spock check` returns; a *pin* is a spock-pin case, a bare `[{action, args}]`
array; a *seek model* is a `seek_*` model whose search invariant picks the inputs; a *guard*
is a `require`. A *walk* is a seeded random behavior of a model. A *case* is a failing
input: the inputs before the failure, and the *trigger*, the input at which the
implementation and the model disagree. A *probe* is RFD0016's: an input tried after a
prefix and not kept. *Shrinking* is what property-based testing calls it: replacing a
failing input with a smaller one that fails the same way.

## Motivation

RFD0016 caught 9 of 9 seeded bugs on the testbed's Paxos acceptor with a witness per guard
and strict probes. It does worse where a bug needs history:

- **Multi-Paxos** (`specs/multipaxos`, 12 seeded bugs): no generated tier catches
  `refuse-later-notice`, where a follower takes the first commit notice and refuses the
  second, which the model enables. The shortest input found is 11 steps.
- **An at-least-once inbox** (`specs/inbox`, a public stand-in for a private service): its
  task handlers drop rows they have applied, remembering only a window per task. 4 of its
  5 seeded bugs show only after the window fills and wraps. Generated tiers catch 1 of 5.
- **A circular buffer** after Hughes [QSM]: guard witnesses with strict probes catch 3 of
  4; `still-bad-rem` needs `new(2) put get put put`.

Random walks catch all of these: the inbox's 5 of 5, the buffer's 4 of 4, and
`refuse-later-notice` on 6 of 6 walks. Heimdahl et al. saw the same split on
model-checker trap tests, which averaged about one step and caught fewer seeded faults
than random tests [HGW]. But a walk that fails at step 26 is not a regression test anyone
wants to read. `admit(t2) poll_ok admit(t1) admit(t1) admit(t1) poll_fails(3) poll_ok` is
1-minimal (deleting any one input loses the bug) and is still two inputs longer than
`admit(t1) ×3 poll_fails(3) poll_ok`.

Upstream Spock has no random mode, no seed and no shrinker, and no RFD mentions shrinking.
RFD0016 leaves seeded random prefixes open (its Q9) and lists "a seeded random prefix then
a shortest suffix" as future work. This RFD answers Q9 from the other end: walk first, then
shrink.

## Goals

- A walk command whose output is a test's inputs, with a stated seed contract.
- A definition of "the same bug" that a shrinker preserves: a shorter input whose failure
  has a different signature is not kept.
- A shrinker where every candidate the implementation replays is a behavior of the model.
- The shortest failing input on benchmarks with known answers.
- Pins in the form `examples/README.md` already uses: failing, nearby passing, the read.

## Non-goals

- A `spock shrink` command. The driver is the user's code; the shrinker lives beside it,
  as spock-pin does, and calls `spock walk` and `spock trace` (Settled 4).
- Shrinking traces of systems Spock does not drive (RFD0008 logs, RFD0015 monitors).
  Deleting a line of a log does not give a log the system could have written.
- Shrinking models with `hidden` actions, or under partial observation. Strict mode refuses
  a model with hidden actions, replays use `--max-stutters 0`, and the model check needs
  each input to pin one state; see Out of scope.
- Concurrency. A walk is one behavior; inputs are replayed one at a time.
- Choosing *which* walks to make. Coverage-guided walks are in Future possibilities.

## Guide-level explanation

A test generates walks, replays each against a fresh implementation, and checks the
observations as RFD0016's tests do. When one fails, it shrinks it and pins the result
(output abridged and illustrative):

```console
$ spock walk specs/inbox/inbox.spock --model small --seed 7 --steps 60 --json
{"version":1,"spec":"specs/inbox/inbox.spock","model":"small","seed":7,"steps":60,
 "taken":26,"stopped":"no_moves","trace":[...]}

$ SPOCK_BIN=spock cargo xtask shrink inbox window-too-small
window-too-small  seed 7  walk 26  cut at trigger 21  delete 7  best 5
  fails: admit(t1) admit(t1) admit(t1) poll_fails(3) poll_ok
  passes: admit(t1) admit(t1) poll_fails(3) poll_ok
  read: Diverged poll_ok whys={"differs"} fields={"applied"}
```

With the window one row too small, `admit(t1)` three times wraps it; `poll_fails(3)` makes
the inbox serve the batch again; the next `poll_ok` applies the first row twice, because the
window has forgotten it. Without the third `admit` the window never wraps and the same polls
pass. That is the triple: the failing input, the passing one next to it, and the field
(`applied`) where they part.

The shrinker never sends the implementation an input the model would not take. Before
replaying `admit(t1) admit(t1) poll_fails(3) poll_ok`, it asks `spock trace` whether the
model has a behavior taking those four inputs in that order, with no state on any line.
Deleting the `admit` that put a row in the batch would disable `poll_fails`; that candidate
is repaired by dropping `poll_fails` too, or rejected, without running the inbox.

A shrunk case shows the same bug as the walk did. If deleting an input makes the
implementation fail somewhere else, or on another field, the shrinker does not take that
candidate as the case; it keeps the failure as a slipped case of its own, as Hypothesis
does [HM] (Passes, Slippage).

## Reference-level explanation

### `spock walk`

```
spock walk X.spock --seed N [--steps K] [--model NAME] [--json]
```

From an initial state, take at most K steps (default 50), each the seed's pick of an action
among those with a successor that changes the state, then of one of that action's
successors, and stop sooner at a state with no such successor. Stutters are never picked:
a stutter is no input. `--json` prints a `spock check --json` behavior under `trace`, so its
steps' actions and arguments are replay inputs, plus `seed`, `steps`, `taken`, `stopped`
(`limit`, `no_moves` or `violated`) and `ambiguous`: the steps whose input (action and
arguments) the model also takes to another state, which a replay can't pin to one state.
Every state the walk takes is checked as `spock check` checks a new state (types,
invariants, the step properties of the step to it): the first that fails stops the walk
there (`stopped: "violated"`) and is its outcome, as is a failing initial state. So the
exit code is `spock check`'s for the states the walk took (12, 13), and 150 for a model it
refuses, with `refused.kind`
`symmetry`, `constraints` or `no_initial_state`. A walk and a reach both refuse state and
step constraints: a replay outside the search can't tell which steps they allow.

`spock check --cover actions` cannot do this: it finishes the reachable state space before
it reports a witness, and on the testbed's Paxos with `MAX_BALLOT = 4` we measured over 22
million states. A walk explores only its initial states and one path. It runs on one
worker.

**The seed contract.** The same binary, spec, model, seed and step count give the same
walk, whatever the number of workers. The initial state is the seed's pick among the
initial states in TLC's order, and each step the seed's pick among the successors in the
order `next` emits them. The generator is SplitMix64, drawn by rejection so every pick is
equally likely. Editing the spec or the model may change every walk; so may a new release.
A test keeps a walk's inputs, as a pin, never its seed. This is why the fork's earlier
random-prefix branch (a seed passed to `--cover`) is not proposed: its pins named seeds, and
those break on any edit.

Walks are short on the models tried. Paxos walks have medians of 14 to 19 steps, and a
larger `MAX_BALLOT` doesn't lengthen them; Multi-Paxos walks run 18 to 21, the inbox's about
25: every model has a state past which nothing changes. The step limit matters for models
that never stop.

### The case

A case is a prefix of inputs and a trigger. The trigger is the input at which the
implementation and the model disagree: either the next step of the run, or a probe tried
after the prefix (RFD0016). Shrinking edits only the prefix and the trigger's arguments;
the trigger's action is part of the signature. After any edit that keeps the bug, the
case is cut again at its own trigger, since a shorter prefix can make the bug show sooner.

A replay starts a fresh implementation, observes its initial state as line 1, and runs each
input as RFD0016's tests do, with `spock trace --json --require-all-fields --max-stutters
0`. Those flags never change while a case shrinks: observing less could lose the bug and
call that a shrink [#46].

### The failure signature

A replayed candidate shows the same bug if its failure has the same signature as the
original. The signature is:

| Part | From | Why |
|---|---|---|
| Kind | how the run failed (below) | the coarsest class of bug |
| The trigger's action | the input at the failing line | the step the spec can't explain |
| The kinds of `misses[].why`, as a set over all misses | `spock trace --json` | `differs` and `not_enabled` are different bugs |
| The fields in `differences[].path`, as a set over all misses | `spock trace --json`, by top-level field | where "the read" is |

The kinds are: `Diverged` (no behavior matches at the trigger; `trace` exit 14);
`Violated(name)` (a behavior matches and invariant or step property `name` fails there,
exit 12 or 13); `RefusedEnabled` (the implementation did not take an input the model
enables there); `TookDisabled` (it took an input the model disables); and
`RefusalChangedState` (it did not take an input, and its state changed anyway).

In the testbed the signature is a struct (`harness::Signature`) with a fixed serialization:
JSON with the fields in the order above and each set sorted. Pin folders are named by a hash
of that text, so the same signature always names the same folder; it was a Debug string
before, which a renamed variant or field would silently move.

What is *not* in the signature, and why:

- **The line number.** Shrinking moves it. Truncation makes it the last line.
- **`seen` and `spec` values.** "Requiring the exact same failure output might be a bad idea
  when an assertion includes some input value" [TOB]. They are recorded beside the case.
- **The misses' states and arguments.** RFD0008 caps them (3 states, 8 argument lists),
  and RFD0015 says a witness names "a possible unsafe behavior, not necessarily the actual
  one".
- **Whether the trigger was a probe or a step.** A probe the implementation takes to a wrong
  state is the same bug as that input taken as a step, and the shortest case is often the
  step. For the same reason, an input the model enables that the implementation takes with
  the wrong effect is `Diverged`. Before this, `best` stopped one input over the shortest on
  two circular-buffer bugs.
- **Errors.** `trace` exit 150 and `max_states` reached are not a failure of any signature
  (RFD0013 calls them non-evidence); they stop the shrink with an error. A driver answers
  each input with `Took`, `Refused` or `Unsupported`, or fails with a `DriverError`
  (testbed PR 12): only `Refused` can make a `RefusedEnabled`, a driver error aborts the
  run, and an unsupported input shows nothing, neither a pass nor the same bug.

Because the miss sets are unions over the misses `trace` shows, and those are capped, a
shrink that changes arguments can move the trigger between `not_enabled` and `arguments`,
which both say the model doesn't take that input there. Settled 6 merges them.

`RefusedEnabled` is its own kind on purpose. If a guard is looser than the
implementation's real precondition, deleting inputs can reach a state where the
implementation refuses an input the model enables. That is a guard the model lacks, or a
bug of its own, and never the original bug. PropEr's tutorial shrinks to a rental by a user
whose account was already deleted for the same reason [PRT].

### The model check

A candidate is valid if the model takes its inputs in order. The shrinker writes a trace
whose first line is the implementation's observed initial state and whose other lines name
only an action and its arguments, and runs `spock trace`. RFD0008 allows a line to leave
out any field, so exit 0 means some behavior of the model takes those inputs in that order;
exit 14 at line *n* names the first input it doesn't take. This is RFD0016's strict-mode
line, used here before any replay rather than after one.

Shrinking also needs each input to pin one model state: if `most` (the largest set of
states a line could be in) is over 1, the shrinker stops with "the inputs leave the model in
N states at once". A model whose `any` leaves a choice the inputs do not name cannot be
shrunk input by input; such a model is refused (During implementation).

Each `spock trace` call costs about 80 ms, nearly all of it compiling the spec. A Paxos
`delete` shrink makes 3 to 33 of them.

### Passes

Every pass proposes candidates; each candidate is model-checked, and only a valid one is
replayed. Every candidate tried is cached by its inputs.

Every case is first cut after its trigger. Under a deterministic driver this can't change
the verdict, since RFD0008 fixes the states matched at line N from lines 1 to N alone; each
result is replayed once anyway, to catch a driver that isn't. Three variants remain:

- `delete`, the default: delete one input at a time, from the back, until a whole pass
  deletes none. The result is 1-minimal among model-valid deletions.
- `jump`, opt-in: the model jump (`spock reach`, below), then `delete`, until neither
  shortens the case.
- `best`, for pins: `delete`, and `delete` repairing (a candidate the model doesn't take is
  repaired by dropping each input it disables, then checked again, instead of rejected; see
  Rationale), keeping the shorter; then normalize. Normalizing
  deletes two neighbouring inputs at once, replaces one input with another input of the
  model (from the driver's list of every input, `Action::all()`), and renames an argument
  value throughout the case (`t2` to `t1`), each followed by `delete`. A rewrite is kept if
  the case gets shorter, or stays as short and comes earlier in `Action::all()`'s order. A
  rewrite that disables later inputs repairs (drops them); a trigger the model no longer
  takes hands the trigger to the input before it. This is TSTL's normalization [NORM].

`ddmin` (Zeller and Hildebrandt's [DD]), `repair` as a variant of its own, `best_jump`,
`jump_normalize` and the jump's `state` goal were built, compared (tables below and in the
testbed README) and removed: none reached a length the remaining three don't.

**Slippage.** A candidate that fails with another signature is never kept as the case. The
first candidate of each other signature is kept as a slipped case, cut at its own trigger:
the shrinker records it, and when pinning, shrinks and pins it as a bug of its own, as
Hypothesis keeps the other failures it meets [HM].

**Probe blame.** A probe's `spock trace` run holds every step so far, then the probe. When
it fails at a line before the probe's, an earlier step is what diverged, and the failure is
that step's, not the probe's.

The last `delete` pass of every variant also meets the nearby passing input: a deletion
the model takes and the implementation passes (`trace` exit 0, not a different failure).
The first one met is kept as the passing pin. Under `delete` it is one deletion from the
failing case; under `best` it is a deletion or a replacement one edit from the final case
when one passes (Slice 4), else the closest repairing met.

### Measured

All numbers are from `joshvera/conformance-testbed` main (83f3bd1), `cargo xtask shrink`,
with a `spock` built from fork branch `shrink` (e5fe759).

**Against the shortest failing input.** Five benchmarks have a known shortest failing input,
found by `harness::shrink::shortest`, a breadth-first search over every input sequence up to
that length. Three come from other libraries' test suites: `circbuf` and `memref` from
quickcheck-state-machine [QSM], and `unrelated` from Hypothesis's `UnrelatedCall` stateful
test, which asserts its 4-step shrunk case. `ring` is the circular buffer with capacity as
an argument. 20 seeds, probes at every state, up to 5 failing walks
shrunk per bug; cases that reach the shortest length:

| benchmark | bug | shortest | `delete` | `ddmin` | `repair` | `best` |
|---|---|---|---|---|---|---|
| ring | no-size-check | 3 | 2 of 5 | 2 of 5 | 3 of 5 | 5 of 5 |
| ring | full-is-empty | 2 | 2 of 5 | 2 of 5 | 2 of 5 | 5 of 5 |
| ring | bad-rem | 4 | 1 of 5 | 1 of 5 | 3 of 5 | 5 of 5 |
| ring | still-bad-rem | 5 | 2 of 5 | 2 of 5 | 3 of 5 | 5 of 5 |
| circbuf | full-is-empty | 2 | 1 of 5 | 1 of 5 | 1 of 5 | 5 of 5 |
| circbuf | bad-rem | 4 | 0 of 5 | 0 of 5 | 0 of 5 | 3 of 5 |
| circbuf | still-bad-rem | 5 | 3 of 5 | 3 of 5 | 3 of 5 | 5 of 5 |
| memref | logic | 2 | 5 of 5 | 5 of 5 | 5 of 5 | 5 of 5 |
| memref | race | 5 | 3 of 5 | 5 of 5 | 5 of 5 | 5 of 5 |
| unrelated | check-after-all-three | 4 | 2 of 5 | 2 of 5 | 2 of 5 | 5 of 5 |
| inbox | window-too-small | 5 | 0 of 4 | 3 of 4 | 4 of 4 | 4 of 4 |
| inbox | lookup-skips-last-slot | 5 | 0 of 5 | 1 of 5 | 2 of 5 | 2 of 5 |
| inbox | ring-wraps-to-one | 7 | 2 of 2 | 1 of 2 | 2 of 2 | 2 of 2 |
| inbox | remember-duplicates | 6 | 0 of 5 | 2 of 5 | 1 of 5 | 5 of 5 |
| inbox | ack-whole-batch | 2 | 5 of 5 | 5 of 5 | 5 of 5 | 5 of 5 |
| **all** | | | **28 of 71** | **35 of 71** | **41 of 71** | **66 of 71** |

`best` takes 0.2 to 4 s a case. Its 5 misses are each one input over the shortest, and each
needs two changes at once: a swap and a deletion that are each rejected alone. On the
circular buffers, normalizing also gives the published texts, with the published arguments
(`new(1) put(0) get put(0)`), where it reaches the shortest. On the inbox, 19 shrunk cases
are 6 distinct texts, one or two per bug; TSTL reports the same effect, 860 failing tests
normalizing to 22 [NORM].

**Against property-based testing libraries.** The inbox's 5 bugs, ported to Hypothesis 6.170
(`RuleBasedStateMachine`) and to proptest-state-machine on the same Rust inbox; 20 runs
each; shrunk lengths:

| bug | shortest | `best` | Hypothesis | proptest-state-machine |
|---|---|---|---|---|
| window-too-small | 5 | 5 | 5 (19 of 20) | not found |
| lookup-skips-last-slot | 5 | 5 to 6 | 5 to 7 | 7 to 10 (4 of 20 found) |
| ring-wraps-to-one | 7 | 7 to 9 | 7 (19 of 20) | not found |
| remember-duplicates | 6 | 6 | 6 (19 of 20) | 7 (1 of 20 found) |
| ack-whole-batch | 2 | 2 | 2 | 2 |

This comparison was run before the two fixes described under the signature (probe and
step as one bug, normalizing that repairs), which is why `ring-wraps-to-one` reads 7 to 9
here and 2 of 2 above. `best` is within two inputs of Hypothesis on every bug, shorter on
one and longer on one, and takes 60 to 120 implementation runs a bug against Hypothesis's
350 to 540. Each of ours also costs a `spock trace` call, and Hypothesis's runs are
in-process, so in wall-clock terms the two are close on a model this small.
proptest-state-machine finds 3 of the 5 bugs in 2,000 cases and shrinks them less. The
Hypothesis paper reports the trade a model check avoids: on TSTL action sequences, outputs
about 83% of delta debugging's size, for about 20 times the calls [HYP].

**Where it costs.** On the testbed's protocols `delete` is enough, and `best` is slow:

| model | `delete` | `best` |
|---|---|---|
| Paxos (`three_ballots`), 9 bugs | at or under the guard witness's length on every bug; 0.1 to 1.5 s | the same lengths but one (9 to 5); 2 to 27 s |
| Multi-Paxos (`small`, 144 inputs), `refuse-later-notice` | 17 to 11 inputs; 1.8 s | 11 to 12 inputs; 128 s |

Normalizing tries every input of the model at every position, so `best`'s cost grows with
`Action::all()`. The default is `delete`, and `best` once per bug, when pinning (Settled 1).

On Paxos, every bug is caught by some walk, including `refuse-skipped-ballot`, which only
RFD0016's every-input probes otherwise catch; its shrunk case is 2 inputs. The correct
implementations fail none of the walks, and the Paxos shrinks are identical on a rerun with
the same seeds. Two Multi-Paxos bugs (`peak-lowest-vote`; `lead-known-ballot`, which the
driver can't observe) are caught by no walk in 20.

### Pins

Goal-named pins (`ACTION.require1.json`) would collide across every walk that finds the
same bug, and RFD0016's rule that a pin is never overwritten would turn each rerun into an
error. Shrunk cases are therefore content-addressed under their signature
(`harness::pin`, testbed PR 7):

```
PINS/<kind>.<action>.<signature hash>/<case hash>.json       the failing input
PINS/<kind>.<action>.<signature hash>/<case hash>.pass.json  the nearby passing input
PINS/<kind>.<action>.<signature hash>/<case hash>.read.json  the read, and how the case was made
```

The hashes are 64-bit FNV-1a, stable across platforms and toolchains: the signature's of
its fixed serialization, the case's of the case file's bytes (and whether its last input is
a probe). A rerun that shrinks to the same case names the same files. Both inputs are bare
`[{action, args}]` arrays, so the replay that reads `--cover` witnesses reads them
unchanged; the trigger is the last input, tried as a probe when the read says `probe`.
The `.read.json` sidecar holds the signature, the `seen` and `spec` values that differed,
the edit from the case to its passing input (`deleted` or `replaced`), where the case came
from (spec, model, seed, walk settings, variant, and `slipped_from` for a slipped case),
and how many fresh replays reproduced both. A pin is refused unless all 3 replays show the
signature and the passing input passes all 3.

Files are created new. An identical file is left as it is; a different passing input or
read for a case already pinned (the same case reached from another walk) is reported as
kept, never written over. A shorter shrink of the same bug arrives as a new file under the
same directory, for review. The tests replay every pin: on the correct implementation the
failing case must pass, and under its seeded bug it must show its signature while the
passing input passes, which is `examples/README.md`'s acceptance rule.

**Golden pins.** One pin per seeded bug is committed (30, across the seven testbeds), and
`cargo xtask golden check` shrinks each again from its seed and fails on any byte
difference, so a change to the shrinker, `spock walk` or `spock trace` that changes what a
bug shrinks to shows in review. `delete` and `best` give the same case on 27 of the 30;
`best` is shorter on circbuf `still-bad-rem` (8 to 5), inbox `remember-duplicates` (9 to 6)
and Multi-Paxos `prepare-on-equal` (3 to 2). Walks that pick an action first moved the first
failing seed of two bugs (inbox `ring-wraps-to-one` 11 to 55, Paxos `vote-keeps-old-value` 9
to 36), so golden settings name their seeds.

RFD0016's `--pin DIR` has been replaced by `--cases DIR` (spock PR 35: case files with an
expectation per input, and a manifest). `reach --inputs` reads a case file as well as a bare
array (spock PR 48). Shrunk pins are still bare arrays; writing them as case files is the
next step.

### Model-guided jump

`spock check` counterexamples are shortest (RFD0001, RFD0003), and a walk wanders before it
fails. `spock reach` asks the model for shorter ways to the same place:

```
spock reach X.spock --inputs PIN [--model NAME] [--max-distinct N] --json
```

It replays the pin's inputs in the model, then searches breadth-first, for each place in
the case, for a shortest behavior to any state the rest of the inputs replays from, and
stops once it has them all. That behavior followed by the rest of the inputs is a behavior
of the model. (An earlier `--goal state`, the exact state the replay is in, gained nothing
on these models and is gone; `--goal rest` is still accepted.) Exit 0 when every place was
reached, 20 (the budget code, as `spock check`'s) when `--max-distinct` stopped the search first (`stopped: "max_distinct"`), and
150 with `refused.kind` `symmetry`, `constraints`, `not_taken` or `ambiguous` (an input the
model takes to two states), and `refused.at`, the input, for the last two. The memo of
which states the rest replays from is keyed on the whole state, not a hash.

The `jump` variant tries each such prefix, shortest first, as a candidate like any other:
kept only if the replay shows the same signature. Then `delete`, then jump again, until
neither shortens the case. No published tool does this, and it can't be trusted alone: the
bug may depend on implementation state the model doesn't hold (a cache, a counter, a
window's history), and the shortest path to the same model state can skip it.

Measured on the same 71 walks as above, cases that reach the shortest length:

| variant | reach the shortest | median candidates | median seconds |
|---|---|---|---|
| `delete` | 28 of 71 | 5 | 0.10 |
| `repair` | 41 of 71 | 5 | 0.13 |
| `jump`, `--goal state` only | 29 of 71 | 5 | 0.10 |
| `jump` | 50 of 71 | 5 | 0.14 |
| `jump`, then normalize | 65 of 71 | 43 | 1.01 |
| `best` | 66 of 71 | 64 | 1.38 |
| `best` with `jump` | 66 of 71 | 69 | 1.50 |

The exact state gains nothing: these models keep history (message sets, applied rows), so
every state a walk reaches is already at its shortest depth. The gain is all from `rest`,
which asks only for what the rest of the input needs. On the inbox, `jump` finds
`window-too-small`'s 5 inputs in 4 candidates where `delete` stops at 7. It adds nothing to
`best`, whose misses need two changes at once, and shortest-first can lose: one
`ring-wraps-to-one` walk ends at 9 where `delete` finds 7. On Paxos it gives `delete`'s
lengths, at 0.4 to 2.7 s a case against 0.1 to 1.3 s; on Multi-Paxos `refuse-later-notice`
both end at 11 to 12, `jump` with 15 candidates to `delete`'s 23, but 3.1 s against 1.9 s,
as each `spock reach` on `small` takes about a second.

## Drawbacks

- **The model is trusted as the validity check.** A guard looser than the implementation
  lets a shrunk case run into a precondition the implementation has and the model lacks.
  The `RefusedEnabled` kind keeps that from being reported as the original bug, but the
  shrink stops there.
- **The spec is compiled per candidate.** About 80 ms a `spock trace`. A batch or session
  mode would cut it (Future possibilities); nothing measured so far needs it.
- **Walks find what a uniform pick finds.** The two Multi-Paxos bugs no walk catches need a
  particular ballot ordering that uniform picks rarely make.
- **`best` scales with the model's inputs.** 128 s a case at 144 inputs.
- **Determinism is required.** The driver must reset to a fresh initial state and seed its
  own randomness from the case. A flaky implementation shrinks to noise.

## Rationale and alternatives

- **Shrink the inputs, not the seed.** Hypothesis shrinks the choice sequence and re-runs
  the generator, so every candidate is one the generator could make [HYP]. Here that would
  need a stable order of enabled actions across edits, which the seed contract refuses, and
  deleting an early choice changes what later choices mean. Concrete `{action, args}`
  lists keep an action's identity across deletions, are already what pins hold, and the
  model check is exact.
- **Repair inside `best`, not as a variant.** Rejecting a candidate whose deletion disables
  a later input is PropEr's way [PRS]. Repairing finds two-at-once deletions in one replay:
  repair alone reaches the shortest on 41 of 71 against deletion's 28. `delete` stays the
  fast default: on the protocols it reaches the same lengths with fewer `spock trace`
  calls, and `best` repairs when a case is pinned.
- **No ddmin.** On these inputs (under 60 steps) ddmin reached `delete`'s lengths with up
  to 3 times the candidates on Paxos. It won on the inbox, where two deletions at once are
  needed; `best`'s repairing covers that case, so ddmin was removed.
- **A coarse signature.** A signature with values would block most shrinks; Zeller and
  Hildebrandt's strict matching grew one minimized input from 2 to 60 characters [DD]. A
  signature without fields would let a shrink slip to another bug; on AVL mutant pairs TSTL
  measured about 30% slippage for plain reduction and 19% after normalizing [NORM]. Kind,
  action, miss kinds and fields is DEMi's "specific enough to separate distinct bugs, but
  general enough" [DEMI] in Spock's terms. Every benchmark so far has one seeded bug per
  implementation, so slipping to another bug has not been tested (During implementation).
- **A stable seed.** Making a walk stable across releases for an unchanged spec would
  freeze `next`'s successor order and the generator. Tests keep inputs instead.
- **Shrink in the model only.** `spock check` already gives the shortest witness to any
  state predicate. But a walk finds bugs through implementation history the model doesn't
  hold, and the shortest model path can drop it. The jump is a candidate, not the answer.

## Prior art

- **Stateful property-based testing** [PRS] [QSM] [PSM], **delta debugging** [DD]: see
  Rationale. Zeller and Hildebrandt's isolation of a failing input from a passing one by a
  minimal difference is the passing pin.
- **TSTL normalization** [NORM]: rewriting a failing test toward a canonical form, which
  applies even to 1-minimal tests.
- **Distributed systems.** STS and DEMi run ddmin over external events, keeping candidates
  valid with hand-written rules [DEMI]; DEMi lands at a median 1.6 times the hand-found
  optimum. SandTable and Mocket keep tests short by searching the spec breadth-first, and
  do not shrink [ST] [MO]. Groce's closest successful execution explains a counterexample
  by the nearest run that passes [GRO], which is the passing pin.

## Unresolved questions

### Settled (by Josh Vera, 2026-12-06)

1. **Which variant by default.** Settled, then revised (5/5 plan, Phase 5): `delete` shrinks
   in the test loop, `jump` is opt-in, and `best` shrinks a case once per bug, when writing
   its pin. `jump` was the default for a day: it reaches the shortest on 50 of 71 small-model
   walks against `delete`'s 28, but on every Paxos and Multi-Paxos case it ended at
   `delete`'s length at about 1.6 times the time. `best` gets 66 of 71, but takes 128 s
   against `delete`'s 2 s a case on Multi-Paxos.
2. **The shape of the jump.** Settled, (a): `spock reach`, a command of its own, beside
   `spock walk`:

   ```
   spock reach X.spock --inputs PIN [--model NAME] [--max-distinct N] --json
   ```

   - It reads a pin, a bare `[{action, args}]` array or a case file (spock PR 48), and
     prints, for each place in it, a shortest behavior as `spock check --json` writes a
     trace, so a jump's prefix is a pin too.
   - Each place's target is any state the rest of the inputs replays from. The exact state
     (`--goal state`) gained nothing on these models and was removed.
   - A `--max-distinct` stop keeps what it reached: the places it didn't reach are `null`,
     `complete` is false, and the exit code is 17, so a caller can't take it for a full
     answer.
   - It refuses a model with a symmetry, whose shortest behavior is to a class of states,
     a model with constraints, and inputs the model doesn't take or takes to two states.
   - It stays separate from `walk`, which takes a seed and no inputs; both are ways to get
     inputs from a model, and neither needs `check`'s search of the whole state space.

   The alternatives were a `spock check` option taking a pin as its goal, and a generated
   seek model per place. A seek model needs one model and one search per place where
   `reach` answers every place in one search, and "a state the rest of the inputs replays
   from" is not a state predicate a seek model can write. A `check` option would give
   `check` a second kind of goal with its own output.

3. **How a walk picks.** Settled, (b): uniformly among the actions with a move, then among
   that action's moves, so an action with many arguments isn't picked more often for it.
   (a), uniformly among the successors, was the first version.

4. **Where shrinking lives.** Settled, (a): beside the driver, as spock-pin lives beside
   `spock check`. A harness drives the implementation in process and calls `spock walk`,
   `spock trace` and `spock reach`. The alternative, a `spock shrink` command running the
   driver as a subprocess, needs an inputs-in, observations-out driver protocol that RFD0013
   doesn't have (it specifies a subprocess contract for `spock trace` only). The shrinker
   moves to a crate when a second driver, a non-Rust one or a process, needs it.
5. **How walks are exposed.** Settled, (a): `spock walk`, a command of its own, as `reach`
   is. A walk has no goal, runs one worker over one path, and has its own refusals and seed
   contract, none of which fit `--cover`'s goal, witness and case-file output. RFD0008 is to
   state, for a model without `hidden` actions, two things the shrinker relies on: a line
   naming only an action and its arguments asks whether the model takes that input there,
   and the report's `most`, the largest number of states any line of the run could be in, is
   a stable field. With hidden actions, unlogged steps may sit between lines, and neither
   holds as a check of one input.
6. **What "the same bug" is.** Settled, (a): the kind, the trigger's action, the kinds of
   misses with `not_enabled` and `arguments` merged, and the top-level fields that differ.
   Under `--require-all-fields`, `spock trace` reports a difference at the whole top-level
   field, so full `differences[].path`s, the alternative, equal (a) on every testbed case;
   finer paths appear only under partial observation, which is out of scope, and would tie
   the signature to how a driver encodes observations. Values are recorded in the read, not
   matched, and a shorter input showing another signature is kept as its own case (Passes,
   Slippage). The merge, `not_taken` (testbed PR 16), re-hashed the 7 golden pin folders
   whose signature had either kind, and it shortened two of them: the two kinds had been
   blocking shrinks, and `delete` now takes Paxos `propose-twice` from 9 to 5 inputs and
   Multi-Paxos `prepare-on-equal` from 4 to 3.
7. **Pins a shorter shrink supersedes.** Settled, (a): every pin is kept, and a person
   deletes the longer one when reviewing the shorter. Pins are created new and never
   overwritten, as RFD0016's settled Q5 keeps cases, and a run pins each signature once, so
   a directory grows slowly. The shrinker doesn't delete (the alternative) because a
   signature is a symptom class: one directory can hold different faults (four inbox bugs
   share one), and a shorter case under the same signature may be another bug's only pin.

Questions 4 to 7 were settled by Josh Vera on 2026-12-06, on the recommendations above,
after an independent review approved each.

### During implementation

- **Slippage.** Run two seeded bugs in one implementation and count shrinks that end at
  the other bug's signature. Run (Dec 6, `cargo xtask shrink A+B`, 20 walks a pair,
  `delete` and `best`): every pair of the ring's and the inbox's mutants that can be seeded
  together, 15 pairs. The signature separates the two bugs in 9: one bug of the pair has a
  signature of its own (ring `no-size-check` takes a disabled `put`; inbox
  `ack-whole-batch` moves `cursor`), and slipped cases land on each side. In the other 6
  the two bugs have the same signature alone, so nothing tells them apart: ring
  `full-is-empty`, `bad-rem` and `still-bad-rem` all diverge at `put` on `items`, and
  inbox `window-too-small`, `lookup-skips-last-slot` and `remember-duplicates` all diverge
  at `poll_ok` on `applied` (a row applied twice). `bad-rem` and `full-is-empty` even
  show the same values (`items` seen `[]`, spec `[0]`). These are different faults with one
  symptom, and no signature built from what `spock trace` observes can separate them; a
  shrink between them keeps the symptom, which is what the pin is for. The signature is a
  symptom class, not a fault identity (Settled 6): finer paths wouldn't separate these
  pairs either, since under full observation `trace` reports differences at top-level
  fields.
- **Several model states.** The model check needs each input to pin one state; a model
  where it doesn't is refused, naming the input. None of the seven testbed models needs
  more.
- **Reliability.** Settled at K = 3 for in-process drivers: a pin is written only when 3
  fresh replays show the signature and the passing input passes all 3.
- **Walk length.** Default `--steps 50`; every model tried stops on its own before that.

### Out of scope

- Shrinking RFD0008 logs and RFD0015 monitor traces.
- Models with `hidden` actions, and partial observation: RFD0016's strict mode refuses
  them, and a witness through hidden steps names a possible behavior, not the one the
  implementation took (RFD0015).
- Concurrent drivers.

## Rollout

| Slice | What | Where | Status |
|---|---|---|---|
| 1 | `spock walk` | fork branch `shrink` | built (aec3ef7, merged with `test-generation` at e5fe759) |
| 2 | Failure signature, replay of a case | testbed `harness` | built (testbed PR 2) |
| 3 | `truncate`, `delete`, `ddmin`, `repair`; `cargo xtask shrink` | testbed `harness::shrink` | built (testbed PR 2); `ddmin` and `repair` cut in Phase 5 |
| 4 | Pins: failing, passing, read; golden pin per seeded bug | testbed `harness::pin`, `cargo xtask golden` | built (testbed PR 7); 30 golden pins (PR 14) |
| 5 | `best`: normalization; benchmarks with known shortest inputs | testbed | built (testbed PRs 2 and 4) |
| 6 | `spock reach`, the `jump` variants | fork branch `shrink` (spock#12), testbed PR 6 | built; `jump` alone kept, opt-in |
| 7 | This RFD | `test-generation` | accepted |

`walk` and `reach` are on `test-generation` (spock PR 26); a `shrink-goldens` CI job
replays the golden pins of ring, inbox and one Paxos bug (spock PR 37). The
shrinker stays in the testbed until a second driver (a non-Rust one, or a process) needs it;
then it moves to a crate beside RFD0016's driver code.

Next: shrunk pins written as case files (`--cases`), which `reach --inputs` already reads.

Deferred: a `spock trace` batch or session mode for the model check (only if its 80 ms a
call dominates); dropping disabled inputs inside `trace` (only if repair's extra calls
dominate); a driver-process protocol for a `spock shrink` command; and the full 12-bug
Multi-Paxos table (2 of its bugs have golden pins).

## Future possibilities

- **Walks that seek coverage.** Pick a walk's next step to reach model states or guards no
  earlier walk reached, as ModelFuzz keeps schedules that reach new model states [MF].
  RFD0016's `--cover` results are the goals.
- **A prefix then a shortest suffix.** RFD0016's future strategy: walk, then ask for the
  shortest path from the walk's last state to a guard's goal. The two Multi-Paxos bugs no
  walk catches are where to try it.
- **In process.** A `trace::Session` that checks a candidate without compiling the spec
  again, through RFD0016's `spock_drive` crate.
- **Explaining the read.** Elle reports the minimal transactions that witness an anomaly
  and explains each edge in prose; a read could say which guard or update the field's
  value comes from.

## References

- [DD] A. Zeller, R. Hildebrandt. Simplifying and Isolating Failure-Inducing Input. IEEE
  TSE 28(2), 2002.
- [NORM] A. Groce, J. Holmes, K. Kellar. One Test to Rule Them All. ISSTA 2017.
- [HYP] D. R. MacIver, A. F. Donaldson. Test-Case Reduction via Test-Case Generation:
  Insights from the Hypothesis Reducer. ECOOP 2020.
- [HM] D. R. MacIver. When multiple bugs attack. hypothesis.works, 2018.
- [PRS] PropEr, `proper_statem`. https://proper-testing.github.io/apidocs/proper_statem.html
- [PRT] PropEr tutorial: PropEr testing of generic servers.
- [QSM] quickcheck-state-machine, `test/CircularBuffer.hs` and `test/MemoryReference.hs`;
  after J. Hughes, Testing the Hard Stuff and Staying Sane, 2014.
- [PSM] proptest-state-machine. The proptest book, "State machine testing".
- [DEMI] C. Scott et al. Minimizing Faulty Executions of Distributed Systems. NSDI 2016.
- [TOB] Trail of Bits. Test-case reduction. 2019.
- [GRO] A. Groce et al. Error Explanation with Distance Metrics. STTT 8(3), 2006.
- [HGW] M. Heimdahl, D. George, R. Weber. Specification Test Coverage Adequacy Criteria =
  Specification Test Generation Inadequacy Criteria? HASE 2004.
- [ST] SandTable: Scalable Distributed System Model Checking with Specification-Level State
  Exploration. EuroSys 2024.
- [MO] D. Wang et al. Model Checking Guided Testing for Distributed Systems (Mocket).
  EuroSys 2023.
- [MF] E. B. Gulcan, B. K. Ozkan, R. Majumdar, S. Nagendra. Model-guided Fuzzing of
  Distributed Systems. arXiv:2410.02307.
- [#46] leostera/spock#46: per-line field gate.
