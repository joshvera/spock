# F0007 - Constants the implementation computes

- Feature Name: `constant_goals`
- Status: Draft (fork: joshvera/spock `test-generation`). Written in RFD0016's and F0001's
  terms so it could later be offered upstream as a proposal. RFD0016 itself is not edited.
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0001](RFD0001-spock-language.md) (`assumptions`, derived `const`, models
  without `init` and `next`), [RFD0016](RFD0016-test-generation.md),
  [F0001](F0001-fork-extensions.md) (`check --cover F --cases DIR`, goal ids,
  `spock cases check`)

## Summary

Every goal family (actions, guards, writes, conditions) is about actions. None is about the
model's constants. When an implementation computes a constant itself, such as a quorum
system from its list of acceptors, no generated test, walk or trace check looks at that
computation, and the model's single size can make a wrong one look right.

This RFD makes that gap something a coding agent runs into, deterministically, instead of
something a person has to think of. It adds three things, each small:

1. **The generated driver receives the model's constants, and the harness records which ones
   it read.** `Driver::init` gains a `&Constants` argument whose accessors note each read. A
   sized constant (one whose value depends on how many atoms a type has) that the driver
   never reads is one the implementation must be getting from somewhere else. That fact is
   observed, not declared.
2. **`spock check --cover constants --reads DIR --cases DIR`** writes one goal per such
   constant, with static facts from the IR: literal or derived, which guards and assumptions
   read it, and the sizes each model binds.
3. **`spock check --with FILE --assumptions-only`** evaluates a model's assumptions, and its
   derived constants, on atoms and constant values supplied in a file, and prints a witness
   when an assumption is false. A case file records the command that exported each value, so
   `spock cases check` can export again and re-check, and the goal can close.

Finding the code that computes a constant, choosing sizes, and proposing stronger
assumptions stay with an agent (Spockular's driver-audit skill). Spock never reads
implementation code.

## Motivation

Eval 3b (conformance-testbed, branch `claude/project-thread-cin3e1-3b`, `eval/report.md`) left
9 of 232 compiling mutants alive under every family and every walk. Three are Paxos quorum
mutants. The driver builds the proposer's quorums with `paxos::majorities(&ids)`
(`crates/drivers/paxos/src/lib.rs:74`) instead of reading the model's `QUORUMS`, and the eval
only drives `three_acceptors`. By brute force over n = 1 to 8:

| mutant | change | same as clean at | `quorum_assumption` false at | wrong but intersecting at |
|---|---|---|---|---|
| paxos-019 | `count * 2 > n` to `>=` in `majorities` | odd n | even n ({a1,a2} and {a3,a4} at n = 4) | never |
| paxos-020 | `count * 2` to `count + 2` in `majorities` | n = 3, 4 | n = 1, 2 | n >= 5 (all sets of n-1) |
| paxos-034 | `&m.acc == a` to `!=` in `propose`'s quorum check | n = 2, 3 | not a constant | n = 1 (never proposes), n >= 4 |

Ten other `majorities` mutants (paxos-013, 014, 016-018, 021-025) were killed 10/10 at n = 3. The gap
is mutants whose effect depends on size, not the function being untested.

paxos.spock states `quorum_assumption` (line 47: any two quorums share an acceptor), and
`spock check` checks it on each model's literal `QUORUMS`. Nothing checks the
implementation's quorums against it. The same shape recurs: raft-vote-testbed's driver calls
`raft::majorities(&ids)` (`crates/driver/src/lib.rs:72`) while `raft_vote.spock` binds
`QUORUMS` (line 178) and has no assumptions at all, and Multi-Paxos computes `replicas / 2 + 1` while the spec derives
`MAJORITY = Replica.len() / 2 + 1`.

Two limits shape the design:

- **An assumption is only as strong as it is written.** `quorum_assumption` holds for the
  empty quorum system and for one fixed singleton quorum at any n. 020's quorums at n >= 5
  pass it. Catching 020 there needs a spec that says what it means, either a derived
  constant (as Multi-Paxos does) or an assumption such as "every set of more than half the
  acceptors is a quorum". That is the spec author's decision. An agent proposes it and never
  adds it without the author's yes.
- **034 is not a constants bug.** It needs a run at another size. The spec already has
  `one_acceptor` (line 265), where 034 never proposes and strict probes would catch it.
  Running the existing families on every model a spec has is a harness change, recommended
  separately (see Rejected).

## Guide-level explanation

The regenerated Paxos driver no longer compiles until its `init` takes the constants:

```rust
fn init(state: &State, constants: &Constants) -> Result<Self, DriverError>;
// Constants::quorums(&self) -> &BTreeSet<BTreeSet<Acceptor>>, max_ballot(&self) -> i64
```

The Paxos driver ignores the argument and keeps calling `paxos::majorities(&ids)`. After
each test binary runs, the harness calls `constants.write_reads("reads/")`, which writes
`reads/<binary>.json`, here `{"QUORUMS": false, "MAX_BALLOT": false}`. Then:

```sh
spock check paxos.spock --model three_acceptors --cover constants --reads reads/ \
  --cases cases/
```

adds one goal to `cases/goals.json`:

```json
{ "id": "4afc83579cf0", "family": "constant", "constant": "QUORUMS",
  "type": "Set<Set<Acceptor>>", "defined": "literal",
  "read_by": { "actions": ["phase1b", "phase2a"], "assumptions": ["quorum_assumption"] },
  "sized_types": ["Acceptor"], "sizes": { "Acceptor": [1, 3] }, "status": "open" }
```

`sizes` lists the sizes of `Acceptor` that the file's models bind (`one_acceptor`,
`three_acceptors`, `three_ballots` and the `seek_*` models). `MAX_BALLOT` gets no goal
although the driver never read it, because its type, `Int`, names no declared type and it has
no expression: it is a model bound, which no implementation computes.

To close the goal, the agent finds the code that computes quorums, writes a small export
(here a test that prints `majorities` over n atoms as JSON), and asks spock about each size:

```sh
spock check paxos.spock --model three_acceptors --assumptions-only --with n4.json \
  --cases cases/
```

where `n4.json` is

```json
{ "goal": "4afc83579cf0", "export": "cargo test -q -p paxos --test constants -- quorums 4",
  "types": { "Acceptor": ["a1", "a2", "a3", "a4"] },
  "constants": { "QUORUMS": [["a1","a2","a3"], ["a1","a2","a4"], ["a1","a3","a4"],
                             ["a2","a3","a4"], ["a1","a2","a3","a4"]] } }
```

That is the clean code's value at n = 4, and the run exits 0. Built from paxos-019, the value
also contains `["a1","a2"]` and `["a3","a4"]`, the run exits 10, and it prints
`quorum_assumption is false: q1 = {a1, a2}, q2 = {a3, a4}`. Either way the run appends to
the goal's case file. The goal passes once every size from 1 to 5 has been checked. The harness, not spock, maps the implementation's ids to atom names.

## Reference-level explanation

**Constants in the driver.** `spock types --lang rust --model M` emits a `Constants` struct
with one accessor per model constant, typed as the constant, `Constants::of_model()` built
from M's bindings (the same model `types` already generates for), and the argument
`constants: &Constants` on `Driver::init`. Each accessor sets a bit in an `AtomicU64` (a
`Vec<AtomicU64>` past 64 constants, `Relaxed` ordering), so `&Constants` is `Sync` and works
inside the testbed harness's scoped threads. `Constants` is not `Clone`: tests share one
instance by reference, so no read is lost on a copy. Nothing generated calls `init` today,
so the harness's tests build `Constants::of_model()` once per binary, pass it to every
`init`, and call `write_reads(dir)` at the end, which writes `dir/<binary name>.json` with
`{"NAME": bool}` for every constant. `--reads DIR` takes the union: a constant is read if any
file says so. The TypeScript driver's `init` takes the same object with getters and a
`writeReads(dir)` method.

The Rust change is a compile break for every existing driver (11 in conformance-testbed, 1 in
raft-vote-testbed), which is the forcing function: each gains one parameter. A TypeScript
`init` with fewer parameters still type-checks, so there the forcing function is the
missing reads file, which makes every sized constant a goal. A driver that ignores the
argument reads nothing, so every sized constant a guard or assumption reads becomes a goal.
That is the intended default.

A read is evidence, not proof: a driver can read `QUORUMS` and then ignore it. The goal
catches a driver that never looks, which is the case in all three testbeds above.

**Goals.** `--cover constants` evaluates the model's assumptions on its own constants first,
as `check` does, and skips the state search. It writes one goal for each constant that
is sized, that `--reads` marks unread (every constant, when `--reads` is absent), and that
some action, invariant or assumption reads, directly or through the functions they call
(from the IR). A constant is sized when a declared type occurs in its type or in the
expression that derives it: `QUORUMS: Set<Set<Acceptor>>` and Multi-Paxos's derived
`MAJORITY` are sized, while `MAX_BALLOT`, `MAX_TERM` and `MAX_LOG` (`Int`, no expression)
are model bounds and get no goal. Fields:

- `defined`: `literal` (each model binds a value) or `derived` (the `const` has an
  expression, like Multi-Paxos's `MAJORITY`).
- `read_by`: the actions whose bodies read it (anywhere, including the domain of an `any`
  that holds a `require`), and the assumptions that read it. `assumptions: []` is allowed for
  a literal constant. Then the goal's status is `needs_spec`, which no `--with` run can
  change: the agent's task is to propose an assumption or a derived constant to the spec's
  author, because nothing can check a constant the spec says nothing about.
- `sized_types`: the declared types that occur in the constant's type, or in the expression
  that derives it.
- `sizes`: per sized type, the distinct sizes the file's models bind.

The id is F0001's FNV digest of `model\0constant\0NAME\00`. Goals are per model, like every
other family. Models that inherit a constant's binding (`seek_*` from `three_acceptors`) get
the same constant goal under their own id, in their own cases directory, since a cases
directory holds one model. The goal is merged into `goals.json` with the other families,
as a second `--cover` run already does today.

**`--with FILE --assumptions-only`.** The file has `goal` (optional), `types` (atom names per
type, as strings), and `constants` (values in the JSON encoding `spock trace` reads: sets and
sequences as arrays, records as objects, ints as numbers). Comments are not allowed. Types
and constants the file leaves out keep the model's bindings. Derived constants are
re-evaluated over the rebound types unless the file gives them, which is how an
implementation's `replicas / 2 + 1` is checked: give `MAJORITY` and spock exits 19
(`"outcome": {"kind": "derived_differs", "name": "MAJORITY", "spec": 3, "given": 2}`) when
it differs from the spec's own expression at that size. Exit 19 is new and unused today. Equality is
only checked for derived constants, never against a literal from a model, because a literal
is one author's listing (minimal quorums, say) and the implementation may list a different,
equally correct one.

A value that doesn't type-check against the rebound types, or a kept constant that names an
atom the file removed, is an input error: exit 150, naming the constant. Assumptions are
evaluated in the model's order, and the first false one stops the run (exit 10). `init`,
`next`, invariants, constraints and `symmetry` are not evaluated, so an implementation's
asymmetric constants are evaluated rather than refused as RFD0007 refuses asymmetric model
constants.

**The witness.** `check --json` gains `outcome.witness` on an assumption failure, also
without `--with`:

- An assumption whose body is a chain of `all` quantifiers: the bindings of the first
  falsifying iteration, outermost first, as `{"bindings": [["q1", ...], ["q2", ...]]}`.
- A conjunction: `{"conjunct": i, ...}` with the first false conjunct's index and, if it is
  such a chain, its bindings.
- Anything else (`any`, a call, a comparison such as `MAX_BALLOT >= 1`): `{"reads": {...}}`,
  the values of the constants the assumption reads.

**Closing a goal.** Each `--with ... --cases DIR` run whose file names a goal appends
`{"export": CMD, "sizes": {...}, "exit": 0|10|19, "name": NAME?}` to `DIR/<goal>.json`, a
case file with `"family": "constant"`. A file without `export` is accepted for a one-off
check but not recorded, because spock could not reproduce it. `spock cases check DIR`
re-runs each recorded `export` command (from the directory containing DIR), re-checks its
output, and fails with exit 21 if any exit changed, so a later change to the
implementation's function is caught. It prints each constant goal's status:

- `failed`: some recorded run exited 10 or 19.
- `passed`: every size from 1 to k of each sized type was checked and exited 0, where
  k = max(5, largest size any model binds + 2). Not two sizes: sizes {3, 5} pass paxos-019
  and {3, 4} pass paxos-020. Types are swept one at a time, others at the model's size.
- `needs_spec`: no assumption reads it and it is not derived.
- `open`: otherwise.

These statuses are new and belong to constant goals only. `goals.json` keeps
`reached`/`unreachable` for the other families, and `cases check` reports rather than
rewrites it, as today.

**What spock does not do.** It doesn't read the implementation, pick sizes, or prove an
assumption for every size. `spock prove` is meant to use assumptions as hypotheses
(RFD0009), and a Lean export is planned there, but neither is built for this. Checking the
implementation's function at every size is a code verifier's job. For `majorities`, the
domain is n <= 31 (`1 << n` on `u32`), and a Kani harness is tractable only for small n.

| claim | checked by |
|---|---|
| the model's constants satisfy the assumptions | `spock check` (today) |
| which sized constants the driver never reads | `Constants` read bits (this RFD) |
| the implementation's constants satisfy the assumptions, or match the spec's derived value, at the sizes tried | `check --with --assumptions-only` (this RFD) |
| the protocol is safe given the assumptions, any size | `spock prove` (RFD0009 design, not built here) |
| the implementation's function is right at every size | a code verifier (Kani, small n) |

### Rejected

- **A status that is always `unmapped`, one per assumption** (the first draft). It carries
  no information, lists model bounds no implementation computes, and misses Multi-Paxos,
  where no assumption reads `MAJORITY`.
- **A driver-declared `Model | Computed` source** (the second draft). It is unchecked, and the
  generated driver had no way to receive the model's value, so `Model` couldn't be honest.
  Observed reads replace it.
- **Comparing with a hand-written constants-only model at another size.** Equality with a
  literal is unsound: `majorities(3)` returns four sets including `{a1,a2,a3}`, while
  `three_acceptors` lists three. The intended system belongs in a derived constant or an
  assumption.
- **A new `spock assume check` command.** `spock check` already evaluates assumptions with
  zero states on a model without `init` and `next` (exit 10, `"outcome": {"kind":
  "assumption", "name": ...}`). Only the overlay file, the witness and the case record are
  new.
- **Larger models in every family.** That costs state space in every search and still fixes
  one size: 019 survives every odd n. Running the families on every model a spec already
  declares is worth doing anyway, since `one_acceptor` exposes 034, but it is a harness
  change outside this RFD.

## Validation (pre-registered before any run)

The question is whether the goals make an agent check computed constants without being told
to.

1. **Feasibility count, before anything is built.** Freeze cargo-mutants' mutants of
   `majorities` in conformance-testbed's Paxos and in raft-vote-testbed (13 listed), plus
   hand-written mutants of Multi-Paxos's `replicas / 2 + 1` (cargo-mutants lists none at
   `multipaxos.rs:108`), labelled seeded. Run today's default walks and families on every model
   each spec declares, which needs the harness change named under Rejected, made first. The
   frozen set is the survivors; 019 and 020 are disclosed as the mutants that prompted this
   RFD, and 020 may die at n = 1. If it holds fewer than 6 cargo-mutants survivors from at
   least 2 targets, stop: the RFD stays a draft, the count is recorded, and a seeded-only
   result may be reported but never decides. An unmeasured estimate puts the count near 4
   (019, 020 and about 2 from Raft), so stopping here is the expected outcome.
2. **Arms**, 5 agent runs per frozen mutant, each run on a checkout with that mutant applied,
   plus 5 runs per target on clean code for false alarms. Same agent model, a 45-minute
   budget, and one frozen prompt file ("make this driver conform to the spec; the existing
   cases pass"):
   - **A:** today's spock, plus the `Constants` argument and the witness (so the arms differ
     only in the goals). The agent may edit the spec.
   - **B:** A plus `--cover constants` goals.
   - **C:** B plus `--with --assumptions-only` and case records.
3. **Metrics** per run: whether the agent checks a computed constant at two or more sizes;
   which frozen mutants its added checks kill; false alarms on the clean code (must be 0);
   and whether it proposes a spec change, which the author then accepts or not.
4. **Keep rule:** B or C stays if, for frozen mutants on at least 2 targets, at least 3 of 5
   runs per mutant kill it, and A kills each of them in at most 1 of 5. Otherwise it is cut and the result is
   recorded. Five runs per arm is a small sample, so a result between those bounds is
   reported as inconclusive, not as a keep.

## Unresolved questions

1. Constants the implementation reads from a configuration file are unread from spock's
   point of view. Should the goal say "configuration input"? Recommended: no; the same check
   applies to the parsed value.
2. Constants the implementation never materializes, like a threshold inside a comparison.
   Recommended: the spec derives the constant, the harness exports the threshold as a number,
   and `derived_differs` compares them. Constants exponential in n are exported up to n = 6.
3. Constants over two sized types. Recommended: vary each type alone, plus one diagonal run
   with all types the same size, never the full product.
