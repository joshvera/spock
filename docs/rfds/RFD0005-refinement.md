# RFD0005 - Refinement, and specs in several files

- Feature Name: `refinement`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-11-29
- Updated: 2026-11-29

## Summary

Spock checks that one spec refines another, TLA+'s `Spec => H!Spec`, as TLC checks
`PROPERTY H!Spec`. A function maps each state of the spec to a state of the higher-level
spec. The mapped initial states must be initial states of the higher-level spec, every
mapped step must be one of its steps or leave its state unchanged, and its fairness must
hold of the mapped behaviors.

The higher-level spec is usually another file, so this RFD also lets a file use another:

```rust
use consensus { type Value = Value; }

impl State {
    fn as_consensus(self) -> consensus::State {
        consensus::State { chosen: self.chosen() }
    }
}

model three_acceptors {
    // ..
    refines = [consensus::main via State::as_consensus];
}
```

`use` gives the other file's types and constants, and a `spec` item names its initial
states, next-state relation and fairness, so that other specs can refine it. Refinement
lowers to step properties, temporal properties and actions the IR already has, so it
needs no change to `spock_ir` or the engine: the engine checks the steps today.

## Motivation

Refinement is how TLA+ is meant to be used: an abstract spec says what a system does, a
finer one says how, and the finer one implies the abstract one under a refinement
mapping (Abadi and Lamport, *The existence of refinement mappings*, 1991; *Specifying
Systems*, chapter 5). TLC checks it as a property, and tlaplus/Examples does so often. Of
the 151 pairs in `specs/pairs.json`, 25 have a config that checks a refinement, and their
ports leave it out (`unported`), so the oracle can only say PART:

| Port | Model | Property | Refines |
|---|---|---|---|
| ewd840 | ring_of_3 | TDSpec | SyncTerminationDetection |
| paxos | one_acceptor, three_acceptors, three_ballots | VotingSpecBar, V!Spec | Voting |
| voting | three_acceptors, three_ballots | ConsensusSpecBar, C!Spec | Consensus |
| vote_proof | three_acceptors | Refines | Consensus |
| alternating_bit | two_data | ABCSpec | ABCorrectness |
| write_through_cache | two_procs, live | LM_Inner_ISpec, LM_Inner_LISpec | InternalMemory |
| german_control | two_nodes | Refinement | GermanCMPWithMutex |
| german_data | two_nodes | Refinement | GermanControl |
| barriers | six | BSpec | Barrier |
| pcr_stages, pcr_product | five | cleanSpec, stagesSpec | clean, stages |
| increment_locked | two_threads | Refinement, RefinesBad | abstract, bad |
| increment_racy | two_threads | Refinement | abstract |
| allocator_implementation | three_clients | SchedAllocator | SchedulingAllocator |
| scheduling_allocator | refinement | SimpleAllocator | SimpleAllocator |
| voucher_transaction | issue | VSpec | VoucherLifeCycle |
| ewd998_pcal, ewd998_chan | three | EWD998Spec | EWD998 |
| par_reach | mc | Refines | Reachable |
| braf | braf | Safety | RandomAccessFile |
| tlcmc | graph_7 | Refinement | MCReachability |

Every higher-level spec in the table is ported already, each in its own file, but two:
braf's RandomAccessFile, a module of the same file, and MCReachability, whose own model is
too big for one-worker TLC to pair. increment_racy is the one whose refinement fails: TLC
finds a behavior of the racy increment that abstract.tla doesn't allow. The other
reason for `use` is that ports repeat what other specs define: `acp_nb.spock` repeats
`acp_sb.spock`, `fast_paxos.spock` repeats `simplified_paxos.spock`,
`allocator_implementation.spock` repeats `scheduling_allocator.spock`, and
`disruptor_mpmc.spock` repeats `disruptor_spmc.spock`.

## Guide-level explanation

### Using another file

```rust
use consensus { type Value = Value; }
```

The implemented module-path/root/cycle policy is specified by [RFD0020](RFD0020-rooted-modules.md).
`use consensus` reads `consensus.spock` from the graph's fixed source root, not from each
importer's directory. `use lib/consensus` reads `lib/consensus.spock` under that same root.
Its items are named with
the file's name: `consensus::State`, `consensus::State::next`, `consensus::quorums`. The
braces give every type and constant that the used file leaves to a model, in terms of
the using file's: `type Value = Value;`, `const N = N + 1;`. Nothing is given by its name
alone, and a `use` that leaves one out is an error that names it. The used file's models
are ignored.

The used file's types are its own: `consensus::State` isn't `State`, even though both are
structs named `State`. A type the `use` gives is the type it's given: `consensus::Value`
is `Value`. A file that wants the used file's type names it instead of declaring one like
it: `type Buf = internal_memory::Buf;`.

### Specs

A spec is what a model says about behaviors, without the constants and the checks:

```rust
// consensus.spock
spec main {
    init = State::init;
    next = State::next;
    fairness = [];
}
```

A file may have several, as it may have several models, and a model may name one instead
of writing `init`, `next` and `fairness` itself: `spec = main;`.

### Refining

```rust
// voting.spock
use consensus { type Value = Value; }

impl State {
    // The values that a quorum voted for, in some ballot.
    fn chosen(self) -> Set<Value> {
        { v for v: Value if exists b: Ballot { self.chosen_at(b, v) } }
    }

    // Consensus's state, as Voting sees it.
    fn as_consensus(self) -> consensus::State {
        consensus::State { chosen: self.chosen() }
    }
}

model three_acceptors {
    type Acceptor = {a1, a2, a3};
    type Value = {v1, v2};
    // ..
    refines = [consensus::main via State::as_consensus];
}
```

`refines = [s via f]` checks three things:

1. **Initial states:** every initial state, mapped by `f`, is an initial state of `s`.
2. **Steps:** every step from `x` to `y` leaves `f(x)` unchanged or is a step of `s`'s
   next-state relation from `f(x)` to `f(y)`.
3. **Fairness:** `s`'s fairness holds of the mapped behavior. `weakly_fair(a)` of `s` asks
   that `a` doesn't stay enabled at `f(x)` forever without an `a` step from `f(x)` to
   `f(y)` that changes it.

A violation of the steps is reported as a step property's, with the behavior up to the
step that breaks it: `step property refines consensus::main via State::as_consensus is
violated`, after 7 states. The initial states and the fairness are temporal properties:
a violation of the first is a behavior of one state, and of the second a lasso (RFD0006).

The mapping is an ordinary function, so it computes what TLA+'s substitutions compute.
WriteThroughCache refines InternalMemory with the memory as the queued writes will leave
it, and a waiting processor seen as busy (MCWriteThroughCache's `omem`, `octl` and
`obuf`):

```rust
// write_through_cache.spock
use internal_memory { type Proc = Proc; type Adr = Adr; type Val = Val; }

type Request = internal_memory::Request;

type Buf = internal_memory::Buf;

type Ctl = | Rdy | Busy | Waiting | Done

impl State {
    fn as_internal_memory(self) -> internal_memory::State {
        internal_memory::State {
            mem_int: self.mem_int,
            mem: self.vmem(),
            ctl: { p -> as_internal_ctl(self.ctl[p]) for p: Proc },
            buf: self.buf,
        }
    }
}

fn as_internal_ctl(ctl: Ctl) -> internal_memory::Ctl {
    match ctl {
        Rdy => internal_memory::Ctl::Rdy,
        Busy | Waiting => internal_memory::Ctl::Busy,
        Done => internal_memory::Ctl::Done,
    }
}
```

The requests and buffers are InternalMemory's own types, named rather than repeated, so
they pass between the two specs as they are. `Ctl` has a value InternalMemory's lacks, so
it is its own type and the mapping translates it. TLA+'s default, that a variable of the
higher-level spec is the variable of the same name, is spelled out: `buf: self.buf`.
Paxos refines Voting the same way, with each acceptor's votes computed from the phase 2b
messages it sent.

## Reference-level explanation

### Grammar

```text
Item       = .. | Use | Spec
Use        = "use" ModulePath ["as" Ident] ("{" { Given } "}" | ";")
ModulePath = Ident { "/" Ident }
Given      = "type" Ident "=" TypeExpr ";" | "const" Ident "=" Expr ";"
Spec       = "spec" Ident "{" { SpecEntry } "}"
SpecEntry  = "init" "=" Path ";" | "next" "=" Path ";" | "fairness" "=" Expr ";"
ModelEntry = .. | "spec" "=" Path ";" | "refines" "=" "[" Refinement { "," Refinement } "]" ";"
Refinement = Path "via" Path
```

`use`, `as` and `spec` become keywords. `via` is one only between a refinement's spec and
its function, so that it stays a name elsewhere. A module path is read from the graph's
source root, never from the importer's directory ([RFD0020](RFD0020-rooted-modules.md)).

### Names and files

- `use m` binds `m` in the using file; `use lib/m` binds its last name, `m`, unless `as`
  names an alias (RFD0020). `m::X` is the used file's item `X`,
  `m::State::f` its method `f`, and `m::n::X` an item of a file that `m` uses as `n`. A
  constructor is found from the type a position expects, as in one file:
  `consensus::Phase::Done`, or `Done` where a `consensus::Phase` is expected. Where
  nothing expects a type, a used file's constructor takes it from another branch,
  operand or element, as `None` does: `if done { Done } else { self.phase }`. An alias
  names its type's constructors: `Phase::Done`, after `type Phase = consensus::Phase;`.
- The used file is lowered in its own scope: its names mean its items, and the types and
  constants the `use` gives are replaced by what it gives them. The `use` gives what the
  used file declares without a value, `type Proc;` and `const N: Int;`, as a model does: a
  type must be finite and a constant must have the declared type. A type defined from a
  constant, `type Node = 1..=N;`, follows from the constant.
- Two `use`s of the same file with different givens are two instances, as TLA+'s
  `INSTANCE .. WITH` makes: `use paxos as small { const MAX_BALLOT = 1; }`.
- A file can't use itself, directly or through other files: the `use` that closes the
  cycle is an error naming it (RFD0020). `spock check` reads every file a check uses, once,
  by its identity, and RFD0002's cache keys on all of them. An error in a used
  file is reported in that file.

### Meaning

Let `f` map a state of the model to a state of `s`, with `s`'s `init`, `next` and
fairness `F`. A model with `refines = [s via f]`:

- For each initial state `i`, `f(i)` must be among the states `s.init` yields.
- For each step from `x` to `y`, `f(y) == f(x)` or `f(y)` must be among the successors
  `s.next` yields from `f(x)`. The steps are those the engine takes, including steps into
  states the constraints exclude, which RFD0001 checks as TLC does.
- Each fairness of `F` holds when its action is read through `f`: `a` is enabled at `x`
  when it is at `f(x)`, and a step from `x` to `y` is an `a` step when `f(y)` is among
  the successors of `a` from `f(x)` and differs from `f(x)`.

These are TLC's checks of `PROPERTY H!Spec`: it checks `H!Init` on the initial states,
`[][H!Next]_vars` as an action property on every step, and the fairness conjuncts as
liveness. It reports the first as a property violated by an initial state and the second
as a violated action property, which it names by its place in `H` ("Action property line
33, col 5 to line 33, col 24 of module abstract is violated."). The oracle reads both, the
first as a temporal violation and the second as a step property's. Spock reports them the
same way, so the steps compare by the length of the counterexample, as RFD0003 compares
safety violations, and the initial states as temporal violations. increment_racy is the
first pair whose refinement fails.

### Lowering

Neither `use` nor `refines` changes `spock_ir`. The used files' types, constants and
callables join the `Program` with their names qualified (`consensus::State`), and
`Program::files` lists every file so that spans name theirs. `s`'s `State` is a struct of
the program like any other, and actions on it are actions: the engine runs them on its
values, as it runs any action `enabled(..)` names.

Whether an action steps from `x` to `y` is `enabled` of an action that takes its step and
requires that it reach `y`. For each action `a` of `s` that a check asks about, the front
end adds one:

```rust
// What the front end adds for `next` of consensus::main.
action next_to(self, target: consensus::State) -> consensus::State {
    let t = self.next();
    require t == target;
    t
}
```

A spec asks the same question with `steps_to` (RFD0001), which lowers to the same action:
`enabled(x.next_to(y))` is `steps_to(x.next(), y)`.

A refinement `refines = [s via f]` then lowers to:

- **The steps:** a step property, `f(self) == f(next) || enabled(f(self).next_to(f(next)))`.
- **The initial states:** a temporal property that is the state predicate
  `enabled(init_to(f(self)))`, which holds of a behavior when it holds of its first state.
- **The fairness:** a temporal property for each of `s`'s, read through `f`.
  `weakly_fair(a)` is `always(eventually(!enabled <a>)) || always(eventually(<a>))`, and
  `strongly_fair(a)` is `eventually(always(!enabled <a>)) || always(eventually(<a>))`,
  where `enabled <a>` at `x` is `enabled` at `f(x)` of an action that takes `a`'s steps
  that change what the fairness says they must, and `<a>` from `x` to `y` is such a step
  from `f(x)` to `f(y)`.

They are named by the refinement: the step property `refines consensus::main via
State::as_consensus`, and the temporal properties `.. : initial states` and `.. :
fairness`. The engine checks the steps on every step, the initial states on every initial
state, and the fairness as liveness (RFD0006).

The front end implements this RFD. 28 models of 24 ports refine another port's spec, as
their TLC configs check: SpecificationRefinement, the allocators, the vouchers, Misra's
reachability, EWD840, EWD998 and its PlusCal and channel versions, Peterson, the
alternating bit, the barriers, the PCR stages, German's protocol, the write-through cache,
Paxos, Voting and VoteProof down to Consensus, TLCMC, which refines MCReachability, ported
for it and not paired, and braf, which refines RandomAccessFile, a module of its own file
ported as `random_access_file.spock`. braf also checks that each of its steps is
RandomAccessFile's step of the same kind, with `steps_to`:
`steps_to(self.seek(o), next) ==> steps_to(self.as_raf().seek(o), next.as_raf())`.
LockHS refines both Lock and Peterson with two auxiliary variables, which are fields of
its `State` like any other: a history variable, the turn Peterson's would have given, and
a stuttering variable, which adds the two steps Peterson's takes after Lock's one to its
critical section. Each refinement holds, its fairness included, but for
`increment_racy.spock`'s, which gives TLC's answer for bad.cfg: 12 distinct states, and a
step that loses an increment after 5 states.

## Drawbacks

- The checks run the higher-level spec's actions on every step, so a refinement costs
  about one more successor computation per step. TLC evaluates `H!Next` on the pair of
  states instead, which stops at the first conjunct that fails; spock enumerates `f(x)`'s
  successors until one is `f(y)`. That's cheap for an abstract spec with few successors
  per state, but EWD998, which `ewd998_chan.spock` refines, has many: its three nodes'
  model takes 14.7 s with the refinement and 3.8 s without, on 4 workers. Generating only
  the actions that can reach `f(y)` would cut that, in the engine.
- `use` makes a spec depend on other files, which RFD0001 avoided on purpose: a spec was
  one file. Ports that repeat code today would change when the used file does.
- Giving every type and constant by hand is longer than TLA+'s implicit `INSTANCE`.

## Rationale and alternatives

- **TLA+'s implicit substitution.** `INSTANCE Consensus` gives `Value` and `chosen` by
  their names. Spock writes everything out (RFD0001), and a refinement mapping is where a
  silent match by name hides the most.
- **Refinement as a step property written by hand,** `f(self) == f(next) ||
  steps_to(f(self).next(), f(next))`, as a port can. That covers the steps but not the
  initial states, which a step property can't check, or fairness; without `use`, every
  port would repeat the higher-level spec as a second struct; and the report would name a
  function, not the refinement. `refines` says it once.
- **New IR for the checks.** An earlier draft added `ExprKind::StepsTo` and
  `Model::refines` for the engine to run. `enabled` of a generated action asks the same
  question, and the checks are a step property and a temporal property, so the engine
  needs nothing new.
- **A mapping per field instead of a function.** TLA+'s `WITH v <- e` maps each variable.
  A function to the higher-level `State` is the same mapping, already in the language, and
  can share work between fields.
- **Refining a model instead of a spec.** A model also gives constants and checks, which
  the refining model gives itself. A `spec` item names just the behaviors.
- **Doing nothing.** Ports keep these properties unported, and the oracle can't say PASS
  for a fifth of the corpus.

## Prior art

- **TLA+ and TLC:** `INSTANCE .. WITH` and `PROPERTY H!Spec`, which this RFD follows.
- **PlusCal translations:** Barriers, Peterson's LockHS and the PCR stages map labels to
  labels; the mapping functions are where those translations go.
- **Event-B:** refinement is part of the method, with gluing invariants that relate the
  states, proved rather than model checked.

## Unresolved questions

1. **Prophecy variables.** A history or stuttering variable is a field of the refining
   `State`, as LockHS shows. A prophecy variable guesses the future and needs its guesses
   to come true; no config in tlaplus/Examples needs one, so it is out of scope.
2. **Naming specs.** TLA+ names its formulas `Spec`, `FairSpec` and `LiveSpec`. This RFD
   writes `spec main`; should one name be the convention, or should a file's only spec
   need no name, as a file's only model needs no `--model`?

## Future possibilities

- **Proof obligations:** `refines` states what TLAPS would prove, `Spec => H!Spec`, and a
  future prover could take it from the model.
