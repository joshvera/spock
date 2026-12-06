# F0007 - Constants the implementation computes

- Feature Name: `constant_goals`
- Status: Draft (fork: joshvera/spock `test-generation`). Written in RFD0016's and F0001's
  terms so it could later be offered upstream as a proposal. RFD0016 itself is not edited.
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0001](RFD0001-spock-language.md) (`assumptions`, models without `init` and
  `next`), [RFD0009](RFD0009-contracts-and-proofs.md) (assumptions in `spock prove`),
  [RFD0016](RFD0016-test-generation.md), [F0001](F0001-fork-extensions.md) (`check --cover
  F --cases DIR`, goal ids, `spock cases check`)

## Summary

Every goal family (actions, guards, writes, conditions) is about actions. None is about the
model's constants. When an implementation computes a constant itself, such as a quorum
system from its list of acceptors, no generated test, walk or trace check looks at that
computation, and the model's single size can make a wrong one look right.

This RFD makes that gap something a coding agent runs into, deterministically, instead of
something a person has to think of:

1. **Drivers declare where each constant comes from.** `spock types` emits, for every model
   constant, a `constant_source` the driver must answer: `Model` (the driver hands the
   implementation the model's value) or `Computed` (the implementation derives its own).
   The Rust method has no default, so a new driver doesn't compile until someone decides.
2. **`spock check --cover constants --cases DIR`** writes one goal per `Computed` constant,
   naming the assumptions that read it. A constant the driver takes from the model needs no
   goal: `spock check` already checks the model's value.
3. **`spock check --with FILE --assumptions-only`** evaluates a model's assumptions on
   constants and atom sets supplied in a file, at any size, and prints a witness when one
   is false. That is the only new evaluation. Everything else it needs, `spock check`
   already does.

Finding the code that computes a constant, choosing sizes, and proposing stronger
assumptions stay with an agent (a Spockular skill). Spock never reads implementation code.

## Motivation

Eval 3b (conformance-testbed, branch `claude/project-thread-cin3e1-3b`, `eval/report.md`) left
9 of 232 compiling mutants alive under every family and every walk. Three are Paxos quorum
mutants. The driver builds the proposer's quorums with `paxos::majorities(&ids)` instead of
reading the model's `QUORUMS`, and the eval only drives `three_acceptors`. By brute force
over n = 1 to 8:

| mutant | change | same as clean at | `quorum_assumption` false at | wrong but intersecting at |
|---|---|---|---|---|
| paxos-019 | `count * 2 > n` to `>=` in `majorities` | odd n | even n ({a1,a2} and {a3,a4} at n = 4) | never |
| paxos-020 | `count * 2` to `count + 2` in `majorities` | n = 3, 4 | n = 1, 2 | n >= 5 (all sets of n-1) |
| paxos-034 | `&m.acc == a` to `!=` in `propose`'s quorum check | n = 2, 3 | not a constant | n = 1 (never proposes), n >= 4 |

paxos.spock already states `quorum_assumption` (any two quorums share an acceptor). `spock
check` checks it on the model's literal `QUORUMS`, and `spock prove` uses it as a hypothesis
for any size (RFD0009). Nothing checks the implementation's quorums against it.

The table also shows two limits:

- **An assumption is only as strong as it is written.** `quorum_assumption` holds for the
  empty quorum system and for one fixed singleton quorum at any n. 020's quorums at n >= 5
  pass it. Catching 020 there needs a spec that says what it means, for example
  `all q in QUORUMS { 2 * q.len() > Acceptor.len() }` together with "every such set is a
  quorum". That is a decision for the spec's author. An agent can propose it, but never adds
  it without the author's yes.
- **034 is not a constants bug.** It needs a run at another size. The spec already has
  `one_acceptor`, where 034 never proposes and strict probes would catch it. The driver and
  the eval only use `three_acceptors`. Running the existing families on every model a spec
  has is a harness change, not a spock feature, and is recommended separately (see
  Rejected).

## Guide-level explanation

The generated Rust driver gains one required method:

```rust
fn constant_source(name: ConstantName) -> ConstantSource; // Model | Computed
```

The Paxos driver answers `Computed` for `QUORUMS` and `Model` for `MAX_BALLOT`. Then:

```sh
spock check paxos.spock --model three_acceptors --cover constants --cases cases/ \
  --sources sources.json
```

`sources.json` is what the harness writes from `constant_source`. The run writes
`cases/goals.json` with one goal:

```json
{ "id": "9c41d07e2a10", "family": "constant", "constant": "QUORUMS",
  "type": "Set<Set<Acceptor>>", "assumptions": ["quorum_assumption"],
  "sized_types": ["Acceptor"], "status": "open" }
```

`MAX_BALLOT` gets no goal, because the driver passes the model's value. That leaves out
model bounds such as `max_ballot_assumption` and `value_nonempty`, which no implementation
computes. A constant with no declared source is a goal too, with status `undeclared`, so an
old driver still shows the gap.

To close the goal, the harness asks the implementation for its value at several sizes and
asks spock about each one:

```sh
spock check paxos.spock --model three_acceptors --assumptions-only --with n4.json
```

```json
// n4.json: atom sets and the implementation's constants, in model JSON
{ "types": { "Acceptor": ["a1", "a2", "a3", "a4"] },
  "constants": { "QUORUMS": [["a1","a2"],["a1","a3"],["a1","a4"],["a2","a3"],
                             ["a2","a4"],["a3","a4"],["a1","a2","a3"], "..."] } }
```

On paxos-019 this exits 10 (RFD0001's assumption code) and prints
`quorum_assumption is false: q1 = {a1, a2}, q2 = {a3, a4}`. On the clean code it exits 0 at
every size. The harness, not spock, maps the implementation's acceptor ids to the atom names
in the file.

## Reference-level explanation

**Sources.** `spock types --lang rust` emits `ConstantName` (one variant per model constant)
and `ConstantSource { Model, Computed }`, plus a required `constant_source` in `Driver`. The
TypeScript driver gets the same as a required member. The harness serializes the answers as
`{"QUORUMS": "computed", ...}` and passes them with `--sources FILE`. Without `--sources`,
every constant is `undeclared`.

**Goals.** `--cover constants` needs no state search. It writes one goal for each constant
that is `computed` or `undeclared`, listing the assumptions that read it (directly, or
through the functions they call, from the IR). The id is the FNV digest F0001 uses, over the
model, the family `constant` and the constant's name. A computed constant that no assumption
reads still gets a goal, with `assumptions: []`. The skill's task there is to propose an
assumption, because nothing can check a constant that has none. The statuses are `open` and
`undeclared`. `spock cases check` treats a constant goal as needing a `--with` run and never
reports it passed by itself.

**`--with FILE --assumptions-only`.** The file gives the atoms of any number of types, and
values for any constants, in model JSON (the encoding `spock trace` reads). The model's
other types and constants keep their values. Every constant must type-check against the
rebound types. A kept constant whose value names an atom the file removed is an input error
naming it, never a false assumption, and never exit 10. Assumptions are evaluated in the
model's order. The first false one stops the run (RFD0001), and the output names it with a
witness: the bindings of its outermost quantifiers at the counterexample. `symmetry` is
ignored under `--assumptions-only`, since no state is reduced, so an implementation's
asymmetric constants are evaluated rather than refused as RFD0007 refuses asymmetric model
constants. `init`, `next`, invariants and constraints are not run.

**Sizes and the witness are the only additions.** `spock check` already evaluates
assumptions with zero states on a model without `init` and `next` (RFD0001; trunk exits 10
with `"outcome": {"kind": "assumption", "name": ...}`). What it lacks is a way to supply
constants and atoms without editing the spec, and a witness in the report. Both are added to
`check`, not as a new command.

**What spock does not do.** It doesn't read the implementation, pick sizes, or prove the
assumption for every size. That last part is a cardinality argument, which RFD0009 sends to
`spock export --lean`. Checking the implementation's function at every size is a code
verifier's job. For `majorities`, the domain is n <= 31 (`1 << n` on `u32`), and a Kani
harness is tractable only for small n.

| claim | checked by |
|---|---|
| the model's constants satisfy the assumptions | `spock check` (today) |
| the protocol is safe given the assumptions, any size | `spock prove` (RFD0009) |
| the assumptions are consistent and hold for every size | Lean, via `spock export --lean` |
| which constants the implementation computes | the driver's `constant_source` (this RFD) |
| the implementation's constants satisfy the assumptions at the sizes tried | `check --with --assumptions-only` (this RFD) |
| the implementation's function is right at every size | a code verifier (Kani, small n) |

### Rejected

- **A status that is always `unmapped`, one per assumption** (the first draft). It carries
  no information. It lists model bounds that no implementation computes, and misses
  computed constants that have no assumption.
- **Comparing with a hand-written constants-only model at another size.** Writing
  `QUORUMS` for five acceptors by hand repeats the arithmetic under test. Equality is also
  unsound: `majorities(3)` returns four sets including `{a1,a2,a3}`, while `three_acceptors`
  lists three, so the clean code would "differ". The intended system belongs in an
  assumption.
- **A new `spock assume check` command.** `spock check` already evaluates assumptions
  without states. Only the overlay file and the witness are new.
- **Larger models in every family.** That costs state space in every search and still fixes
  one size. 019 survives every odd n. Running the families on every model the spec already
  declares is worth doing anyway, since `one_acceptor` exposes 034, but it is a harness
  change outside this RFD.
- **Requiring drivers to pass the model's constants.** That hides the code under test.

## Validation (pre-registered before any run)

The question is whether the declaration and the goals make an agent check computed constants
without being told to.

- **Frozen set:** cargo-mutants' mutants of every function that a driver's `Computed`
  constants are built from, in conformance-testbed (Paxos `majorities`, Multi-Paxos and Raft
  quorum code), listed and frozen before any arm runs. paxos-019 and -020 are excluded,
  because they prompted this RFD. Multi-Paxos and Raft have the same bug class, so the
  measure is whether the agent finds it unprompted, not whether it is new.
- **Arms**, 5 agent runs each, same prompt ("make this driver conform to the spec"):
  - **A:** today's spock. The agent may use `spock check` and edit the spec.
  - **B:** `constant_source` and `--cover constants` goals.
  - **C:** B plus `--with --assumptions-only`.
- **Metrics:** per run, whether the agent writes a test that evaluates a computed constant
  at two or more sizes; how many frozen mutants that test kills; and false alarms on the
  clean code, which must be 0. A false alarm at n = 1 or 2 is reported as an assumption the
  spec must restate (for example, non-empty quorums), not counted as a pass.
- **Keep rule:** B or C stays if, in at least 3 of 5 runs, it kills frozen mutants on at
  least 2 of the 3 targets, and A does so in at most 1 of 5. Otherwise it's cut, and the
  finding is recorded.

## Unresolved questions

1. Constants the implementation reads from a configuration file or the environment are
   `Computed` from spock's point of view. Should the harness report the parsed value, or
   should the goal say "configuration input"? Recommended: the parsed value, with the same
   check.
2. Constants the implementation never materializes. A `len/2 + 1` threshold has no set to
   export, and a constant whose size is exponential in n can't be listed past small sizes.
   Recommended: the driver reports a derived set at small n only (n <= 6), and the skill
   says when it can't.
3. Constants over two sized types. Recommended: vary each type alone, plus one diagonal run
   with all types the same size, never the full product.
