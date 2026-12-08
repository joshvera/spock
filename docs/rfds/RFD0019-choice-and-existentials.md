# RFD0019 - Choice and existentials

- Feature Name: `choice-and-existentials`
- Status: Draft
- Start Date: 2026-12-08

## Summary

Give nondeterminism and existential quantification different words: `any` chooses steps,
`exists` asks whether a predicate holds for some binding, and `all` stays universal. Let
`any x: X { a(x), b(x) }` offer every arm for every binding, from the same input state,
exactly as `any x: X { any { a(x), b(x) } }` does. Keep the nested spelling legal, and let
`spock fmt` flatten only that redundant wrapper when no statement or comment changes its
scope or attachment. This records the language cutover implemented on main after v0.13.0
and not yet released, not new engine semantics: v0.13.0 still reads a Boolean `any` and has
no `exists` keyword or multi-arm bound `any`.

## Motivation

`any` previously meant both a choice of steps and a Boolean existential. Whether
`any p: Proc { .. }` branched the state space or returned `Bool` depended on where it was
written. Even a common next action needed two choices to say "either action, for each
process": `any p: Proc { any { self.read(p), self.write(p) } }`.

The distinction matters to a model checker. Existential truth does not take a step, and
successor alternatives are not sequential calls or a request to find one witness. Distinct
words teach that distinction and let each form report an error where the other is needed.

## Guide-level explanation

```rust
impl State {
    action next(self) -> State {
        any p: Proc { self.read(p), self.write(p) }
    }

    fn somebody_done(self) -> Bool {
        exists p: Proc { self.pc[p] == Done }
    }

    fn everybody_done(self) -> Bool {
        all p: Proc { self.pc[p] == Done }
    }
}
```

`any { a(), b() }` offers both actions' successors. `any x: X { a(x), b(x) }` offers
both for every `x`, all from the same state. A false guard in `a(x)` disables that arm,
not `b(x)`. An arm can be a block of its own:

```rust
any p: Proc {
    { require self.pc[p] == Read; self.read(p) },
    { let q = owner(p); self.write(q) },
}
```

The existing single-body form remains useful: `any p: Proc { let q = owner(p); step(q) }`.
It has a block of statements and a final step, not several arms. A guard or local shared
by several arms is still written with an explicit inner choice:

```rust
any p: Proc {
    require enabled(self.start(p));
    let q = owner(p);
    any { self.read(q), self.write(q) }
}
```

`exists` always quantifies a predicate (or a temporal formula), never steps. An empty
existential domain is false; an empty universal domain is true; an empty choice domain
has no successor. `choose` still returns the least witness. Domains and tuple binders
keep the rules they already had. `all` in temporal formulas and fairness is unchanged.

## Reference-level explanation

### Syntax and typing

Add reserved keyword `exists`. Boolean and temporal quantifiers use `all` or `exists`
with binders and a single block. In the syntax tree, `Quant` has `All`, `Exists` and
`Choose`, and no `Any`. Choice is `ExprKind::Any { binders, body }`, where `AnyBody` is
`Arms(Vec<Expr>)` or `Block(Block)`. The parser guarantees these shapes:

- An `any` without binders has at least one arm; `any { }` is an error.
- An `any` with binders has either a block or arms. One step without a comma is a block's
  tail; a comma starts an arm list and allows an optional trailing comma. Statements
  beginning with `let` or `require` make the body a block. They cannot precede an arm
  list without an explicit inner `any`.
- A brace starting an arm is a block, as after `=>`. Collections used as expressions
  there need parentheses.
- There must be at least one binder after `exists`, `all` or `choose`; `choose` keeps its
  one-binder rule.

`any` is legal in step positions, including a fairness's action closure, and errors in
Boolean or temporal positions point to `exists`. `exists` and `all` used as a step error
and point to `any`. They remain legal in guards and pure expressions inside actions.
No return-type-directed reinterpretation of `any` remains.

### Lowering and answers

The IR contract does not change. `exists` lowers to the existing Boolean
`ExprKind::Quant { exists: true, .. }` or temporal `Temporal::Any`; `all` keeps its IR.
Bound `any` wraps its body in the existing `Step::OneOf`s (and tuple-binder destructuring
lets). An arms body is `Step::Any` over the independently lowered arms. A block body
lowers as before. So

```text
any x: X, y: Y { a(x, y), b(x, y) }
```

has the same step tree as

```text
any x: X { any y: Y { any { a(x, y), b(x, y) } } }
```

There is no sequencing, witness selection, guard hoisting, changed evaluation order or
engine instruction. Arm-local bindings do not escape an arm. Errors in an evaluated arm
still fail the check; a false guard prevents evaluating the remainder of that arm.
Native, VM, SMT and GPU consume the existing IR and retain their answers and shortest
counterexamples. Temporal existential quantification keeps the old disjunctive meaning;
`all` fairness remains conjunctive.

### Formatter canonicalization

RFD0017's token/trivia identity check remains mandatory for layout. Before layout, one
explicit canonicalization may change a token stream:

```text
any x: X { any { a(x), b(x) } }  ->  any x: X { a(x), b(x) }
```

The outer `any` must have binders; its block must have no statements; its whole tail must
be an unparenthesized `any` with no binders and at least two arms. Flattening a one-arm
choice would instead lose its `Step::Any` node, so it stays as written. Parentheses, a
wrapper with guards or locals, and an inner bound choice also stay as written.

The canonicalizer removes precisely the inner `any`, `{` and `}` tokens. It never moves
or reconstructs an arm. If any of those tokens has a comment immediately before or after
it (with no token between), the choice stays as written: even an unchanged comment's
text could come to describe a different scope. Comments between arms stay between them.

After removal, the canonicalizer re-lexes, requires precisely the expected remaining
lexeme/trivia sequence and parser-sensitive adjacency, and reparses. Failure refuses
formatting before a write. Ordinary layout then runs with its original, unchanged
identity guard against the canonicalized source. Reformatting is idempotent. Tests also
compare lowered programs with spans removed, before and after this exact rewrite.

### Migration and compatibility

This is a clean cutover, not a deprecation alias. Existing action `any` and nested choices
stay legal. Existing Boolean and temporal existential uses must be written `exists`;
`exists` is no longer an identifier. Migrate by semantic position, not a global word
replacement: a guard can contain `exists` inside a step `any`, and a fairness argument
can contain a step `any` inside a formula.

The corpus migration walks parsed files with explicit step/expression contexts, rewrites
only bound `any` in expression contexts, and compares span-insensitive lowered IR to the
base for every model. Embedded test specs, generators, examples, teaching material and
editor keyword tables follow the same distinction. Generated editor grammars classify
`exists` as a control/quantifier keyword.

## Drawbacks and alternatives

- This breaks Boolean `any` and reserves an additional word. Keeping both spellings would
  avoid migration but retain precisely the ambiguity the cutover removes.
- Multi-arm syntax has both block and arm-list forms. Keeping only the nested spelling
  would simplify the parser but keep an unnecessary wrapper in the common next action.
- Flattening all choices by associativity would be broader, and could change step-tree
  effects, comments and scopes. Only the exactly redundant bound-body wrapper is removed.
- Merely disabling the formatter's token guard would permit unrelated semantic rewrites.
  The narrowly checked removal phase makes the exception explicit and preserves the
  stronger guard for everything else.

## Prior art

TLA+'s existential quantifier and disjunction can each describe action relations, but
Spock explicitly distinguishes pure predicates from actions that yield states.
Programming-language `any`/`all` collection predicates make `any` tempting for Booleans;
`exists` instead makes the difference visible without changing the underlying logic.
RFD0001 supplies the step-tree semantics, and RFD0017 supplies the formatter's source
preservation contract that the canonicalization narrows explicitly.

## Tests

- Parser shapes and errors for unbound/bound/multi-binder choices, blocks, arms, trailing
  commas, `exists`, nested choices and invalid empty/mixed forms.
- Lowering compares flat/nested choices and formatted/original programs, and checks that
  an arm's guard remains inside `Step::Any`.
- Independent finite-graph expectations on both native and VM backends: 16 distinct
  states, 33 generated, depth 6; hoisting an arm's guard would give 25 generated and depth
  7. Per-target invariants independently witness every pair in `0..=3` squared, each in
  exactly `a + ceil(b / 2)` steps. With the 16-state count this identifies the complete
  reachable state set, for both spellings on both backends. The existential invariant's
  shortest counterexample has five states.
- SMT checks that the same invariant is safe through three steps and violated at four,
  with five decoded states, in both spellings.
- Formatter idempotence and comment/scope exclusions, ordinary corpus formatting in
  memory, and full-corpus span-insensitive IR comparison for the migration.
- Generated editor syntax remains exhaustive over the lexer, with real tokenizer tests.

## Unresolved questions

None in this cutover. Broader formatter rewrites and dependent-domain redesigns are out
of scope.
