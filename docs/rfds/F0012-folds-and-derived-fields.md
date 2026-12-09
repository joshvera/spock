# F0012 - Folds and derived fields: sequence comprehensions, sums, and fields computed from the rest

- Feature Name: `folds_and_derived_fields`
- Status: Implemented (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-08
- Builds on: [RFD0001](RFD0001-spock.md) ("Unresolved questions", 5. Sums),
  [RFD0008](RFD0008-trace-validation.md)

## Summary

Three additions for wide models, where a spec mirrors many fields of an implementation:

- `[v for x in s if p]`, a sequence comprehension, keeps its domain's order and duplicates.
- `sum x in s { e }` adds an integer per binding, with the spelling RFD0001 proposes.
- `name: T = expr` in a struct declares a derived field: computed from the struct's other
  fields, never stored, read as `r.name`, and observable by a trace like a stored field.

Each replaces a recursive helper or a stored copy a wide model needs today. The raft-rs model
(conformance-testbed `specs/raftrs/raftrs.spock` at 6263c84) has six recursive sequence and
set helpers and three stored fields that `settle` recomputes after every input. Ported, it
reaches the same states and steps as before on `bounded` (962,882 / 7,331,461) and `wide_all`
(1,185,913 / 16,175,321, both capped), and explores 15-30% faster on the VM (smaller states).
Measured at 07d728b.

## Sequence comprehensions

```spock
fn take(s: Seq<Ent>, k: Int) -> Seq<Ent> { [s[i] for i in 0..s.len() if i < k] }
fn gones(k: Int, t: Int) -> Seq<Ent> { [Ent { term: t, data: Gone } for i in 0..k] }
```

The binders are those of a set comprehension. The value is a `Seq`: one element per binding
the filter keeps, in iteration order (a sequence's own order; a set's or a range's ascending
order; with several binders, the first varies slowest). Duplicates stay.

## Sums

```spock
fn sum_bufs(r: Raft, ps: Set<Node>) -> Int {
    sum p in ps { if p in r.prs.keys() { r.prs[p].buf } else { 0 } }
}
```

`sum` takes quantifier binders (`x in s`, `x: T`, several of them) and a block whose value is
an `Int` or a `Nat`; the sum is a `Nat` when the block is, else an `Int`. A `BitVec` block is
an error that suggests `.to_int()`. The empty sum is 0; overflow is the usual integer
overflow error. Under a symmetry a sequence comprehension can't range over a set or a type of
permuted atoms, and a sum is an error when its positive or negative values add up past an `Int`
(RFD0007, "The symmetric evaluator"): the domain's order compares atoms, which a renaming
changes. `sum` is a contextual keyword: only before `IDENT in`, `IDENT :`, `_ in` or
`_ :`, so `fn sum(..)` and `sum(a, b)` still parse.

**Sequences as domains.** `sum` and sequence comprehensions also iterate a `Seq` (its
elements, in order, with duplicates). Quantifiers and set comprehensions still refuse one,
with a hint to use `.elements()`: over a set, a duplicate would count once, which is the
wrong answer for `sum` and harmless only for the Boolean forms.

## Derived fields

```spock
struct Raft {
    role: Role,
    check_quorum: Bool,
    read_queue: Seq<Pend>,
    postponed: Seq<Fwd>,
    // Raft::in_lease and Raft::pending_read_count
    in_lease: Bool = self.role == Leader && self.check_quorum,
    pending_count: Int = self.read_queue.len() + self.postponed.len(),
}
```

A derived field is a method of its struct, `fn name(self) -> T { expr }`, with field syntax:

- `r.name` calls it. It may read any field of `self`, derived ones included, and call
  functions; it may not read state other than `self` (pass what it needs as fields).
- A struct literal or update may not give it (`b is derived from R's other fields, so a
  struct doesn't give it`). It is not part of the state, so it adds nothing to the seen set or
  to symmetry, and two states that differ only in it cannot exist.
- `spock check`, `prove` and the other backends see only the call.

**Traces.** A trace line may give a derived field wherever it may give a stored field of the
same struct reached through struct fields, map values and sequence elements, by object
(`{"node": {"1": {"in_lease": true}}}`) or by path (`"node[1].in_lease": true`). The checker
matches the stored fields first, then, for a candidate that matches them, compares the
observed derived values; a mismatch reports the path (`the spec's State::grow(0, 1) gives
node[0].inflight = 24, and the line says node[0].inflight = 25`). `--session`, `peek`
included, judges them the same way. `--require-fields NAME` accepts a derived path;
`--require-all-fields` asks for the stored fields only, so adding a derived field never fails
an existing driver. A derived field inside a variant, a set, a tuple or a map key is not
observable: a trace gives those values whole, as stored values.

**Driver types.** `spock types` (TS and Rust) gives each struct its derived fields as
optional members after the stored ones (`readonly "in_lease"?: boolean`,
`pub in_lease: Option<bool>` with `skip_serializing_if`).

## IR contract (spock_ir)

This changes `spock_ir`'s serialized contract; readers of `spock check --ir` see:

- `ExprKind::SeqOf { binders, filter, value }` and `ExprKind::SumOf { binders, value }`.
- `Domain::Seq(expr)`, only in their binders.
- `Program.derived: Option<Derived>` (absent when a spec has none). `Derived.fields` lists
  each derived field (`owner`, `name`, `ty`, `fun`). `Derived.observe` is a generated
  function from the state to its *observed type*: each struct on a path to a derived field
  gets a mirror struct `S'` with its stored fields (by their observed types) then its derived
  fields; maps and sequences map over their values. `Derived.observed` pairs each such type
  with its mirror.
- A trace `Event` has `derived: Seen` over the state's observed type, `Unknown` (and left out
  of JSON) unless the line gives a derived field.

Specs without these constructs lower to the same IR as before (162 corpus and testbed specs
compared with `--ir`).

## Backends

The machine-code and VM backends compile `SeqOf` with the set comprehension's build loop and
`SumOf` as an add loop; `tests/seq_sum.rs` runs both. The SMT encoder and the GPU backend
decline programs that use either (`Program::uses_folds`), with an error, rather than
approximate them. Derived fields are calls, which those backends already handle.

## Alternatives

- **Recursive helpers** (today): correct, but each is a function per element type, recursion
  hides the bound from lints, and `choose`-based set recursion depends on the choice order.
- **Stored mirrors recomputed after each input** (today's `settle`): they grow the state, can
  go stale inside an input, and must be kept in step by hand.
- **Views (driver-side second copies of fields)**: observe implementation internals, not
  quantities the model already determines.
- **Derived fields only on `State`**: the raft-rs fields live per node, under a map.

## Open questions

- Derived fields in variants: needs a trace syntax for a variant's payload fields.
- A `count x in s if p` or `.len()` on a comprehension is already a counted loop for sets
  (`folds.rs`); sequences may want the same.
- Should `--require-all-fields` grow a variant that includes derived fields?
