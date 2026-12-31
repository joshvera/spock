# RFD0009 - Contracts, symbolic checking, and automatic proofs

- Feature Name: `contracts_and_proofs`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-12-02

## Summary

Spock checks refinements and contracts in the explicit engine and uses
the same typed program for symbolic search and induction.

1. Type aliases, structs and fields accept `where` predicates. Functions
   and actions can state preconditions with `requires` and postconditions
   with `ensures`. Explicit search checks these on actual calls and states.
2. `spock check --symbolic --depth k` checks bounded runs over large or
   unbounded domains. `spock prove` checks inductive invariants, function
   postconditions and safety refinement. A failed step can produce a
   counterexample to induction. A failed function proof can show the
   parameter values that contradict its guarantee.
3. Lean 4 export remains a proposal. The existing Lean development does
   not establish correctness of the new implementation.

Suite selection, `expect` grading, exit codes and proof progress follow
[RFD0021](RFD0021-unified-suites-and-proof-progress.md). The rules for
`Nat` follow [RFD0018](RFD0018-natural-numbers.md).

## Motivation

Finite explicit-state checking finds most protocol bugs in milliseconds, and spock checks
millions of states in seconds. Three problems motivated this design.

1. **Wrong helpers and bad data hide until an invariant happens to notice.** A helper that
   computes a wrong quorum or looks up a missing key often silently checks a slightly
   different protocol. A predicate on the value or on the call can expose the error at its source.
2. **Bugs that only appear past the model's bounds.** A quorum formula `(n + 1) / 2` passes
   every odd-sized model (`N = 3`, `N = 5`) and breaks at `N = 4`. A race may need 3
   clients when the model checked 2, or an unbounded ballot/epoch counter. Checking a
   finite instance cannot prove safety for all `N`.
3. **TLA+'s answer is split across three incompatible tools.** In TLA+, users check finite
   models in TLC, bolt Snowcat `@type:` annotations on to check symbolically in Apalache,
   and then write hundreds of lines of manual hierarchical proofs in TLAPS — much of which
   only compensates for TLA+ being untyped.

Spock already has a static type system. When we encoded three real TLAPS proofs from
`tlaplus/Examples` directly as typed SMT-LIB2 and ran Z3 5.4.1 on an Apple M4 Pro:

| Protocol (unbounded) | Manual TLAPS proof | Z3 5.4.1 (no proof script) |
|---|---|---|
| `TwoPhase` (any `RM`) | 154 lines (`TwoPhase_proof.tla`) | **17.0 ms** (all 3 VCs `unsat`) |
| `SimpleAllocator` (any `Clients`, `Res`) | 122 lines, 5 levels | **10.1 ms** (`unsat`) |
| `EWD840` (any `N >= 1`) | 78 lines safety | **265.3 ms** (all 3 VCs `unsat`) |

In all three cases, spock's types eliminate `THEOREM TypeCorrect`, action splitting
eliminates the manual `<2>1..k` case split, and typed arrays eliminate untyped set-theory
rewrites. The user writes only the inductive invariant.

## Goals

- **Ladder, not a wall:** checking small models stays instant; contracts are opt-in;
  `spock prove` asks only for invariants and contracts, never proof scripts.
- **No false claims:** if the solver returns `unknown` or times out, report `unknown` and
  name the cause plainly. Never silently drop an obligation.
- **Actionable failures:** every failed proof obligation decodes the solver's model back
  into spock syntax (pre-state, action with arguments, post-state, and the failing
  conjunct), fast enough for both humans and coding agents to iterate in a sub-second loop.
- **One source of truth:** `spock_smt` reads the same `spock_ir::Program` as
  `spock_engine`. Bounded symbolic checking is cross-checked against all 179 models in
  `specs/pairs.json`.
- **Zero overhead when unused:** specs without `where` or `requires`/`ensures` compile to
  identical machine code in `spock_engine`.
- **Pure-Rust build:** talk to `z3` (or `cvc5`) over SMT-LIB2 stdin/stdout so
  `cargo install spock-cli` stays fast and needs no C++ toolchain.

## Non-goals

- **No proof language or tactic engine inside spock.** Hand-written proofs belong in Lean 4
  via `spock export --lean`.
- **No dependent type theory or trusted proof kernel in spock.**
- **No unbounded liveness proofs in the first slices.** Ranking functions for `eventually`
  and `leads_to` come after safety, contracts, and refinement proofs work reliably.
- **No mandatory solver trigger annotations** (`#[trigger]`) for ordinary specs.

## Guide-level explanation

### 1. Type refinements and function contracts

#### Supported state predicates

A state field can name its own value in a Boolean predicate. A predicate after the
closing brace can refer to the entire state through `self`.

```rust
struct State {
    balance: Int where balance >= 0,
    limit: Int,
} where self.balance <= self.limit
```

The front end adds named invariants `where State.balance` and `where State` before
explicit invariants. The checker tests them on initial and successor states, including
a state excluded by a constraint. A violation reports the offending state. With
the default expectation of success, `spock check` exits 1 for this mismatch.
With `--ignore-expect`, it returns the raw invariant violation code 12.
Both `spock check --symbolic` and `spock prove` check the same predicates.
An explicit `inductive` list must imply these invariants too.

A user-defined `view` still determines which states the explicit checker explores,
even with `--exact`. States with equal views must agree on each refinement and have
equivalent future behavior (RFD0007). For example, a constant view can hide a later
balance violation by merging a changed account with its initial state.

To reuse a predicate, declare an alias such as `type Positive = Int where self > 0;`
and give each relevant state field the type `Positive`. Here `self` means the value
of that field. Each use has a separate check. For example, the field `limit: Positive`
gets the invariant `where State.limit (Positive)`.

A state can hold a refined struct directly. Given `struct Account { balance: Int }
where self.balance >= 0` and `struct State { debit: Account, credit: Account }`,
the checker creates two invariants, `where State.debit (Account)` and
`where State.credit (Account)`. Both point to the original predicate. A clause
on the balance field itself gives the name `where State.debit (Account.balance)`
for the first account.

Predicates follow alias chains, record fields, tuples, sets, sequences, map
keys and values, and the payloads of the selected variant. For example,
`Seq<Option<Positive>>` checks every `Some` value and skips `None`. Write a
refined alias for a variant payload. A concrete constant must satisfy its
type when initialized, even if no state reads it. An abstract constant ranges
over values satisfying its predicates. The prover checks the satisfiability
of the resulting assumptions by default.

A refined alias used in a concrete signature supplies a precondition on
each parameter and a postcondition on the result. These checks precede the
explicit clauses at the same boundary. Refined generic declarations and
refined aliases in local annotations or higher-order signatures have no
implicit checks and are rejected. Generic functions can declare explicit
contracts on their instantiated parameters.

#### Function and action contracts

```rust
fn debit(balance: Int, amount: Int) -> Int
    requires amount >= 0
    requires amount <= balance
    ensures result == balance - amount
    ensures result >= 0
{
    balance - amount
}

struct State { balance: Int where balance >= 0 }
impl State {
    action init() -> State { State { balance: 2 } }
    action pay(self, amount: Int) -> State
        requires amount > 0
        ensures result.balance < self.balance
    {
        require self.balance >= amount;
        State { balance: debit(self.balance, amount) }
    }
    action next(self) -> State { self.pay(1) }
}
model account {
    init = State::init;
    next = State::next;
    deadlock = false;
}
```

`pay(0)` violates the precondition on entry. When the balance is zero,
`pay(1)` passes the precondition and the `require` guard disables the step.
No postcondition runs on a disabled step. In a nondeterministic action each
yield has its own postcondition check, including calls nested in other
actions. `result` is scoped to the postcondition. `self` and the other
parameters still denote the original inputs.

`spock check` reports the shortest failing prefix, clause location, arguments
and, for a postcondition, the returned value. The raw exit code is 12.
`expect = contract;` accepts any contract violation and
`expect = contract(State::pay);` selects one owner. A runtime error while
evaluating the predicate is still an evaluation error. The GPU path delegates
models with contracts to the CPU so the diagnostic survives.

`spock check --symbolic` checks calls on the bounded paths it explores.
`spock prove` also checks each function with postconditions on its
typed input domain, even when the model makes no calls to it. By default it checks that some
input satisfies the preconditions. An impossible domain produces a vacuity
failure. A counterexample to induction alone cannot establish that an
expected failure is reachable. Existing SMT limits on recursion and random
actions still apply.

### 2. Proving safety for every size (`spock prove`)

In `specs/two_phase.spock`, a finite model binds `type RM = {r1, r2, r3};`. To prove
`State::consistent` for **any** number of resource managers, leave `type RM;` unbound and
supply an inductive invariant (a single function, or a list of conjunct functions):

```rust
model all_rms {
    init = State::init;
    next = State::next;
    invariants = [State::consistent];
    inductive = [
        State::inv_decision_mutex,
        State::inv_tm_msgs,
        State::inv_prepared_sent,
        State::inv_committed_all_prepared,
        State::inv_aborted_reason,
    ];
}
```

Running `spock prove two_phase.spock --model all_rms`:

```text
all_rms: proved, 38 obligations in 0.04 s (z3)
  init => inductive (5/5)
  inductive /\ next => inductive' (32/32 across 7 actions)
  inductive => invariants (1/1)
```

If an inductive invariant is too weak, say `State::inv_aborted_reason` is missing, spock
reports the exact action and conjunct that failed with a concrete two-state counterexample
to induction (CTI):

```text
error: State::rm_choose_to_abort(r0) does not preserve State::inv_decision_mutex
counterexample to induction (pre-state satisfies inductive, may be unreachable):
  pre   rm_state = {r0 -> Working, r1 -> Committed}
        tm_state = Done { committed: true }
        tm_prepared = {r0, r1}
        msgs = {Commit}
  step  State::rm_choose_to_abort(r0)
  post  rm_state = {r0 -> Aborted, r1 -> Committed}
        ...
all_rms: failed, 1 of 33 obligations failed in 0.03 s (z3)
```

A human or coding agent reads that CTI, sees why the pre-state is impossible (`Commit` is
in `msgs` while `r0` is still `Working` without having sent `Prepared`), adds the missing
conjunct to `inductive`, and reruns `spock prove`.

If a spec also defines a small finite model (e.g. `three_rms`), `spock check` kills bad
candidate invariants in milliseconds with a reachable counterexample before `spock prove`
ever asks the solver.

### 3. Bounded symbolic checking (`spock check --symbolic`)

For specs with huge or unbounded data (e.g., unbounded integers, large sets, or open
constants) where explicit-state search explodes:

```text
$ spock check quorum.spock --model any_n --symbolic --depth 10
```

spock unrolls `Init(s0) /\ Next(s0, s1) /\ ... /\ Next(s_{k-1}, s_k)` in Z3 and checks
every invariant, contract, and step property up to depth `k`, printing a concrete shortest
counterexample trace if any violation exists within `k` steps.

### 4. Exporting hard proofs to Lean 4 (`spock export --lean`)

When an obligation needs strong mathematical induction (such as Paxos's `SafeAtMonotone`
over ballot numbers) or cardinality reasoning that Z3 reports as `unknown`:

```text
$ spock export voting.spock --model all_acceptors --lean > Voting.lean
```

This writes a self-contained Lean 4 file with the spec's types, `init`, `next`,
`assumptions`, `inductive`, and `theorem` stubs (`sorry`) for the remaining proof
obligations.

## Reference-level explanation

### Language and IR changes (coordinated with front-end session)

The parser recognizes `where`, `requires` and `ensures` in declaration
positions. They remain ordinary identifiers elsewhere.

1. **Type refinements.** Lower each predicate to a named function. Project it
   through the containing type at every stored occurrence. State predicates
   become invariants, concrete constant predicates become initializer
   postconditions and abstract constant predicates become model assumptions.
   The base value representation stays unchanged.
2. **Function and action contracts.** A strict let at entry or return
   evaluates `Builtin::Contract`. Its owner distinguishes a function ID
   from an action ID. The arguments are the predicate, the original parameter
   locals in order, and the bound result for a postcondition. The validator
   checks ownership, arity, Boolean types and the argument bindings. Native
   and VM execution share a failure instruction, and only its failing path
   materializes values for the diagnostic. The SMT encoder carries the clause
   and source span through the evaluation guards of each call.
3. **Unbounded models and `inductive`:**
   - Today `spock_types` requires every `type T;` and `const C: Ty;` to be bound in a
     `model`. For proof/symbolic models, allow leaving `type T;` or `const C: Ty;` unbound
     (represented in `spock_ir` as `TypeDefKind::Abstract` and `Const::Abstract(Ty)`).
   - `spock_engine` (explicit-state checker) refuses abstract types/constants with a sharp
     two-way error: `"bind const N = ..; for spock check, or run spock prove / spock check
     --symbolic"`.
   - Add `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub inductive: Vec<FnId>`
     to `spock_ir::Model` (each `fn(self: State) -> Bool`). When empty, `spock prove`
     treats `model.invariants` as the inductive invariant directly.

### The SMT crate (`crates/spock_smt`)

New workspace crate owned by the engine session. Links `spock_ir` (no C++ FFI); talks to an
external SMT-LIB2 solver (`z3 -in`, or `cvc5 --lang smt2 --incremental`) over pipes.

#### Type encoding

| spock type | SMT-LIB2 sort | Side condition (`TypeOK`) |
|---|---|---|
| `Bool` | `Bool` | `true` |
| `Int` | `Int` | `true` |
| `Nat` (RFD0018) | `Int` | `(<= 0 x)`, no upper bound |
| `lo..=hi` | `Int` | `(and (<= lo x) (<= x hi))` |
| `type T;` (unbound) | `(declare-sort T 0)` | `true` (nonempty by SMT-LIB) |
| `type T = {a, b};` | `(declare-datatypes ((T 0)) (((a) (b))))` | `true` |
| Variants / structs | `(declare-datatypes ...)` | recursive `TypeOK` on fields |
| `Set<T>` | `(Array T Bool)` | `(forall ((x T)) (=> (select s x) (TypeOK_T x)))` |
| `Map<K, V>` (total) | `(Array K V)` | `forall k: TypeOK_K(k) => TypeOK_V(m[k])` |
| `Map<K, V>` (partial) | `(Array K (Option V))` | domain membership + `TypeOK_V` |
| `Seq<T>` | `(Seq T)` (or `(len: Int, data: Array Int T)`) | `0 <= i < len => TypeOK_T(data[i])` |
| `T where P` | same as `T` | `(and (TypeOK_T x) (P x))` |

Detecting total maps statically (initialized via `{ k -> v for k: K }`, updated only with
`.update(k, v)`, never `.remove(k)`) lets `rm_state: Map<RM, RMState>` encode directly as
`(Array RM RMState)` with zero `Option` wrapping — the exact encoding that gave 17 ms on
`TwoPhase` and 265 ms on `EWD840`.

#### Action encoding and VC splitting

Each `Action` in `spock_ir` compiles by symbolic execution into a list of **branch
transitions**, one per leaf of `any { a, b }` (matching `spock_engine`'s step-naming sites):

- `let x = e;` -> `let`-binding / fresh SSA constant
- `require c;` -> path condition conjunct
- `let x = one_of(D);` / `any x in D { ... }` -> fresh Skolem constant `x` + `x in D`
- `Self { ..self, f: v }` -> post-state field equalities
- `m.update(k, v)` -> `(store m k v)`

For `spock prove`, the obligations are:

1. **Vacuity checks** run by default. `--no-vacuity` disables them.
   Assumptions must be satisfiable. When a state proof would otherwise succeed,
   at least one initial branch must be enabled under those assumptions. This asks
   for one witness across all parameter assignments. It does not establish
   initialization for every allowed parameter value or reachability of every action.
   Assumption-only models have no state obligations. An empty `init` never satisfies
   an expected assumption failure.
2. **Initiation:** for each branch `I` of `init` and each conjunct `C` of `TypeOK /\ Ind`
   (and `initial` parts of `properties` / `refines`):
   `assumptions /\ I(s) => C(s)`.
3. **Consecution:** for each branch `A` of `next` and each conjunct `C` of `TypeOK /\ Ind`:
   `assumptions /\ TypeOK(s) /\ Ind(s) /\ A(s, s') => C(s')`.
   (Because `A(s, s')` is an existential over action parameters, skolemizing them at the
   top level keeps all parameters quantifier-free.)
4. **Safety & Refinement:**
   - For each `Inv` in `invariants` (and `always(state)` in `properties`/`refines`):
     `assumptions /\ TypeOK(s) /\ Ind(s) => Inv(s)`.
   - For each `P` in `step_properties` (and `always(step)` in `properties`/`refines`) and
     each branch `A` of `next`:
     `assumptions /\ TypeOK(s) /\ Ind(s) /\ A(s, s') /\ (s != s') => P(s, s')`.
5. **Function contracts:**
   - For each `fn f(x)` with `ensures`:
     `assumptions /\ TypeOK(x) /\ requires(x) => ensures(x, body(x))`.
   - For each call `f(e)` reachable under `Init`, `Next`, or `Ind`:
     `assumptions /\ context => requires(e)`.

Each obligation is an independent small SMT query, executed in parallel via `rayon` with a
per-VC timeout (default 10 s, configurable via `--timeout`).

#### Decoding counterexamples

When a VC returns `sat`, `spock_smt` runs `(get-model)` (using `(set-option :model.compact true)`
and evaluating the concrete expressions for pre-state fields, action arguments, and
post-state fields):

- Uninterpreted sort elements (`RM!val!0`, `RM!val!1`) render cleanly as `r0`, `r1` (using
  the sort name's lowercase prefix).
- Sets and maps evaluate over the finite universe of elements appearing in the solver
  model, rendering as ordinary spock `{...}` and `{k -> v}` literals.
- The decoded `State` values reuse `spock_report` so CTIs print in the exact same style as
  `spock check` counterexamples.

#### Integer semantics (`Int`)

Following TLA+ (where TLC uses 32-bit integers while TLAPS and Apalache reason over
mathematical integers), `spock prove` and `spock check --symbolic` interpret `Int` in states,
actions, and predicates as unbounded mathematical integers (SMT-LIB2 `Int`). Unbounded
counters, watermarks, and logical clocks (`clock' = clock + 1`) therefore do not fail
induction with spurious `i64::MAX` overflow counterexamples, while explicit-state
`spock check` still enforces 64-bit signed overflow per RFD0001. Concrete `const`
definitions still check 64-bit overflow, and division/remainder by zero remain
well-definedness checks everywhere. `Nat` is likewise unbounded here, with a nonnegative type
predicate; each `Int`-to-`Nat` conversion is a `negative Nat` well-definedness obligation,
not a hypothesis added to `next` ([RFD0018](RFD0018-natural-numbers.md)).

#### Rational semantics (`Rational`)

In states, actions and predicates, `spock prove` and `spock check --symbolic` use
unbounded mathematical rationals. The SMT encoding uses `Real` in the linear
fragment. Multiplication requires a constant operand and division requires a
nonzero constant divisor. Explicit checking and concrete `const` evaluation
require the reduced numerator and positive denominator to fit signed 64-bit
integers.

The decoder applies signs and reduces quotients before checking those bounds.
A witness outside them still establishes the solver's verdict. For example,
halving 1 repeatedly produces `1/9223372036854775808` at depth 63. A symbolic
report keeps states 0 through 62 and includes `trace_decode_error` with the
first omitted state (numbered from zero), field or argument, and value. The
prefix's last state may still satisfy the invariant. A failed proof keeps each
decodable side of the counterexample to induction and includes `decode_error`
on the failure. JSON omits both diagnostic fields when decoding succeeds.

#### Decidability and `unknown` diagnostics

Following Ivy [S4, S5], `spock_smt` checks whether each VC lies in the decidable
stratified / EPR fragment (no quantifier alternation cycles across uninterpreted sorts, no
nonlinear integer arithmetic, no `.len()` on unbounded sets, no recursive functions).

- When a VC returns `unknown` or hits `--timeout`, spock reports `unknown` (never `proved`
  and never `failed`) along with the specific construct(s) that left the decidable fragment
  (e.g. `Set::len on unbounded Set<Node>`, `nonlinear multiplication`, `recursive fn foo`)
  and suggests bounding the domain, adding an assumption, or exporting to Lean 4.

#### Exit codes for `spock prove`

On main, [RFD0021](RFD0021-unified-suites-and-proof-progress.md) supersedes the default
CLI policy with shared expectation-graded suites: 0/matched, 1/unexpected semantic answer,
15/incomplete and 150/error. Multiple models/files use one worker budget. Full output
shows live, model-scoped phases and actual obligation counts on stderr; quiet and JSON
suppress progress. A CTI is not a reachable bug without independent reachability evidence.

The table below is the actual-outcome interface, retained by `--ignore-expect` for debuggers
and oracles; it is not permission to call unknown/unchecked or empty proof scope complete.

| Code | Meaning |
|---|---|
| 0 | All obligations proved (`unsat`) |
| 10 | Contradictory assumptions or no enabled initial branch (vacuous proof) |
| 12 | An invariant, inductive step, or contract failed (`sat` with concrete CTI) |
| 13 | A step property or refinement safety obligation failed (`sat` with concrete CTI) |
| 15 | One or more obligations returned `unknown` or timed out (none failed) |
| 150 | Error (spec error, solver missing, unsupported construct) |

### Ownership

- **Front-end session:** syntax, parser, type-checker, and lowering for `where`,
  `requires`/`ensures`, `inductive = [...]`, abstract `type`/`const` in proof models,
  `spock_report` formatting, and CLI subcommands (`spock prove`, `--symbolic`,
  `spock export --lean`).
- **Engine session:** `spock_engine` dynamic checks for `where` and `requires`/`ensures`,
  `crates/spock_smt` (SMT-LIB2 translator, parallel solver driver, CTI decoder, bounded
  symbolic checker), Lean 4 emitter, and corpus validation against `tlaplus/Examples`.
- **`spock_ir` contract:** announced and agreed before each slice.

### Testing and validation

1. **Dynamic contracts (Slice 1):**
   - Unit tests in `spock_engine` (1 & 4 workers) for `where` on types/fields/collections
     and `requires`/`ensures` on helpers, recursive calls, and actions.
   - Compare unannotated models in `specs/pairs.json` with the previous
     binary. Record bounded runs separately from exhaustive checks.
   - Exercise Cartesian products, nested calls, short-circuiting and
     disabled actions in both execution and proof tests.
2. **Bounded symbolic checking (Slice 2 — built-in 179-model oracle):**
   - Run `spock check --symbolic` against all 179 models in `specs/pairs.json`:
     - Every safety violation with shortest counterexample depth `d` must be `unsat` at
       `d - 1` and `sat` at `d`, and the decoded counterexample trace must pass
       `spock trace` (reproducing the exact invariant/property violation!).
     - Every passing model checked up to its diameter must be `unsat`.
   - That cross-checks `spock_smt`'s entire translator against `spock_engine` and TLC!
3. **Unbounded proofs (Slice 3 — TLAPS corpus validation):**
   - Port the inductive invariants from `tlaplus/Examples`'s TLAPS proofs into existing
     `specs/*.spock` models and verify `spock prove` discharges them for arbitrary sizes:
     - `TCommit` (`TCommit_proof.tla`)
     - `TwoPhase` (`TwoPhase_proof.tla`)
     - `SimpleAllocator` (`SimpleAllocator_proof.tla`)
     - `EWD840` (`EWD840_proof.tla`, safety + refinement of `SyncTerminationDetection`)
     - `KeyValueStore` (`KeyValueStore_proof.tla`)
     - `DiningPhilosophers`, `ReadersWriters`, `Peterson`, `LamportMutex`
   - **Mutation test on every proof:** drop each conjunct of `inductive` or introduce a
     protocol bug, and verify `spock prove` catches it with a concrete CTI that passes
     syntax/type checks.
   - **Vacuity check:** verify `assumptions` is satisfiable on every proved model.
4. **Lean 4 export (Slice 4):**
   - Export `TwoPhase`, `EWD840`, and `Voting` (Paxos) to Lean 4 and verify the generated
     files type-check cleanly with `lean`.

### Rollout

1. **Slice 1.** The explicit engine checks `where` on types and fields,
   and `requires` and `ensures` on functions and actions without an external
   solver. The same clauses feed bounded checks and induction.
2. **Slice 2 (SMT core + Bounded symbolic checking):**
   `crates/spock_smt` with Z3 SMT-LIB2 backend; `spock check --symbolic --depth k`
   validated against all 179 models in `specs/`; fixed-model `spock prove`.
3. **Slice 3 (Unbounded proofs — TLAPS territory):**
   Abstract `type`/`const` models, `inductive = [...]`, parallel `(action, conjunct)` VCs,
   decoded CTIs, vacuity checking, and refinement proofs. Validated against the TLAPS
   corpus above.
4. **Slice 4 (Lean 4 export):**
   `spock export --lean` for theorems beyond automatic SMT (Paxos `SafeAtMonotone`,
   cardinality/pigeonhole lemmas, liveness).
5. **Slice 5 (Future):**
   Automated inductive invariant inference (IC3PO / Endive / agent CTI loop) and ranking
   functions for unbounded liveness proofs.

## Drawbacks

- **External solver dependency for `prove` and `--symbolic`.** Users need `z3` (or `cvc5`)
  installed on `PATH`. Ordinary `spock check` and `spock trace` of concrete
  models remain self-contained with zero external dependencies; a suite command that routes
  an eligible abstract model to proof may need the solver too.
- **SMT unpredictability outside EPR.** Unbounded cardinality (`.len()`), nonlinear
  arithmetic, and quantifier cycles can yield `unknown` or slow down. Clear diagnostics and
  per-VC splitting/timeouts mitigate this, but cannot eliminate undecidability.
- **Two evaluation engines to keep in sync.** Every new `spock_ir` expression or operator
  must be lowered to both `spock_engine` and `spock_smt`. The 179-model symbolic oracle
  prevents drift.

## Rationale and alternatives

- **Link `z3` via C++ FFI (`z3` crate) vs SMT-LIB2 child process:**
  Linking Z3 adds a multi-minute C++ build and breaks simple `cargo install spock-cli`.
  SMT-LIB2 over pipes is pure Rust, works identically with both `z3` and `cvc5`, makes
  every query inspectable (`--dump-smt` for debugging), and adds <5 ms per process (even
  less with a small worker pool of persistent `z3 -in` processes using `push`/`pop`).
- **Build a hierarchical proof language like TLAPS (rejected):**
  Rebuilds a proof assistant poorly. Automatic SMT handles the 80% case (and 100% of
  boilerplate); Lean 4 with Mathlib is vastly better for the hard 20%.
- **Check contracts only statically, not dynamically (rejected):**
  Checking `where` and `requires`/`ensures` dynamically in `spock_engine` gives immediate
  value with zero solver setup and catches bugs on finite models in milliseconds.
- **Require `inductive` to be a single monolithic function (rejected):**
  Allowing `inductive = [c1, c2, ...]` (and also splitting top-level `&&` inside a single
  function) lets spock prove conjuncts in parallel and report *which* conjunct broke.

## Unresolved questions

1. **`inductive` placement:**
   - (a) a model setting `inductive = [State::inv1, State::inv2];` alongside `invariants`;
   - (b) an annotation on invariant functions themselves.
   Recommendation: (a) — the same spec can have different models with different inductive
   invariants, and `..base` model inheritance works automatically.
2. **Pre-flight finite check before `spock prove`:**
   Should `spock prove` on a concrete model run `spock_engine` first to reject non-invariants
   fast, or go straight to SMT unless `--preflight` is passed? Recommendation: on concrete
   models, go straight to SMT (each VC is milliseconds and `spock check` is already one
   command away), and document the `spock check` -> `spock prove` workflow in `SKILL.md`.

### Out of scope

- Unbounded liveness proofs (ranking functions / `NaturalsInduction`).
- Automatic inductive-invariant synthesis (deferred to Slice 5, after CTIs are solid).

## References

- Research note and empirical Z3 benchmarks: `ai-research/personal/spock/proofs-and-contracts/`.
- TLAPS: Cousineau et al., *TLA+ Proofs*, FM 2012; proofs in `tlaplus/Examples`.
- Apalache: Konnov et al., *TLA+ Model Checking Made Symbolic*, OOPSLA 2019;
  Konnov, Kuppe, Merz, *Specification and Verification with the TLA+ Trifecta*,
  arXiv:2211.07216.
- Ivy: Padon et al., *Ivy: Safety Verification by Interactive Generalization*, PLDI 2016;
  McMillan & Padon, *Ivy: A Multi-modal Verification Tool for Distributed Algorithms*,
  CAV 2020.
- Verus: Lattuada et al., *Verus: Verifying Rust Programs using Linear Ghost Types*,
  OOPSLA 2023.
- IronFleet: Hawblitzel et al., *IronFleet: Proving Practical Distributed Systems Correct*,
  SOSP 2015.
- IC3PO & Endive: Goel & Sakallah, FMCAD 2021; Schultz, Dardik, Tripakis, FMCAD 2022.
