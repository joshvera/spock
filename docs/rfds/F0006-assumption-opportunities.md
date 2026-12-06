# F0006 - Assumption opportunities: the implementation's constants

- Feature Name: `assumption_opportunities`
- Status: Draft (fork: joshvera/spock `test-generation`). Written against
  [RFD0016](RFD0016-test-generation.md) in its terms, so it can be proposed upstream as an
  amendment; RFD0016 itself is not edited.
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0001](RFD0001-spock-language.md) (`assumptions`),
  [RFD0009](RFD0009-contracts-and-proofs.md) (assumptions in `spock prove`),
  [RFD0016](RFD0016-test-generation.md), [F0001](F0001-fork-extensions.md)

## Summary

Every family RFD0016 and F0001 define is about actions: which inputs to send, and what the
model says happens. None is about the model's constants. When an implementation computes a
constant itself instead of taking it from the model, such as a quorum system from a list of
acceptors, no generated test checks that computation, at the model's size or any other.

This RFD adds one opportunity kind, `assumption`, and one command to check it:

1. `spock generate` lists an `assumption` opportunity for each assumption of the model
   (RFD0001's `assumptions = [...]`, TLA+'s `ASSUME`), naming the constants it reads and
   their types.
2. `spock assume check` evaluates the spec's assumptions on constants that an
   implementation produced and the agent supplies, at any size, not only the model's. Given
   a model that defines those constants, it also says whether the implementation's value
   equals the model's. A model with assumptions and no `init` or `next` (RFD0001) has no
   states, so a constants-only model at another size costs nothing to check.
3. Spock never finds the code that computes a constant and never chooses the sizes. That
   is an agent's job, and the place a Spockular skill can earn its keep (see Rollout).

## Motivation

Eval 3b (conformance-testbed, `eval/report.md` at 347bd15) left 9 of 232 compiling
mutants alive under every family and the default walks. Three are Paxos quorum mutants,
equivalent at the model's size. Two are in `majorities(acceptors)`, which the driver calls to
build the proposer's quorums (`proposer: paxos::Proposer::new(paxos::majorities(&ids))`)
instead of reading the model's `QUORUMS`; the third is in the proposer's own quorum check:

| mutant | change | equivalent at | `quorum_assumption` fails at | differs from majorities, assumption holding |
|---|---|---|---|---|
| paxos-019 | `count * 2 > n` to `>=` | odd n | even n ({a,b} and {c,d} at n = 4) | never |
| paxos-020 | `count * 2` to `count + 2` | n = 3, 4 | n = 1, 2 (the empty set, singletons) | n >= 5 (only n-1 of n count) |
| paxos-034 | `&m.acc == a` to `!=` in `propose`'s quorum check | n = 3 | (not a constant) | (2 promises of 4 suffice at n = 4) |

The model is `three_acceptors`, so every family and every walk runs at n = 3, where these
mutants are equivalent. This RFD is about 019 and 020, a constant the implementation
computes. 034 is an action that behaves wrongly only at a size no model reaches; checking
constants doesn't kill it, and a `four_acceptors` model would (Unresolved question 3).

The spec is right: `paxos.spock` already states
`quorum_assumption` (every two quorums share an acceptor), and `spock check` already checks
it, but only on the model's own literal `QUORUMS`. `spock prove` uses it as a hypothesis
(RFD0009) and proves the protocol safe given it, for any number of acceptors. Nothing
checks that the implementation's quorums satisfy it.

The general gap: any constant the implementation computes (quorum systems, majorities,
timeouts derived from a cluster size, a hash ring's partition map) sits outside every
action family, and the model's single size can make a wrong computation look right. This
is the small-scope hypothesis's known exception: quorum arithmetic needs n of at least 4 or
5 to show.

## Guide-level explanation

```sh
spock generate paxos.spock --model three_acceptors --criteria assumptions --json
```

lists, among the action opportunities:

```json
{ "id": "assumption#quorum_assumption", "family": "assumptions",
  "assumption": "quorum_assumption", "reads": [{ "name": "QUORUMS", "type": "Set<Set<Acceptor>>" }],
  "model_values": { "QUORUMS": [["a1","a2"],["a1","a3"],["a2","a3"]] },
  "status": "unmapped" }
```

`unmapped` says only that spock doesn't know whether the implementation takes `QUORUMS` from
the model or computes it. An agent reading the driver finds `majorities(&ids)`, writes a test
that calls it for n = 1..=8, and asks spock whether each result satisfies the assumption:

```sh
spock assume check paxos.spock --assumption quorum_assumption --constants quorums-n4.json
```

where `quorums-n4.json` gives `Acceptor` four atoms and `QUORUMS` the implementation's value.
Exit 0 if the assumption holds, the assumption's exit code (RFD0001: 10) if not, with the
witness (`q1 = {a1, a2}, q2 = {a3, a4}`). That kills 019 at n = 4, and 020 at n = 1 or 2.

An assumption is weaker than the intended constant: from n = 5, 020's quorums (every set of
n-1) still intersect, and only differ from the majorities the spec author meant. So the
agent may also add constants-only models at other sizes,

```spock
model five_acceptors {
    type Acceptor = {a1, a2, a3, a4, a5};
    // Every 3 of the 5, written out (abbreviated here).
    const QUORUMS = {{a1, a2, a3}, {a1, a2, a4}, ...};
    assumptions = [quorum_assumption];
}
```

and `spock assume check paxos.spock --model five_acceptors --constants quorums-n5.json`
then also reports `differs`, with the sets in one and not the other. The oracle is the
spec's own predicate, or its author's constants; the agent supplies only the
implementation's values and the code that produced them.

## Reference-level explanation

**Opportunity.** One per assumption per model, family `assumptions`, id
`assumption#NAME`. `reads` is every constant and type (atom set) the assumption's body
reads, from the IR. No search: an assumption is a function of the constants alone.
Statuses: `unmapped` (always, from `generate`; spock can't see the implementation),
and, from `assume check`, `holds` or `fails` for the constants given, plus `equal` or
`differs` for each constant the selected model defines. Exit codes follow
RFD0001's assumption code.

**`assume check`.** Parses the constants file against the declared types (atoms as
strings, sets and maps as JSON, as `spock trace` reads observations), rebinds the model's
constants and atom types to it, and evaluates the named assumption, or all of them with no
`--assumption`. Constants the file leaves out keep the model's values. A constant whose
type the file's value doesn't fit is an input error (exit 150), never a `fails`.

**What spock does not do.** It does not read the implementation, guess which function
computes a constant, or pick sizes: those need judgment, and RFD0016 leaves the API mapping
to an agent. It does not prove the assumption for every size; that is a cardinality
argument, which RFD0009 sends to `spock export --lean`.

**Where each claim is checked.**

| claim | checked by |
|---|---|
| the model's constants satisfy the assumption | `spock check` (today) |
| the protocol is safe given the assumption, any size | `spock prove` (RFD0009) |
| the assumption holds for every size (math) | Lean, via `spock export --lean` |
| the implementation's constants satisfy it, at sizes tried | `spock assume check` (this RFD) |
| the implementation's constants are the intended ones, at sizes with a model | `spock assume check --model` (this RFD) |
| the implementation's constants satisfy it, every size | a code verifier (Kani for `majorities`, whose domain is n <= 31) |

### Rejected

- **Larger models in every family:** costs state space in every walk and cover search, and
  still fixes one size; 019 survives every odd n.
- **Spock generating constants at other sizes:** a constant's value at another size is the
  spec author's decision; `QUORUMS` could be any intersecting family. Spock would be
  inventing the intended system. A constants-only model states it instead.
- **Requiring drivers to take constants from the model:** that hides the code under test.
  The implementation computing its quorums is the thing to check.

## Rollout

1. `assumption` opportunities in `generate` and `check --cover` (no search, `unmapped`).
2. `spock assume check`.
3. **Spockular:** a skill that takes each `unmapped` assumption opportunity, finds the code
   that realizes its constants (with cited evidence, as Spockular's invariant mining does),
   chooses sizes, and writes the driver test. Spockular's ablation rule decides whether the
   skill stays; paxos-019 and -020 are its seed cases, and since they were found after
   3b they are examples, never counted.
4. **Eval:** the family is judged by its own pre-registered rule, on mutants frozen before
   the run, on targets whose implementations compute constants (Multi-Paxos and Raft
   majorities, a sharded store's partition map). 3b's result is not reopened.

## Unresolved questions

1. Should `generate` mark an assumption `mapped` when the driver's generated `init` reads the
   constant from the model, so the agent sees only the ones the implementation computes?
   Recommended: (a) yes, once drivers declare their constant sources; until then,
   `unmapped` for all.
2. Constants that are functions of a size (`QUORUMS` from `Acceptor`) can't be stated
   parametrically in spock today. Should the constants file accept several sizes at once
   (`--constants n3.json n4.json ...`), one verdict each? Recommended: (a) yes, it is the
   common case.
3. Sizes where the implementation's constants change shape (n = 4, the first even size;
   n = 5, where a majority stops being all but one) are also sizes where actions that use them can go wrong, as
   paxos-034 does. Should an `assume check` run that finds such a size suggest a model at
   it, for the action families? Recommended: (b) no, not in spock; it is a judgment the
   Spockular skill can make and be ablated on.
