# Exit codes

One table for every command. A code names what was found, so an agent can act on it
without reading the output. `--json` says the same in `outcome.kind`, and an error's
`outcome.cause` says why it is one.

| Code | Command | Meaning | `--json` |
|---|---|---|---|
| 0 | all | The check holds; the trace matches | `ok`, `matches` |
| 10 | check | An assumption is false | `assumption` |
| 11 | check | Deadlock | `deadlock` |
| 12 | check, trace, walk | An invariant is violated (`walk` and `check --walk-seed(s)`: at a state the walk took). For trace, on a model whose check passes, the run left the checked bounds (constraints, constants, an incomplete search): a finding about the model first (RFD0008, What a trace checks) | `invariant` |
| 13 | check, trace, walk | A step or temporal property is violated (walks: a step property, on a step the walk took) | `step_property`, `property` |
| 14 | trace | The run diverges from the spec | `diverges` |
| 15 | prove | Unknown: the solver couldn't decide | `unknown` |
| 16 | trace | A `--require-*` gate failed; `--require-all-properties`: the model has properties a trace doesn't decide (`unchecked`) | `gate_failed` |
| 17 | trace | The log can't be mapped to the spec | `mapping_error` |
| 18 | trace `--strict` | Inconclusive: some states consistent with the prefix take the input, some don't | `inconclusive` |
| 20 | check, reach | Stopped at the budget (`--max-distinct`) before finding anything: not an answer. For `reach`, the places it didn't reach are `null` | `error`, cause `budget`; `reach`: `stopped: "max_distinct"` |
| 21 | cases check, check `--cases` | A case conflicts: `cases check` found an input the spec now takes or refuses against the case's `expect`, or a `--cases` run gave a goal other inputs than its case already there (kept) | `conflicts` |
| 150 | generate | The model check or a goal search failed (`search.model_check`, `search.failures`), or an unknown `--test` id. A goal the budget didn't reach is a status (`budget_exhausted`), not an exit code: `generate` exits 0 | none: the inventory's statuses |
| 150 | walk, reach | A model or inputs they refuse: symmetry, state or step constraints, no initial state, an input the model doesn't take or takes to two states (reach) | `refused.kind` |
| 150 | all | An error: the spec, its loading, or a value it asked for | `error`, cause `undefined`, `limit` or `internal` |

An error's cause:

- `undefined`: a value the spec asked for doesn't exist in that state, such as a missing map
  key, an index out of range, an overflow, an empty `choose`, or a match no arm matches.
- `limit`: more than spock builds or searches, such as a recursion past 100,000 calls or a
  set past 2^24 elements. It says nothing about the spec's values.
- `budget`: the search stopped at the budget it was given (exit 20).
- `internal`: anything else, such as what the engine doesn't check yet.

Trace's codes 14 to 18 belong to the trace cleanup (W1); they land with its PRs.
