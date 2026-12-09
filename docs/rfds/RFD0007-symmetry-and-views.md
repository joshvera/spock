# RFD0007 - Symmetry and views

- Feature Name: `symmetry_and_views`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-11-29
- Updated: 2026-11-29

## Summary

A model's `symmetry = [Proc, Value]` makes states that differ only by a renaming of those
atoms one state, and `view = State::view` makes states with equal views one state, as
TLC's `SYMMETRY` and `VIEW` do. The engine gives each state a key: its view of the least
state its renamings give, in spock's order, under a symmetry. The seen set compares keys.
The state it explores and reports for a key is the first one a one-worker search finds,
as TLC's is, so a trace is a real behavior and the counts are TLC's.

## Motivation

Eleven pairs drop their config's `SYMMETRY` today. The engine refuses a model with
`symmetry` or `view` ("unsupported"), so the oracle runs TLC without it on those configs
(RFD0003's `"symmetry": false`). Those pairs are:

- MultiPaxos_MC_small, a benchmark model of RFD0004.
- MCVoting, SimplifiedFastPaxos's Paxos and FastPaxos.
- The three GermanProtocol models, MCFlashWithMutex and braf.
- The two CheckpointCoordination models.

Symmetry divides the states by up to the size of the group: 3! for three acceptors, and
3! × 2! for three acceptors and two values. Without it, larger configs are out of reach. MCKVSSafetyMedium and Large,
MCKVsnap and MultiPaxos_MC are those. A port that names a smaller config to fit is
checking something else.

Four configs use `VIEW`: NanoBlockchain's three and MCDistributedReplicatedLog.
EWD998ChanID and EWD998ChanTrace use it too. None is ported. A view drops what doesn't
decide behavior, such as a history variable, or a counter only a trace needs.

## Goals

- `symmetry` and `view` give TLC's distinct states, depth and verdict on every pair whose
  config has them, with the config's `SYMMETRY` or `VIEW` kept.
- A trace is a behavior of the model, each step a step of `next`.
- Reports stay the same with any number of workers (RFD0004).
- Models with neither pay nothing.
- A model whose constants break its symmetry is an error, not a wrong answer.

## Non-goals

- Liveness under symmetry or a view. It is an error for now (Unresolved questions).
- Symmetry other than all permutations of whole atom types. TLC's `SYMMETRY` takes any
  set of permutations of model values, but every config in tlaplus/Examples uses
  `Permutations` of whole sets, or unions of them.
- Faster canonical forms than trying the whole group (Future possibilities).

## Guide-level explanation

```rust
type Acceptor;
type Value;

model three {
    type Acceptor = {a1, a2, a3};
    type Value = {v1, v2};
    init = State::init;
    next = State::next;
    invariants = [State::agreement];
    symmetry = [Acceptor, Value];
}
```

`symmetry = [Acceptor, Value]` says that renaming acceptors among themselves, and values
among themselves, changes no answer: the model treats `a1`, `a2` and `a3` alike. The check
then counts a state and its renamings once. There are 3! × 2! = 12 renamings, so it finds
up to 12 times fewer states. This is TLC's `SYMMETRY` with
`Permutations(Acceptor) \cup Permutations(Value)`. TLC closes that set under composition,
so it is the same group.

`view = State::view` names a `fn view(self) -> T`. Two states with equal views count as
one state, and the check explores only the first one found. This is TLC's `VIEW`.

The report counts these classes as its distinct states, as TLC does. A trace is still a
behavior: each state in it is a state the model reaches, from the one before by a step of
`next`.

Symmetry is the modeler's claim, as in TLC. Spock checks the part of it it can: every
constant must be unchanged by every renaming. If `const LEADER: Acceptor = a1;` appears in
a model with `symmetry = [Acceptor]`, the check stops with an error at the constant.

## Reference-level explanation

### Keys

Each state the search stores has a key, and the seen set compares keys:

| Model | Key |
|---|---|
| neither | the state |
| `symmetry` | the least of the state's renamings, in spock's order |
| `view` | the state's view |
| both | the view of the least renaming |

The last row is TLC's order of the two: it fingerprints the view of the least renaming.

A seen-set entry holds the state, its key when the key isn't the state, and its mark (the
position the state was found at, RFD0004). The table hashes and compares only the key. A
model with neither stores what it stores today.

### The state kept for a key

Several states may share a key in one level. The search keeps the one with the least
position, which is the one a one-worker search finds first.

- A worker that inserts a new key stores its state.
- A worker that finds the key again in the same level, at a lower position, lowers the
  mark (as today) and records its state with the position.
- After the level, the search replaces each stored state whose mark is a recorded position
  with the recorded state.

The frontier is then the same states, in the same order, with any number of workers. It is
the frontier a one-worker TLC explores. So traces are real behaviors, steps are found by
running `next` again (RFD0004), and the counts are TLC's. (A model that isn't quite
symmetric can no longer be written: the symmetric evaluator refuses the code that would make
it so.) In a model with neither, equal keys are equal states, and nothing changes.

### Invariants

A new key's state is checked against the invariants when it is inserted, as today. When
the state kept for a key changes after the level, the new state is checked as well, and
the first state's result is dropped. Under a symmetry or a view, a violation doesn't cut
the level, because a state found later in the level may replace the one that failed. The
first problem is then chosen after the level, in TLC's order, among the states kept.
Other problems still cut the level: deadlocks, step properties, errors, and states the
constraints exclude or whose map keys fall outside their slots. Each of those belongs to
one frontier state or one step, whatever the keys. A model with neither cuts as today.

### Renamings

The group is every combination of a permutation of each type in `symmetry`, so it has
`n1! × n2! × …` elements, where each `n` is the number of atoms of one type. The engine
lists them once, before the search. A group of more than 9! = 362,880 renamings is an
error, since every successor would be renamed that many times (decided 2026-11-29).

To rename a state by a permutation `p`:

- **A slot's value.** Rename it by its type:
  - An atom of a permuted type maps through `p`.
  - Sets and maps are re-sorted after their elements and keys are renamed, and interned.
  - Tuples, structs, sequences and constructors rename their parts.
  - A type that mentions no permuted type is left as it is, without being read.
  - `Word::ABSENT` stays absent.
- **A map field with a slot per key** (RFD0004's layouts). The value at key `k` moves to
  the slot of `p(k)`. Each permutation's slot moves are computed once, before the search.

The least renaming is found as TLC finds it. The engine tries each permutation, renames
the state one slot at a time, and stops as soon as a slot is greater than the least found
so far. The order is spock's order on values (`order::cmp`), never the store's ids, so the
least renaming is the same with any number of workers. Each worker caches the renaming of
compound values by (value, permutation), since states share most of their values.

### Views

The view function is compiled as a function of the state, as temporal properties' atoms
are (RFD0006). Its value is one word, so the key is one word. An error evaluating it is an
error at that state, as an invariant's is.

### Checks on the model

Before the search, and after the assumptions, each constant whose type mentions a permuted
type is renamed by each generator of the group, one transposition per type. Any change is
an error at the constant: "symmetry over Acceptor, but the constant LEADER isn't the same
when its atoms are renamed". TLC checks the assumptions and never this. So when a model's
constants break both, spock reports the false assumption, as TLC does, and so it does under
liveness, which it refuses under a symmetry (2026-11-29, raised by the syntax session). Constants are values, so this check is exact.

### The symmetric evaluator

A symmetry is sound when every answer the code gives is the same under every renaming. The
code meets that by construction, not by a list of exceptions: under a symmetry, the engine
evaluates with the symmetric evaluation below, which reads the atoms only in ways a renaming
can't change, and stops with an error, never with an answer, where an answer would depend on
the atoms' names. Implemented 2026-12-09, after a model of this RFD's symmetry found three
wrong `ok`s the earlier rule ("`choose` is the one way left for code to break the
symmetry") allowed.

- **Loops run to their end.** `all`, `any`, `choose`, the comprehensions and `enabled` over a
  domain whose values can hold an atom of a permuted type evaluate every element, so a state
  errors if any element errs, whatever the atoms' names. With `m = {b -> 1}`,
  `all p: P { m[p] == 0 }` read `m[a]` first and erred, while with `m = {a -> 1}` it stopped
  at `m[a] == 0`; the plain model reached both states and reported the error, and the
  symmetric check, keeping `{a -> 1}`, said ok (fixed 2026-12-06). With several binders the
  symmetric check can report an error that a plain run never reaches behind an earlier false
  element: that error is real under every evaluation order that reads the whole domain, and
  is the safe side.
- **`choose` answers its only match.** Over such a domain, a second match stops the check:
  which of several is least depends on the atoms' names. Loading the model warns at each such
  `choose` the search runs (`spock_types::symmetry`) unless its condition pins one value
  (`x == e`, `Some(x) == e`). A `choose` over a sequence, or a set whose type holds no
  permuted atom, keeps its least match.
- **A sequence comprehension can't list atoms.** `[v for x in s]` with a binder over a set or
  a type whose values can hold a permuted atom is an error when the model is compiled: its
  order would be the atoms' names' order. This goes by type, so it also refuses a set whose
  values happen to hold no such atom. Over a sequence or a range it is checked.
- **A sum can't overflow in some order.** Its positive values and its negative values add up
  apart, and either passing an `Int` stops the check, so whether it does doesn't depend on
  the order of its terms. Without a symmetry a sum is a running total, and overflow is the
  usual error at the first partial sum past an `Int`.

The type checker keeps the rest out: a spec can't name an atom of a permuted type, in an
expression or a pattern; the order operators and `min` and `max` take integers; and values of
two types never meet in one operation.

Since no code can tell atoms apart, a model with a symmetry is symmetric: which state of a
class the search keeps decides its traces and positions, never its counts or verdict.

### Liveness

A model with a symmetry or a view and a liveness part is an error before the search:
"liveness under symmetry isn't supported yet". The safety parts of temporal properties are
invariants and step properties (RFD0006), and are checked. TLC checks liveness on the
classes and warns that it may miss violations.

### Reports

The report's distinct states are the keys stored, and its depth is the level of the
deepest. Traces and positions are the states kept. Nothing in `--json` changes.

### Invariants of the implementation

- Equal keys are equal classes. Under a symmetry, the key is the least renaming in spock's
  order, and that order compares values, not ids.
- The state kept for a key is the one with the least position. This is checked by
  comparing every pair's report with 1 and 4 workers.
- A model with neither stores, hashes and compares exactly the state, as before. The oracle
  sweep (`--baseline`) must give the same answers on every pair.

### Rollout and validation

1. **Slice 1, symmetry** (implemented 2026-11-29).
   - The keyed seen set, the states kept for a key, renamings, and the check on
     constants.
   - `crates/spock_engine/tests/symmetry.rs` checks small models against their orbits,
     counted by hand. They cover maps with a slot per key, sets, constructors, sequences,
     tuple keys, and two types permuted together, each with 1 and 4 workers.
   - A model that isn't symmetric checks the state kept for a class, with 1 to 12
     workers racing: it must be the first one found, in TLC's order. Mutation checks on
     the new code are caught, but one that is equivalent (positions are unique).
   - The syntax session restores `symmetry` in the eleven ports. The oracle runs TLC with
     their configs' `SYMMETRY`, and must match.
2. **Slice 2, views.** The view as a key, with tests against TLC's answers. Then the ports
   of NanoBlockchain and MCDistributedReplicatedLog, if the syntax session takes them.
3. **Then** RFD0004's timing table gets the symmetric benchmark models with their
   symmetry.

## Drawbacks

- Every successor is renamed by every permutation: 12 renamings for three atoms of one type
  and two of another, and 720 for six of one. TLC does the same.
- Entries under a symmetry hold the state and its key, about twice the words, for up to
  `|group|` times fewer entries.
- Under a symmetry or a view, the level with an invariant violation is searched to its
  end.

## Rationale and alternatives

- **Store and explore the least renaming (Murphi).** It is simpler: the key is the state.
  But the stored path is no longer a behavior, so a trace must be rebuilt by searching
  each step's successors for one with the stored key. It can't serve views, since a view
  isn't a state. Also, for a model that isn't symmetric, it explores other states than TLC
  does.
- **The least fingerprint, as TLC once did.** Spock doesn't fingerprint states (RFD0001),
  and a least value in spock's order is as cheap to compare.
- **Keep whichever state a worker stored first.** That is nondeterministic under a symmetry
  or a view: the frontier, traces and even counts would depend on scheduling.

## Prior art

- **TLC.** `SYMMETRY` takes a set of permutations of model values, which `MVPerms` closes
  under composition. `TLCStateMut.fingerPrint` fingerprints the lexicographically least
  renaming, or its `VIEW`. It explores the first state found, and warns about liveness
  under symmetry.
- **Murphi.** Ip and Dill, "Better verification through symmetry" (1996): scalarsets, and
  canonical forms by sorting.
- **Symmetry and temporal logic.** Clarke, Enders, Filkorn and Jha, "Exploiting symmetry in
  temporal logic model checking" (1996), and Emerson and Sistla, "Symmetry and model
  checking" (1996), on when the quotient keeps a temporal property, and on fairness.

## Unresolved questions

- **Liveness under symmetry and views.** Checking on the classes, as TLC does, can miss
  violations under fairness. Emerson and Sistla's annotated quotient keeps fairness.
  MCKVsnap (symmetry) and EWD998ChanID (view) need it.
- **Code that breaks symmetry.** Settled 2026-12-09: the symmetric evaluator refuses it (The
  symmetric evaluator). TLC checks none of it. A `choose` whose ties are harmless by a
  protocol invariant (Paxos's highest-ballot promise) is still refused; checking that a tie
  is harmless, by comparing the state's successors under the group, is #56.

## Future possibilities

- Canonical forms by sorting, as Murphi's scalarsets do, instead of trying the whole
  group.
- Symmetry of other values: integers in a range that the model only compares for
  equality.
- The view as a cheap fingerprint for the cache (RFD0002).
