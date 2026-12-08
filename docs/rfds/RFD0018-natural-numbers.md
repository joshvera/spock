# RFD0018 - Natural numbers

- Feature Name: `natural-numbers`
- Status: Draft
- Start Date: 2026-12-07

## Summary

Make `Nat` a first-class type for unbounded nonnegative integers. Lower every
`Int`-to-`Nat` crossing to an explicit checked IR operation; never clamp, wrap,
filter away, or assume away a negative result. SMT uses mathematical integers
with a nonnegative type predicate and no upper bound. The native and VM engines
share their existing signed 64-bit representation and report overflow explicitly.
GPU checking declines Nat until it implements the same boundaries. This document
records the implemented integration contract, not the released v0.13.0 behavior.

## Motivation

Stock, held reservations, sequence numbers and retry counts are naturally
nonnegative. Encoding them as `Int` forces authors to repeat nonnegativity in
state predicates and inductive invariants. Encoding them as `0..=CAPACITY` adds a
bound that may not belong to the specification. In a stock ledger, conservation
plus the nonnegative types should imply that held stock cannot exceed total
stock, including when the total is an arbitrary symbolic constant.

A natural type must not make an unguarded decrement silently disable an action.
An enabled action that computes negative stock is an evaluation error, just like
an invalid map lookup. State constraints cannot hide it.

## Guide-level explanation

```spock
const STOCK: Nat;
struct State { free: Nat, held: Nat }

impl State {
    action init() -> State { State { free: STOCK, held: 0 } }
    action reserve(self) -> State {
        require self.free > 0;
        State { free: self.free - 1, held: self.held + 1 }
    }
    action cancel(self) -> State {
        require self.held > 0;
        State { free: self.free + 1, held: self.held - 1 }
    }
    action next(self) -> State { any { self.reserve(), self.cancel() } }
    fn conservation(self) -> Bool { self.free + self.held == STOCK }
    fn within_stock(self) -> Bool { self.held <= STOCK }
}

model arbitrary_stock {
    init = State::init;
    next = State::next;
    invariants = [State::conservation, State::within_stock];
    inductive = [State::conservation];
    deadlock = false;
}
```

`spock prove` accepts the unbound natural constant and proves the model for every
nonnegative stock. Bind `STOCK` to `2` for concrete checking. The small runnable
[example](../../examples/natural_stock.spock) does that. The proof needs no
additional nonnegative invariant: state TypeOK provides it.

Remove `require self.free > 0` and reserving from zero is an error. Native/VM
checking reports `-1 is not a Nat: a Nat is never negative`. Proof fails the
negative-Nat well-definedness obligation; symbolic checking reports an evaluation
error rather than discarding the bad transition.

```spock
fn take(n: Nat) -> Nat { n }
fn checked(i: Int) -> Nat { i }            // checked on return
fn explicit(i: Int) -> Nat { i.to_nat() } // the same checked conversion
fn difference(n: Nat) -> Int { n - 1 }   // may be -1
fn compare(n: Nat) -> Bool { n > -1 }    // comparison, not conversion
```

A literal negative value at a declared boundary is rejected statically:
`take(-1)` says `expected Nat, found -1` and explains that a Nat is never
negative. A computed negative value fails when evaluated. No implicit conversion
ever truncates, clamps, or wraps it to zero or to a large positive value.

## Reference-level explanation

### Types and arithmetic

`Nat` is a reserved built-in type name and a distinct `spock_ir::Type::Nat`, not a
`Range` alias. It is not finite. A type-domain binder such as `all n: Nat { ... }`
is rejected, like an unbounded Int binder, even for symbolic commands. Bind a
finite set instead: `all n in {0, 1, 2} { ... }`. The same non-finiteness applies
inside tuples, sets and map domains. A Nat annotation alone does not make a
concrete state space finite.

- Nat values widen to Int without a runtime operation, also inside containers.
- `+`, `*`, `/` and `%` retain Nat when at least one operand has Nat type and
  both are Nat values or nonnegative integer literals. Division/remainder by
  zero remain errors. Without that evidence the result is Int.
- Subtraction and unary negation produce Int. A Nat destination inserts a check.
- Arithmetic involving only Ints/literals keeps its previous Int semantics.
- `len()` stays Int; `min()`/`max()` of a `Set<Nat>` return Nat. Empty-set errors
  are unchanged.
- With no declared destination, mixed Nat/Int branches and collection elements
  widen to Int rather than accidentally narrowing a negative sibling. All-Nat
  siblings retain Nat.

Comparisons do not narrow scalar integers. Scalar Nat membership and map-key
`contains_key`/`remove` probes accept negative Ints: `-1 in naturals` is false,
not an error. Set difference and intersection similarly probe without narrowing;
the left Nat set keeps its type. Set union or sequence concatenation with Int
elements widens to the shared Int container type when there is no Nat destination.
Probing a compound type with a nominal Nat payload, such as `Option<Nat>`, still
requires its exact payload type; constructing that payload is a Nat boundary.

### Construction and nested boundaries

The lowering invariant is that every Nat-typed expression it produces evaluates
to a nonnegative value or fails. Checks occur at parameters, function results,
annotated lets, constants, struct and variant fields, tuple members, collection
literal elements, and insertion/update operations. Discarding a checked result
does not discard its evaluation failure.

`Builtin::ToNat` takes one Int/range-typed expression and returns Nat. The IR
validator checks its input arity/type and result type. Visible nonnegative
literals can be retyped without a check. Visible negative literals fail lowering.
A general Int expression receives `ToNat`, preserving its source span.

Existing container rebuilding checks conversions inside Option payloads,
tuples, sets and map values, including recursively nested combinations. The
lowerer does not rebuild arbitrary sequences or map keys: passing `Seq<Int>`
where `Seq<Nat>` is required, or `Map<Int, V>` where `Map<Nat, V>` is required, is
a static type error. Construct typed literals or check elements at insertion
instead. Nat-to-Int widening in those positions is allowed. These are deliberate
boundary restrictions, not unchecked conversions.

### CPU engines and trace boundaries

Nat uses the existing `Value::Int(i64)` and machine-word integer representation;
there is no new trace value variant. The bytecode `Op1::ToNat` calls one shared
runtime check in both the machine-code backend and the VM loop. Hoisting marks
it as potentially failing. Negative conversion stops evaluation and preserves
the expression's source location. A state/step constraint cannot hide a
conversion failure. State storage relies on the lowerer's construction invariant,
not on a separate range-filtering interpretation of Nat.

Native/VM arithmetic retains checked i64 limits. A positive sum above
`9223372036854775807` is an explicit `integer overflow` error, not a negative Nat,
not saturation, and not an indication that the language has an upper bound.
Arbitrary-precision native values are outside this slice.

JSONL and text traces parse Nat observations as nonnegative integers; negative
observations, including nested observations and action arguments, fail at the
trace boundary. `-0` is zero. Engine trace sessions also reject negative values
in directly supplied public events. Existing JSON/reporting/TypeScript exports
use the same numeric shape as Int; TypeScript `number` has its existing integer
precision limitation and is not a proof of Nat validity.

### SMT and proofs

SMT represents Nat as sort `Int`. Its type predicate is `(<= 0 x)`; there is no
native-width upper bound. Type predicates recurse through all supported state
and constant shapes, including uninterpreted nested collection elements. Unbound
Nat constants are nonnegative symbolic parameters. Bound constants are evaluated
and checked before assumptions, so a bad value cannot become a vacuous hypothesis.

`ToNat(e)` denotes `e` and emits a path-sensitive well-definedness obligation
`e >= 0` named `negative Nat`. It is not a precondition silently added to Next.
Short-circuiting and guards restrict when that obligation must hold. Symbolic
checking checks the obligation; proofs establish it along with state TypeOK and
the requested invariants/properties. This distinguishes a legitimate Nat
hypothesis from an invalid negative computation.

This increment adds Rust frontend/backend support and scoped conformance tests, not a
new Lean theorem about Nat or a verification of the Rust checker. Existing Lean
meta-theory and the bounded tests do not establish that implementation-correctness claim.

A counter initialized at the native maximum can take additional symbolic steps
without overflow; the corresponding CPU run reports overflow. Existing concrete
counterexample decoding still uses i64-valued `Value::Int`, so an out-of-range
model value may fail decoding explicitly. It is never rounded, wrapped, or used
to claim a proof. Supporting arbitrary-precision decoded traces is separate work.

### GPU eligibility

`Program::uses_nat()` detects Nat types. GPU eligibility rejects such programs
before CPU seed evaluation, including safety-only mode, and packed lowering
rejects them independently. The diagnostic is `Nat requires the CPU check: the
GPU has no Nat boundary check yet`. A packed signed integer field is not evidence
that GPU lowering implements the checked natural-number contract. No performance
claim is made.

### Compatibility

Int and bounded-range behavior remain unchanged. Existing finite user aliases
named `Nat` must be renamed; the corpus's bakery/boulanger aliases are now
`Ticket`, and find_highest's alias is `Number`. Their finite definitions and
model answers are unchanged. Do not rewrite bounded protocol counters to Nat
merely because their old alias used that spelling. No release/version change is
part of this integration.

## Drawbacks and alternatives

- Checked implicit narrowing is convenient but adds runtime/proof obligations.
  Source spans and static negative-literal diagnostics make the boundary visible.
  Explicit-only `to_nat()` would be simpler to explain, but makes ordinary record
  updates needlessly verbose; the explicit method remains available.
- Reusing i64 keeps CPU execution small but cannot execute the entire mathematical
  domain. Explicit overflow and unbounded SMT semantics expose that distinction.
  Arbitrary-precision CPU integers would remove the limit at a much larger scope.
- A `0..=i64::MAX` alias is simpler but unsound as a description of unbounded
  naturals and gives proofs a spurious upper-bound hypothesis.
- Leaving everything Int preserves the status quo but repeats nonnegativity and
  makes it easy to omit it from inductive invariants.
- Silent clamping, modular arithmetic, or filtering negative successors would
  change enabledness and conceal model errors. None implements Nat.
- A generic refinement-type mechanism could subsume Nat but changes inference,
  solver obligations and runtime boundaries far beyond this common type.
- CPU/GPU eligibility is conservative, including unused interned Nat types. A
  narrower reachability analysis can come later without weakening the contract.

## Validation

Focused front-end tests inspect exact types and conversion sites, negative
literals, mixed inference, finite-domain rejection, nested restrictions and trace
parsing. IR tests check distinctness, non-finiteness and ToNat signatures. Engine
tests run the same inputs on VM and machine code, compare exact states, and check
nested/unused boundaries, overflow, constant errors, constraints and public trace
events. SMT tests prove arbitrary stock, check beyond the native maximum,
disprove the missing guard, exercise nested boundaries and short-circuiting, and
use an Int mutation control that must not prove. GPU tests require an explicit
ineligibility result before even a failing seed is evaluated. Parent integration
runs the workspace/lint gates and corpus answer-parity checks.

## Prior art and future scope

[RFD0001](RFD0001-spock-language.md) separates type checking from execution;
[RFD0004](RFD0004-compiled-engine.md) supplies checked machine-word evaluation;
[RFD0009](RFD0009-contracts-and-proofs.md) separates well-definedness obligations
from hypotheses. Nat uses those existing seams. TLA+'s mathematical naturals
motivate the unbounded meaning, not a new input format or a second engine.

Future possibilities include arbitrary-precision CPU/trace integers, recursive
sequence/key conversion and checked GPU Nat operations. They are not prerequisites
for claiming the narrower implemented contract above, and none may silently
weaken nonnegativity or introduce a mathematical upper bound.
