# Arms of decisions: `check --arms`, `walk --arms`, `trace --arms`, lint `dead-arm`

Status: implemented (Dec 7 2026), milestone M2 of the plan in the project report "Coverage
goals inside spec functions". A report of reach, not a `--cover` family: it makes no goal
actions, no witnesses and no cases.

## Purpose

The `--cover` families see `require`s and what actions write, not the decisions inside the
functions a spec defines. A spec that keeps its logic in functions (raft-rs's `step`,
`handle_*`, `decr_to`) gives them nothing to aim at. `--arms` reports each arm of each
decision, and whether some step the search (or the walk) computed took it.

A decision is an `if` that isn't a `require` (whose `else` is `Stop`), or a `match`, in an
action or in any function an action calls. An `if`'s arms are `then` (0) and `else` (1); a
`match`'s are its arms by position. An `else if` is a decision of its own. Decisions in the
checks (invariants, step properties, constraints) are not arms: a walk doesn't evaluate them
at each state, and a check's decision is not a step the model can take. Nor are `init`'s,
which every run takes before its first step. A recursive function is compiled once for every
caller: it has arms if a step calls it, directly or through other functions, and none if only
checks and `init` do. Once it has arms, a check's call counts too.

A decision on a model constant (`if FORWARD { .. }`) is not folded: its live arm is `taken`
and its dead arm `unreachable`, the same status as a dead arm that depends on the state.

## Mechanism

Evaluator instrumentation, as TLC's profiler counts expression evaluations. With arms on,
the compiler emits `Inst::Hit { arm }` at the entry of each arm, at the four places arms
lower (`Compiler::step` for `Step::If`, `step_one` for `Step::Match`, `chain` for
`ExprKind::If`, `expr_kind` for `ExprKind::Match`). `Code::arms` lists the arms and
`Code::hits` holds a flag per arm, set by any worker and only from false to true, as
`Code::caught` is. The VM's loop and machine code both store the flag only while it is still
false: workers that all wrote the flags' cache line on every arm cost 17% on raft-rs; the
load-then-store costs about 1% (2M states, 4 workers, machine code).

No search changes: the flags are read after the workers are joined. A run without `--arms`
compiles no `Hit`.

## Identity

An arm is a place in the source: (the decision's span, kind, index). The compiler inlines
non-recursive functions, so a decision in a function called from several places is compiled
several times and is still one arm. A recursive function is compiled once. The JSON `id`
digests the model, the kind, the decision's syntax tree and the arm's index (`cases.rs`
`ids`, issue #71), so layout and comments keep it; two equal decisions in one model are told
apart by occurrence, as goals are.

Per location is a choice, not a limit: per (action, location) or per call path would key the
map in `Compiler::hit` by the action or the inlining stack instead, at no run-time cost, for
non-recursive functions.

## What a status means

- `taken`: some step the run computed went through the arm.
- `unreachable`: the search was complete and no step did. `unreachable_within_constraints`
  when the model has constraints.
- `not_reached`: the budget or a violation stopped the search first.
- `not_walked` (`walk --arms`): no step computed from a state the walk visited took it.

A step "computed" includes successors the run then discarded: a walk computes every successor
of each state it visits and picks one, so `walk --arms` over-approximates the walk's own
steps (per-step attribution is milestone M4, not built). Evaluations inside `enabled`, before
a `Stop`, or in a `one_of` iteration that yields nothing also count. An arm the compiler
worked out before the search (a closed expression, `closed_value`) is never taken. Taken is
not tested: an arm's effect may be masked before it reaches the state.

## Not covered

`--gpu` and `--symbolic` refuse `--arms` (clap `conflicts_with`). `--cover` and `--arms`
don't combine. `spock trace --arms` refuses `--log`, `--strict` and `--session`.

## `spock trace --arms` (milestone M5)

The trace check computes `next` from every state the run could be in at each event, so the
flags it sets are those of every candidate step, not only the steps of a behavior matching
the trace. Its statuses say so: `not_taken` is exact (no step from any candidate state took
the arm); `taken` over-approximates "a step of a matching behavior took it". Whether every
matching behavior takes an arm needs per-successor attribution, which is not built (M4).

## Lint `dead-arm`

`spock lint` reports an arm a complete search of the model leaves `unreachable`
(`crates/spock/src/lint_arms.rs`, F0008's catalogue). The file's other models are searched
within the same budget: an arm one of them takes, or whose decision names only constants,
is a `configuration` note; the rest are `spec-bug` warnings. A budget-stopped search reports
none.

## Tests

`crates/spock/tests/arms.rs`: each lowering site, an inlined function, a recursive one, a
`require` with no arms, unreachable arms, the budget's `not_reached`, the VM's loop and
machine code and worker counts giving the same arms, ids kept across layout, and walk arms a
subset of search arms. Across the 167 models of `specs/` checked with `--max-distinct 50000`,
`--arms` changed no verdict or count, and the VM's loop and machine code took the same arms.
