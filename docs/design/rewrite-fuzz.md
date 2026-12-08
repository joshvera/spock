# Rewrite fuzzing: meaning-preserving rewrites of the corpus

Status: implemented (Dec 6 2026). A Fable review graded the first draft 2.5/5 and the first
build 3/5; this text describes the build after both rounds of fixes. Tool:
`redteam/engine/rewrite_fuzz.py`, on a shared library `redteam/rewrite.py`.

## Purpose and scope

Spock's front end (lexer, parser, name resolution, type checking, lowering to `spock_ir`),
its engine and its `--cover` goal machinery must give the same answers to two specs that
mean the same thing. The rewrite fuzzer checks this on the real corpus: each model of
`specs/*.spock` and `examples/*.spock` (229 models in 143 files at 0c1be6f) is checked before
and after a rewrite that RFD0001 says cannot change its meaning, and the observables the
rewrite preserves must be equal.

The fuzzer finds front-end and engine bugs that depend on spelling or layout: name
collisions (codegen emitted uncompilable Rust on one), name-order dependence, declaration
order dependence, span and normalization bugs in goal ids, and dead code that changes a
search. It does not test semantics no spec of the corpus exercises; `graph_fuzz.py` and the
`engine/*_fuzz.py` generators do that and can feed generated specs to the same rewrites.

Non-goals: a pretty-printer or an AST in Python. Spock has neither outside Rust; rewriting is
token-level, with the smallest structure each rewrite needs (bracket matching, top-level
item boundaries, statement boundaries in a step block).

## Soundness basis

Each rewrite cites the RFD0001 rule that makes it meaning-preserving. The rules used:

- N1 (Names): a file is one module; types and constructors share a namespace, constants,
  functions and actions share another; fields belong to their struct; locals shadow
  everything. Meaning depends on names only through which declaration each use resolves to.
- N2 (Values and their order): atoms and constructors are ordered by their position in the
  declaration, structs and tuples field by field in declaration order. No value order depends
  on a name's spelling.
- N3 (Meaning): a model is `Init /\ [][Next]_state /\ Fairness`; `Next` holds of steps
  `(s, t)` with `t` a successor of `next(s)`. A disjunct of `Next` that is never enabled adds
  no step.
- N4 (Grammar): items of a file and items of an `impl` are an unordered set of declarations;
  a block's `let`s and a step block's statements are ordered.

Known unsound rewrites, excluded:

- Reordering atoms in a model's `type T = {..}`, constructors of a variant type, or fields of
  a `struct` declaration: N2 changes value order, so `choose`, the printed order of sets and
  which equally short state a report shows.
- Reordering a step block's statements, `let`s, binders of `all`/`any`/`choose`, or the
  operands of `&&`/`||`: evaluation order decides which error (or none) a partial operation
  raises.
- Splitting an invariant `A && B` into two invariants: when `A` is false and `B` errors, the
  conjunction is false (short circuit) but `B` alone errors.

## Rewrites

`rewrite.py` lexes a file with the lexer's own token classes (`crates/spock_syntax/src/lexer.rs`:
words `[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+`, integers with an optional bit-vector suffix
lexed as one token, line and block comments, punctuation with longest match). Every rewrite
is a function `(closure, rng) -> Rewrite | None` over the file closure of a spec (the file and
every file its `use` items name, rewritten together), returning the new texts and file names,
the name map, and the observables it preserves. `None` means no eligible site.

Token-level scope analysis is conservative: a site whose words the tool can't classify is
ineligible, never guessed. A word is **local-bound in an action** if it appears anywhere in
that action in a binding position: a parameter, `let` and `require let` patterns, binders of
`all`/`any`/`choose` and comprehension `for`s (`x: T`, `x in S`), closure parameters, and
anything in a `match` arm pattern (pattern shorthand `Ctor { rm }` binds `rm`).

| id | rewrite | basis | preserves |
|---|---|---|---|
| R1 | **rename**: a bijection from identifier spellings to fresh spellings, applied to every word token of the closure; a renamed module's file is renamed with it | N1, N2 | all, through the map; IR equal modulo names |
| R2 | **reorder items**: shuffle top-level items, the `fn`/`action` items of each `impl`, and a model's items (never the elements of a list such as `invariants`) | N4 | all except error `message`/`location` (the constant reported first can change) |
| R3 | **reorder literal fields**: permute the `name: expr` entries of a struct or constructor literal in an expression (`..base` stays first); never inside `struct` or `type` items | field init is by name; `kind`/`cause` of errors equal (Q3) | all except error `message` |
| R4 | **dead action** (not on a random `next`, RFD0012, whose top must be its arms): `action zq_dead(self) -> State { require false; self }` in the state's `impl`, and a last branch `self.zq_dead()` of `next`'s top-level `any` (else `next`'s step becomes `any { { STEP }, self.zq_dead() }`) | N3 | all except the new action's goals, `unreachable`, lints |
| R5 | **constant field**: `zq_k: 0..=0` as the last field of the state struct, `zq_k: 0` in every literal of it without `..base` | N2; a one-value type keeps every enumeration of the struct the same size | all except state contents and `spock types` |
| R6 | **insert `require true;`** before a statement or the step of a step block (not in an action that draws `random`) | N3 | all; guard goals keyed by id (ids digest text and occurrence), plus one new goal |
| R7 | **extract a guard**: `require E;` becomes `require self.zq_g(p1, ..);` with `fn zq_g(self, p1: T1, ..) -> Bool { E }` in the same `impl`. Eligible when E's free words are `self`, parameters of the action (typed in its signature, not rebound in it), words bound inside E, and globals not local-bound anywhere in the action | N1 | verdict, counts, cover actions; that action's guard goals not compared |
| R8 | **inline a function**: `self.f()` of a non-recursive `fn f(self) -> T` of the same `impl` becomes `(EXPR)` when the body is one expression, `({ LETS; EXPR })` only when it has `let`s (a braced expression without `let` is a set literal), when no free word of the body is local-bound in the caller | N1 | as R7 for the callers' guards |
| R9 | **reorder `next`'s top-level `any`** | N3 | on base `ok` with a complete search: all counts and cover statuses. On a violation: only "not ok", and the violation's depth when neither side is an error; the violated name only with one invariant and no property |
| R10 | **layout**: whitespace, newlines and comments between tokens, `require` conditions included (goal ids digest a condition's syntax tree, not its text: issue #71, `cases.rs` `canonical`) | lexer | all, ids included; `spock types` output byte-equal |
| R12 | **qualify/unqualify constructors**: `Read` to `Pc::Read` (any word naming a constructor that is never local-bound in the file), and back where the constructor's name is unique in the module | N1 | IR equal modulo spans |
| R13 | **literal shorthand**: `S { x }` to `S { x: x }` and back, in expressions | grammar | IR equal modulo spans |
| R14 | **`Self` and the struct name**: `Self {` to `State {` and back inside `impl State` | N1 | IR equal modulo spans |
| R15 | **method call forms**: `self.f(a)` to `State::f(self, a)` and back for `f` of the enclosing `impl` | N1 | IR equal modulo spans |

R11 (parenthesize) is dropped: it reaches only the parser, and its one interesting effect,
goal ids, was issue #71, fixed by digesting the syntax tree, which keeps no parentheses
(`cases.rs` `an_id_ignores_comments_and_redundant_parentheses`). Rewrites compose: a run applies 1 to 3 rewrites in sequence,
and the preserved set is the intersection.

### R1 in detail

Reserved spellings, never renamed and never produced, computed at run time from the front
end and pinned by a test that lists the core built-ins it must contain: the lexer's keywords;
every identifier-shaped string a front-end `match` arm or `==`/`!=` compares a name against
in `spock_types/src` and `spock_syntax/src` (built-in types, functions, methods such as
`len`, `update`, `maps`, `enabled`, temporal operators, `expect` forms); and the model
setting keys (`SETTINGS` in `lower.rs`). Model keys are handled by position, not spelling:
the first word of a model or `spec` item before `=` is never renamed, so an action named
`init` is renamed while the key `init` stays. Internal IR local names (`next`, `step`, `self`,
`arg`, `mapped`, `target`, read from `frame.add` calls) are masked in the IR oracle together
with their images.

A word that occurs only at key positions is not a candidate, so a second rename can't map a
fresh spelling onto an image the first rename already produced; a composed rename is asserted
to be a bijection.

Every other word of the closure is a candidate, including `State`, `init`, atoms, module
names (with their file) and model names (the command line goes through the map). A rename
picks a random subset of candidates, or all of them, and maps each to a spelling absent from
the closure and from the reserved set, drawn from plain fresh words (`zq17`), words special
to a code generator's target (Rust and TypeScript keywords and prelude names: `loop`, `move`,
`crate`, `super`, `mut`, `ref`, `dyn`, `async`, `await`, `yield`, `unsafe`, `where`, `Vec`,
`String`, `Box`, `Result`, `Ok`, `Err`, `Default`, `Clone`, `new`, `default`, `from`, `into`,
`clone`, `function`, `interface`, `typeof`, `delete`, `number`, `string`, `undefined`), names
that differ from another name of the closure only in case or a leading underscore, and very
long names. Fresh spellings never merge two existing spellings: reusing a spelling across
namespaces needs name resolution, which a token-level tool doesn't have (dropped).

## Oracles

Per model, the base spec and each rewritten spec run with `--workers 1 --no-cache` and an
isolated cache. Base results are computed once per model and reused across seeds.

1. **IR modulo names** (R1, R10, R12-R15): `spock check --ir`, with the `files` paths
   masked, every word inside a quoted string mapped through the rename (names are composite:
   `State::init`, range bounds `N - 1`, lifted closures), and spans masked, is byte-equal.
2. **Check**: `spock check --json`, compared as parsed JSON: `outcome.kind`, the violated
   name (mapped), error `cause`, `len(trace)`, `distinct`, `generated`, `depth`,
   `distinct_by_depth`. Never `message` or `location`.
3. **Cover**: `--cover guards` (action goals left the trunk on Dec 8; unreachable actions
   are compared with the summary flags). Guard goals by `id` where the rewrite keeps ids and by (action, `require`,
   `part`) under R1; `status`, `form`, witness length; the summary flags.
4. **Cases**: the base run's case files (`--cases DIR`), names mapped, replayed on the
   rewritten spec with `spock cases check`; and for rewrites that keep successor order each
   case's `inputs` equal.
5. **Types**: `spock types` output equal through the map, and `--lang rust` refuses on
   both sides or neither. With `--codegen` (nightly) the rewritten model's Rust and
   TypeScript output is compiled by `redteam/codegen/compile_corpus.py`.

Guard goals under a rewrite that edits code: only goals of actions whose `require`
conditions the rewrite edited (`touched`) are exempt; every other goal compares by id. A base
model that fails to load, crashes or times out is itself a finding (`BASE-*`), so a broken
base never makes the oracles vacuous. `--cover` runs only on models whose plain check passes
(it needs a complete search), and `cases check` replay is skipped above 5000 initial states
(bakery's 655,200 took over 300 s).

A mismatch is reported only after both sides are run again and agree with themselves. A
rewritten spec that fails to load is `REFUSED`, counted per rewrite: R7/R8 refusals
(likely a scope-analysis gap in the tool) are triaged apart from the rest. Each finding
writes both closures, the rewrite log and both outputs to `OUT/<seed>/`, and a JSON line to
`OUT/log.jsonl`.

## Corpus, budget and CI

Every `model` of `specs/*.spock` and `examples/*.spock` (229 models, 143 files at 0c1be6f).
23 models take over 10 s on one worker; they are listed in `redteam/engine/rewrite_slow.txt`
and run with `--max-distinct` (default 20000). Under a cap, counts compare only for
rewrites that keep successor order; R9 then compares nothing but loading.

- CI job `rewrite-fuzz` in `testbeds.yml`: the unit tests, then 458 seeds (2 per model),
  offset by the run number so pushes explore new rewrites, on 4 cores. A finding prints its
  seed; `rewrite_fuzz.py SEED SEED+1 --offset N` reproduces it.
- Long (`long-rewrite`): 6,870 seeds (30 per model) with `--codegen --tsc`, on `long=true`
  dispatch and nightly.
- `graph_fuzz.py` uses `rewrite.py`'s R2 (impl items) and R9 on its rendered text, keeps
  its own always-true `require` and helper rewrites, and its own goal-id expectations.

## Issues found

Fixed in this change, each with a test:

- A constructor literal accepted a field twice: `Prepared { rm: 1, v: 2, rm: 3 }` loaded with
  `rm` = 3 (`lower.rs` checked duplicates for struct literals only). Now refused.
- Codegen (R1 under `--codegen`): a model type named `Ord` or `Sized` made the Rust driver
  uncompilable (it collided with prelude traits the driver uses); an action named `new`
  became a TypeScript construct signature. `redteam/codegen/fixtures/awkward_names.spock`
  covers both.

Open, not fixed here:
- RFD0001's namespaces aren't enforced: `const c` and `fn c` coexist, a struct and a
  constructor can share a name; a const or fn then wins over a constructor where a constructor
  is expected. A `match` arm binder named like a constructor is refused, against "locals
  shadow everything".
- Goal ids change with comments and spacing between tokens in a condition, and with
  parentheses around it.
- `spock cases check` is slow with many initial states (bakery, 655,200: over 300 s).

Limitations: the tool's scope analysis is token-level and conservative, so R7 and R8 skip
sites they can't classify; R8, R14 and R15 stay inside one file; R9 compares only weak
observables on a violating model; slow models run under `--max-distinct`.

## Answered questions

- Q1 cross-namespace reuse: legal in several pairs, but needs resolution; dropped.
- Q2 spelling dependence: none found; front-end hash maps are lookup-only, sorts by name
  only in warnings and manifests. Compare parsed JSON (object keys print sorted).
- Q3 literal field order: lowering evaluates in declaration order for plain literals and in
  written order for `..base` updates; `kind` and `cause` stay equal.
- Q4 binders: the list under "Rewrites" is the complete set the tool recognises.
