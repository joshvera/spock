# F0006 - Checking a model's assumptions against the implementation's configuration

- Feature Name: `assumption_checks`
- Status: Draft (fork: joshvera/spock `test-generation`)
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0009](RFD0009-contracts-and-proofs.md) (`assumptions`, `spock prove`,
  `spock export --lean`), [RFD0016](RFD0016-test-generation.md) (fork:
  [extensions](F0001-fork-extensions.md)), [RFD0008](RFD0008-trace-validation.md)

## Summary

A model's `assumptions` are claims about its constants, such as "any two quorums intersect".
`spock check` evaluates them on each model's literal constants, and `spock prove` takes them
as given. Neither looks at the implementation, which often *computes* the same constants
itself (a `majorities(n)` helper, a cluster-size setting, a timeout table). Every generated
test, every walk and trace validation drive only actions, so a wrong computation that agrees
with the model at the model's size is invisible to all of them.

This RFD adds three things:

1. **An inventory of assumptions as goals.** `spock check --cover assumptions` lists each
   assumption of a model, the constants it reads, and the sizes it should be checked at. Each
   is a goal with a stable id, as the other families are, written to `--cases DIR`.
2. **A configuration hook in the driver.** The generated driver gets an optional
   `configuration` method: given the atoms of each type, return the constants the
   implementation derives, as model JSON. A driver that doesn't implement it reports
   `Unsupported`, and the goal is `unobserved`, not passed.
3. **`spock cases check --configuration FILE`** evaluates each assumption on the
   constants the implementation reported, at each size, with no search.

The point isn't to hard-code one Paxos check. It is to make an unconnected assumption a
visible, listed goal, so that a coding agent's loop (Spockular) finds it, finds the code that
computes the constant, and wires the check, with no one having to think of it first.

## Motivation

Evidence program run 3b (conformance-testbed `eval/report.md`, implementation arm): random
walks with strict probes killed 221 of 232 cargo-mutants mutants over nine targets. Of the
nine that nothing killed, three are in Paxos's quorum code:

| mutant | change in `majorities` / `propose` | same as clean at | differs at |
|---|---|---|---|
| paxos-019 | `count*2 > n` to `>=` | odd n | even n: at n = 4, {a,b} and {c,d} are both "majorities" |
| paxos-020 | `count*2` to `count+2` | n = 3, 4 | n = 2, and n >= 5 (demands 4 of 5) |
| paxos-034 | `m.acc == a` to `!=` in the quorum check | n = 2, 3 | n = 1 and n >= 4: at n = 5, proposes on 2 promises |

The spec is right, and it already says what the code must satisfy:
`assumptions = [quorum_assumption]`, with `quorum_assumption` meaning any two quorums share an
acceptor. But the model fixes `QUORUMS` as a literal over three acceptors, while the
implementation derives its quorums from the acceptor ids (`paxos::majorities(&ids)` in the
driver's `init`). No step of the model ever reads the implementation's quorums, and every
test runs at n = 3, where all three mutants agree with the clean code. They are equivalent
at the tested size and wrong at others: the known exception to the small-scope hypothesis,
where a configuration-dependent bug needs a particular cluster size (ScaleCheck, FAST '19).

The other six survivors (`is_empty` in two buffers) are a different gap, code no driver
calls, and are out of scope here.

## Guide-level explanation

A spec author writes what they already write:

```spock
fn quorum_assumption() -> Bool {
    all q1 in QUORUMS, q2 in QUORUMS { !(q1 & q2).is_empty() }
}

model three_acceptors {
    type Acceptor = {a1, a2, a3};
    const QUORUMS = {{a1, a2}, {a1, a3}, {a2, a3}};
    assumptions = [quorum_assumption];
    ...
}
```

`spock check --cover assumptions --cases cases/` writes one case per assumption:

```json
{"goal": "5b1e...", "family": "assumption", "assumption": "quorum_assumption",
 "reads": ["QUORUMS"], "types": {"Acceptor": "the model's atoms"},
 "sizes": [{"Acceptor": 1}, {"Acceptor": 2}, {"Acceptor": 3}, {"Acceptor": 4},
           {"Acceptor": 5}, {"Acceptor": 6}]}
```

The test harness asks the driver for its configuration at each size, by atoms:

```rust
fn configuration(atoms: &Atoms) -> Result<Configured, DriverError> {
    let ids: Vec<Acceptor> = atoms.of("Acceptor");
    Ok(Configured::with("QUORUMS", paxos::majorities(&ids)))
}
```

and `spock cases check cases/ --configuration observed.json` evaluates `quorum_assumption`
on what the implementation computed. On paxos-019 it fails at n = 4 and names the two quorums
that don't intersect; on the clean code it passes at every size. A driver without the hook
leaves the goal `unobserved`, and `cases check` lists it as such, never as passed.

## Reference-level explanation

**Goals.** One goal per entry of a model's `assumptions`. Its id is the FNV digest used for
other goals, over the model, the family `assumption`, and the assumption's normalized text.
The goal records the constants the assumption reads (the free constants of its body, after
inlining the functions it calls) and the types those constants range over.

**Sizes.** By default each type an assumption's constants range over is checked at 1 to
6 atoms, other types at the model's own. A model may set
`assumption_sizes = { Acceptor: 1..=7 }`. Sizes are cheap: no state is explored, only the
assumption is evaluated on constants the implementation reports. Six matches the cutoff
small-scope studies use for configuration bugs. It covers every mutant above (they need 4
or 5), and it is far below the point where evaluating a quantifier over subsets gets costly.

**Configuration hook.** `spock types` adds an `Atoms` type, a map from each type name to
atom names (`a1`, `a2`, ...), and an optional driver method `configuration(atoms)`. The method
returns a `Configured` map from constant name to a value in model JSON, the same encoding
`spock trace` reads. The default implementation returns `Unsupported`. The hook is untyped
in the atoms on purpose: a model's generated `Acceptor` enum has three variants, and the
implementation must be asked about five.

**Checking.** `spock cases check DIR --configuration FILE` reads, for each assumption goal,
the reported constants at each size. It type-checks them against the model's declarations,
with the type's atoms set to that size's, and evaluates the assumption. The outcomes are
`held`, `failed { size, witness }`, `unobserved` (no report) or `ill_typed`. The witness is
the evaluator's counterexample for the outer quantifier, such as the two quorums. Exit codes
follow `docs/exit-codes.md`: a failed assumption exits like a failed case.

**What this does not do.** It doesn't prove anything for every N:

- `spock prove` already treats `assumptions` as axioms and proves safety from them for every
  N (RFD0009). Proving the assumption itself (pigeonhole over majorities) goes to
  `spock export --lean`.
- Proving the implementation's `majorities` correct over its whole domain (n <= 31 for a
  `u32` bitmask) is a Rust verifier's job, such as Kani with symbolic n.

This RFD connects the two by testing that the implementation's constants satisfy the
assumption the proof rests on, at the sizes that matter.

## The agent loop (Spockular)

The deterministic part above makes the gap visible. The judgment part goes to a Spockular
skill, scoped as its README scopes judgment work, and kept only if an ablation shows it
earns its place:

1. Run `spock check --cover assumptions` and `spock cases check --configuration`.
2. For each `unobserved` goal: find the code that computes each constant the assumption
   reads (here `majorities`, called from the driver's `init`), with cited evidence.
3. Implement the driver's `configuration` hook from that code, and re-check.
4. When the code computes a configuration value the spec has *no* assumption about (a
   timeout table, a shard map), propose the assumption to the spec author instead of
   inventing it. That is the "mining invariants from code" task, and it needs a person's
   yes.

The three Paxos mutants above are the seed case: an agent loop with the skill should reach
a failing `configuration` check on each, and one without it should not.

## Drawbacks and alternatives

- **Equality instead of the assumption.** The harness could check that the implementation's
  constants equal the model's literal at the model's size. That is useless here, because at
  n = 3 all three mutants produce the same quorums. Equality is also too strict: an
  implementation may legitimately use more quorums, such as all majorities, not just the
  minimal ones.
- **Bigger models.** A `five_acceptors` model would expose all three through walks, at a real
  state-space cost (Paxos at three acceptors is already 185k states for walks). Assumption
  checks need no search.
- **A unit test written by hand.** It works once, but nothing tells the author to write it.
  This RFD's goal is that the gap is listed by the tool.
- **Driver burden.** One more optional method. It stays optional, and an unimplemented hook is
  reported, never silently passed.

## Validation and rollout

1. Pre-register, in conformance-testbed `eval/RULE.md` as a new run (not 3b), the three
   Paxos mutants plus cargo-mutants' mutants of every function the configuration hooks
   call, frozen before any run.
2. Implement the hook in the Paxos driver. Expect paxos-019, -020 and -034 killed, and no
   false alarm on clean code at sizes 1 to 6. A false alarm at n = 1 or 2 would be an
   assumption the spec must restate (for example "quorums are non-empty"), not a pass.
3. Run the Spockular ablation with and without the skill on agent-written drivers.
4. Upstream: propose to Leo as an RFD0016 extension only if 1 to 3 hold, in his vocabulary.

## Prior art

- TLA+ `ASSUME`, and Ivy's Paxos, state quorum intersection as an axiom and prove safety
  from it. Model checking checks the axiom on one configuration.
- Alloy and the small-scope hypothesis (Jackson; Andoni et al. 2003), and its known exception
  for size-dependent bugs (ScaleCheck, FAST '19; scalability bugs, HotOS '17).
- Mutation analysis's reach, infect, propagate model (Offutt; Voas's PIE): these mutants
  infect only at sizes no test runs.
- Kani and Verus, for proofs of the implementation function itself.

## Unresolved questions

- Constants the implementation reads from configuration files rather than computes: is
  the hook the right place, or should the driver report its parsed configuration?
- Assumptions over several types at once: is the product of sizes 1 to 6 too many? The
  likely answer is a diagonal (all types at the same size) plus each type alone.
- Whether `--cover assumptions` belongs in the 3b cut debate. It is a new family, and it
  joins trunk only through its own pre-registered run.
