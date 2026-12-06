# F0005 - Constraints in guard and write opportunities

- Feature Name: `constrained_opportunities`
- Status: Draft (fork: joshvera/spock `test-generation`). Written against
  [RFD0016](RFD0016-test-generation.md) in its terms, so it can be proposed upstream as an
  amendment; RFD0016 itself is not edited.
- Author: Josh Vera
- Start Date: 2026-12-06
- Builds on: [RFD0001](RFD0001-spock-language.md) (constraints),
  [RFD0016](RFD0016-test-generation.md), [F0001](F0001-fork-extensions.md) (condition rows)

## Summary

State and step constraints bound the search; they don't define the system. RFD0016 already
says they "filter coverage just as they filter search" for action witnesses. This RFD says
what that means for guard and write opportunities, so that `generate` and `check --cover` can
stop reporting them `unsupported` under step constraints:

1. A constraint never makes a trigger refused, and never gets an opportunity of its own.
   Whether a trigger is allowed or refused follows `next` alone.
2. A witness is kept only if every step of its prefix, and the step of an allowed trigger,
   passes the state constraints at its successor and the step constraints on the step.
3. An opportunity whose only witnesses leave the constraints is unreachable within those
   constraints, after a complete search, as for actions.

## Motivation

Today (trunk 283f2ae) action witnesses keep a step only if it passes the constraints, and a
probe's stutter is exempt (`search.rs`, `constrained_in` at the witness record). Guard,
condition and write opportunities are `unsupported` under step constraints
(`Unsupported::StepConstraints`, `cover.rs`), as upstream's `generate` does. Models that need
a step constraint to stay finite, such as `specs/tcp.spock` (`single_active_open`, a workload
bound), therefore get no guard or write opportunities at all.

A review (research report "Step constraints and coverage goals (Fable review)", Dec 6) found
that the obvious extension, a step constraint as one more guard conjunct with its own
opportunity, is unsound: a correct TCP stack must accept an open that `single_active_open`
excludes, so a refused trigger built from the constraint fails a correct implementation, and
`cases check` replays raw `next` and reports "the model takes it".

## Guide-level explanation

For an implementation under test nothing changes: a refused trigger is still an input the
model's guards refuse, and an allowed trigger is still an input they allow. What changes is
which witnesses are offered. With `constraints = [State::bound]` or
`step_constraints = [State::single_active_open]`, every step the generated prefix and an
allowed trigger take is one the bounded search explores, so the expected observations come
from checked states.

## Reference-level explanation

**Refused triggers** (guard unique-cause and short-circuit opportunities, condition rows
whose action is refused). The trigger takes no step, so only the prefix is constrained, and
the prefix is a stored path, which already passes. The probe's own stutter is exempt, as it is
for action witnesses: a stutter is its parent. No change is needed beyond lifting
`unsupported` and testing it.

**Allowed triggers** (write opportunities, condition rows whose action is taken). The trigger's
real successor `s` must pass the state constraints, and the step `(state, s)` the step
constraints. A write entry already builds `s` to compare it with the mutant's, so this is one
predicate call per entry that fires. A condition row's probe yields `self` and doesn't build
`s`; it needs a per-action shared entry, as write goals got (fork PR 51), which builds `s` once
per state and arguments. Rows with refused triggers keep not building the successor.

**Statuses.** A complete search in which an opportunity has no admitted witness reports
`unreachable_within_constraints`, never `unreachable`; a budget stop reports
`budget_exhausted`, as now.

**Replay.** `spock cases check` and the shrinker's `walk` and `reach` replay raw `next`.
`walk` and `reach` refuse constrained models today; that stays, and the eval compares
families against walks on unconstrained models only.

### Rejected

- **A constraint as an extra guard conjunct, with its own opportunity:** unsound, as above.
- **Expect `either` for excluded steps:** `either` means a hidden or undrivable step, and
  `next` takes this one deterministically.
- **Keep witnesses whose last step leaves the constraints, labelled:** sound under the bounds
  reading, but upstream drops them for actions (fork PR 53 follows it); one rule for every
  family is simpler.

## Rollout

1. **Guards:** lift `unsupported` for the guard family under step constraints in
   `check --cover` (done with this RFD: `cover_searches_guards_but_not_conditions_or_writes_under_step_constraints`
   in `crates/spock/tests/check.rs`). `generate` keeps upstream's `unsupported` until this
   is proposed upstream.
2. **Writes:** check the constraints on the built successor in the write entry; lift
   `unsupported`.
3. **Condition rows (fork only, F0001):** the shared taken-row entry, then lift
   `unsupported`. Only if eval 3b keeps the conditions family.

Steps 2 and 3 wait for eval 3b's decision on the write and condition families (Josh,
2026-12-06: a family that fails the pre-registered rule moves to `exp/`).

## Unresolved questions

1. Upstream drops constrained steps from action witnesses; should `generate` say so in its
   JSON (`scope: within_constraints`) so a consumer can tell a bounded witness set from a
   complete one? Recommended: (a) yes, one field on the run, not per opportunity.
