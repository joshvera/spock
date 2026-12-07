# F0008 - `spock lint`: a thin, deterministic command that never alone carries a soundness fact

- Feature Name: `lint`
- Status: Draft (fork: joshvera/spock `test-generation`). Fork text with no upstream
  precedent: no Leo RFD, commit or open upstream issue mentions linting.
- Author: Josh Vera
- Start Date: 2026-12-07
- Builds on: [RFD0001](RFD0001-spock-language.md), [RFD0002](RFD0002-never-rerun-unchanged-checks.md),
  [RFD0003](RFD0003-the-oracle.md) (the report's `version` rule),
  [RFD0007](RFD0007-symmetry-and-views.md), [RFD0008](RFD0008-trace-validation.md),
  [RFD0016](RFD0016-test-generation.md) (fork: [extensions](F0001-fork-extensions.md)),
  [docs/exit-codes.md](../exit-codes.md)

Code references are to `test-generation` at dfd2b5c.

## Summary

`spock lint` stays a separate command. It is thin: it reads facts the loader and
`spock check --cover` already compute, and adds a fix, a way to verify it, and a gate. This
RFD fixes four things about it.

1. **One rule.** Lint is never the only carrier of a soundness fact. A fact that says an
   answer may be wrong goes in `spock check`'s report first. Lint repeats it as advice.
2. **Two levels, no error.** `warning` is an exact fact that the model does not check or
   exercise something, and it gates. `note` is advice, and it never gates. Anything that
   deserves an error is a `spock check` error.
3. **Exit codes and output that mean something.** 0 clean, 19 findings, 20 inconclusive,
   150 error. JSON version 2, stable finding ids, a stated sort order, no clock.
4. **No new syntax for intent.** Each lint names an existing construct that states the
   intent and clears the finding. A CI golden of `--json` does the rest: a new finding fails,
   and so does one that vanished.

It also says which lints may graduate to the trunk, and the evidence they need first.

## Motivation

### What exists today

`spock lint` lives in one file, `crates/spock/src/lint_cmd.rs`. All of it is fork code. It
emits six codes:

| Code | `severity` | `class` |
|---|---|---|
| `symmetry-choose` | warning | `soundness` |
| `symmetry-undeclared` | note | `exact` |
| `dead-action` | warning | `spec-bug` |
| `redundant-guard` | note | `simplify` |
| `coverage-unavailable` | note | `coverage` |
| `coverage-incomplete` | note | `coverage` |

(module doc, `lint_cmd.rs` L10-23; constructors at L109-130, L131-175, L188-221, L285-312,
L314-345.)

Flags: `SPEC`, `--model NAME`, `--measure N`, `--max-distinct N` (default 1,000,000,
L50), `--no-search`, `--json` (`LintArgs`, L39-58).

The JSON is version 1 (L36): `{version, spec, model, lints: [..]}`. Each lint has `code`,
`severity`, `class`, `message`, `fix`, `verify`, `breaks`, an optional
`location {file, line, column}`, and an optional `measured`. `measured` is
`{budget, without, with, complete, factor?, same_answer?, at_depth?}`, and each side is
`{distinct, depth, complete, answer, seconds}` (`to_json` L415-432, `compare` L347-376,
`summary` L392-400). The version comment says "A change that removes or renames a field
bumps it" (L35). That is not RFD0003's rule (RFD0003 L213).

It exits 0 on every finding, and 150 only when the spec fails to load (`run`, L73-107;
`ExitCode::SUCCESS` at L106). The help text says so: "Exits 0 unless the spec doesn't load"
(`main.rs` L115-119).

`crates/spock/tests/lint.rs` has 8 tests:

1. `an_undeclared_symmetry_is_suggested_and_measured` (L20)
2. `a_choose_that_may_break_the_symmetry_is_a_soundness_warning` (L39)
3. `the_fixture_shows_the_symmetry_hiding_a_violation` (L53): plain exits 12, symmetric
   exits 0
4. `a_type_a_choose_may_break_isnt_suggested` (L70)
5. `a_dead_action_is_found_and_a_domain_guard_isnt_redundant` (L81)
6. `a_guard_another_implies_is_redundant` (L94)
7. `a_search_the_budget_stops_reports_no_dead_action` (L111)
8. `a_measure_the_budget_stops_compares_at_equal_depth` (L119)

Every test that checks the exit code expects 0. There are no golden files. No workflow in
`.github/workflows/`, no step in `ci/gate.sh` and no step in the conformance testbed calls
`spock lint`.

### Why that is not enough

- **A soundness fact no consumer sees.** `load_with` prints each load warning, such as
  `symmetry-choose`, on stderr for every command (`main.rs` L263-270). `spock check --json`
  does not carry it (`spock_report/src/json.rs` has no warnings field). So `spock check` can
  print `ok`, exit 0, and give a JSON consumer no sign that the answer may be wrong. Lint
  shows the fact, then exits 0 too.
- **A silent pass.** A search the budget stopped (`coverage-incomplete`) and a coverage run
  that failed (`coverage-unavailable`) are both notes, and both exit 0.
- **Not deterministic.** `--measure --json` writes wall-clock `seconds` (L398) and a float
  `factor` (L360, L372). The same build and spec give different bytes.
- **Two snapshots.** Lint rereads source files after lowering: `choose_lint` (L113),
  `is_domain_guard` (L252) and `dead_action` (L288). It runs coverage as a second process,
  `current_exe() check .. --cover actions,guards --json --no-cache` (L179-185), which loads
  the spec again from disk. RFD0016 says to read each source once and use the captured bytes.
- **Loose parsing.** The coverage JSON is read with `unwrap_or` defaults (for example L253,
  L318-319). A missing field becomes line 0, not an error.
- **Guessed completeness.** `compare` takes a search as complete when
  `distinct < budget` (L351). A search that finishes at exactly the budget is misread as
  stopped. The engine already says why it stopped: `Outcome::Error { kind: Budget }`, exit
  20 (`spock_engine/src/report.rs` L172, L183).
- **No consumer and no negative test.** Nothing turns red when a lint regresses.

### Two findings are weaker than their labels

- `symmetry-choose` is a "may", not an exact fact. `spock_types/src/symmetry.rs` L9-11:
  whether more than one value can match "is a property of the reachable states, so this is
  a warning, not an error".
- `symmetry-undeclared` is labelled `exact` (L151) and says the atoms "are interchangeable"
  (L153). But `symmetry::candidates` says "Nothing here checks the constants"
  (`symmetry.rs` L282-284). It also fires on a model whose `_sym` sibling already exists, so
  the finding can never clear.

## Guide-level explanation

An author, often a coding agent, runs:

```
spock lint crates/spock/tests/fixtures/lint_dead.spock --json
```

and gets one JSON document. `status` says whether the analysis finished, and each finding
says what is true, where, how to fix it, and how to verify the fix:

```json
{
  "version": 2,
  "spec": "crates/spock/tests/fixtures/lint_dead.spock",
  "model": "m",
  "status": "findings",
  "inconclusive": [],
  "findings": [
    {
      "id": "dead-action:m:State::never",
      "code": "dead-action",
      "level": "warning",
      "class": "unreachable",
      "message": "State::never is never taken: no reachable state enables it",
      "location": { "file": "crates/spock/tests/fixtures/lint_dead.spock", "line": 13, "column": 5 },
      "fix": "find the guard that keeps State::never off, or leave it out of the model's next",
      "verify": "`spock check --cover actions` lists State::never with a witness",
      "breaks": []
    }
  ]
}
```

It exits 19, because a `warning` was found. The author either fixes the spec or states the
intent through the construct the lint names: here, a model whose `next` leaves
`never` out. (The column is illustrative; the fixture, its model `m` and line 13 are
what `tests/lint.rs` L81 checks today.) Either way the finding goes away. A CI job that runs lint on the corpus
keeps the expected `--json` output as a golden file. A new finding fails the job. A finding
that disappears also fails it, until the golden is updated in the same change.

A finding about soundness shows up in `spock check` too. Under a declared symmetry, a
`choose` that may break it adds an entry to the check report's new `not_checked` list. The
check's exit code does not change.

## Reference-level explanation

### Placement by kind

| Kind of finding | Home | Precedent |
|---|---|---|
| The answer may be wrong (`symmetry-choose`) | `spock check` report and JSON, as a `not_checked` entry. Lint mirrors it as a `warning` and gates on it | `Report.unchecked`, and "the following temporal properties were not fully checked" (`spock_report`) |
| A construct is meaningless or unsupported | `spock check` error, exit 150. Never a lint | RFD0001 L306 ("it is an error; write `let`"); RFD0007 L209-212 |
| An exact fact from a complete search (`dead-action`, `redundant-guard`) | `spock check --cover` owns the fact. Lint is a view that adds fix text and a gate | RFD0016 goal statuses |
| Advice (`symmetry-undeclared`) | Lint only, at `note`, never gates | None |

The rule: **lint is never the only carrier of a soundness fact.** If a lint finds that an
answer may be wrong, `spock check` must say so first.

### `symmetry-choose` in `spock check`

`spock check --json` gains one field, `not_checked`: a list of
`{code, message, location}`, empty when there is nothing to say. Each load warning
(`spock_types::Warning`, `spock_types/src/lib.rs` L85-96) becomes one entry. The text report
prints the same lines it prints on stderr today.

This is a new field. By RFD0003's rule, "`version` changes when a field changes meaning; new
fields don't change it" (RFD0003 L213), it needs no version bump. Check's exit codes stay
TLC's (`main.rs` L6-7). The oracle compares outcomes, not this field, so parity is
unaffected. The field name is chosen to sit beside Leo's `unchecked`, which lists temporal
properties and keeps its meaning.

### Levels and codes

The level is a typed enum, not a free `&'static str` (today `Lint.severity`, L63):

```rust
enum Level { Warning, Note }
```

- **`warning`**: an exact fact that the model does not check or exercise something. It
  gates: exit 19.
- **`note`**: advice, or a fact with a known intended use. It never gates.

There is no `error` level. There are no per-run level flags (`-D`, `-A`, `--deny`,
`--allow`). One fixed level per code keeps "every run checks the same way" (RFD0008
L841-843).

| Code | Level | Class |
|---|---|---|
| `symmetry-choose` | warning | `soundness` |
| `dead-action` | warning, only after a complete search | `unreachable` |
| `redundant-guard` | note | `simplify` |
| `symmetry-undeclared` | note | `advice` |

The class `spec-bug` becomes `unreachable`: RFD0016 says not to "invent ... bug claims".
`symmetry-undeclared` loses `exact`, which it is not. `coverage-unavailable` and
`coverage-incomplete` stop being codes; they become `status: inconclusive` (below).

### Status and exit codes

| Exit | `status` | Meaning |
|---|---|---|
| 0 | `clean` | The analysis finished, and found no `warning` |
| 19 | `findings` | At least one `warning` |
| 20 | `inconclusive` | No `warning`, but part of the analysis did not finish: the budget stopped the coverage search, or the model's own check failed so coverage has no goals. `inconclusive` names which part |
| 150 | `error` | The spec does not load, or a flag is wrong |

When 19 and 20 both apply, 19 wins, and the JSON carries both: `status: findings` and a
non-empty `inconclusive`. `--no-search` is not inconclusive: the author asked for the static
lints only, and the JSON says `search: false`.

Codes already taken on the trunk, from the code at dfd2b5c and
[docs/exit-codes.md](../exit-codes.md):

| Code | Taken by | Where |
|---|---|---|
| 0 | every command, success | |
| 1 | `spock test`: a model failed its `expect` | `test_cmd.rs` L198 |
| 2 | `spock types` usage error, and clap's usage error | `types_cmd.rs` L14 |
| 10-13 | `spock check` (TLC's); `walk` passes them through; 12 and 13 also `spock trace` | `spock_engine/src/report.rs` L176-186; `walk_cmd.rs` L86; `trace.rs` |
| 14, 16, 17, 18 | `spock trace`: diverges, gate failed, mapping error, inconclusive | `trace.rs` L25-33 |
| 15 | `spock prove` and `check --symbolic`: unknown | `prove.rs` L140 |
| 20 | `spock check` and `spock reach`: stopped at the budget | `report.rs` L172, L183; `reach_cmd.rs` L29 |
| 21 | `spock cases check` and `check --cases`: a case conflicts | `cases.rs` L26 |
| 150 | every command's error | `main.rs` L48 |

So the usual 0/1/2 of ESLint and Ruff is not available. 19 is free. **20 is not free.** It is
the budget code of `spock check` and `spock reach`. docs/exit-codes.md gives a code one
meaning across commands, as 12 and 13 mean the same in `check` and `trace`. When the budget
stopped lint's coverage search, 20 means exactly what it means for `check`, and lint joins
that row. When the model's own check failed, so that coverage has no goals, 20 would widen
the row's meaning. That case is Unresolved question 3.

`reach` used to exit 17 at the budget, a second meaning for trace's 17. That was fixed in
8f095c2 ("reach: budget stop exits 20, not 17"), so it is not a conflict here.

### The report, JSON version 2

```
{
  version: 2,
  spec, model,
  status: "clean" | "findings" | "inconclusive" | "error",
  search: bool,                      // false under --no-search
  inconclusive: [ { part, cause, message } ],
  findings: [ {
    id, code, level, class, message,
    location?: { file, line, column },
    fix, verify, breaks: [..]
  } ]
}
```

- `part` is `coverage`. `cause` is `budget` (with `distinct` and `budget`) or `check` (with
  the check's `outcome.kind`).
- `lints` is renamed `findings`, `severity` becomes `level`, and `measured` leaves (see
  Determinism). Those are changes of meaning and of name, so the version goes to 2.
- From version 2 on, lint follows RFD0003's rule: `version` changes when a field changes
  meaning; new fields don't change it. The comment at L35 changes to say so.
- **Stable ids.** `id` is `code:model:subject`. The subject is a name, never a line or a
  column, so an edit elsewhere in the file keeps it:
  - `dead-action`: the action's name.
  - `redundant-guard`: the guard's coverage goal id. These already exist on the trunk: a
    12-hex-digit digest of the model, family, action, normalized source text and
    occurrence (`cases.rs` L75-101, added to `check --cover --json` at `main.rs` L436).
    Lint ignores them today and matches guards by line and column (L249-268).
  - `symmetry-choose`: the enclosing action or function, and the `choose`'s occurrence in
    it.
  - `symmetry-undeclared`: the type's name.
- **Location** comes from IR spans against the loader's bytes, never a reread.
- **Sort order.** Findings sort by (file, byte offset, code), then `id`. Findings with no
  location sort last, by `id`. A test states it.
- **Goldens.** One per code and one per status, in text and in JSON, under
  `crates/spock/tests/lint/`.

The text form keeps today's shape: `file:line:col: <level> [<code>]: <message>`, then `fix:`,
`verify:` and `breaks:` lines, then a status line.

### Determinism

The output is a pure function of the build, the lowered program with its spans, and
`--max-distinct`. Changes, all in fork code:

| Today | Change |
|---|---|
| `seconds` in `measured` (L398) | Removed. `--measure` moves out of lint to a bench target, as `multilog_stats` did (`spock_engine/Cargo.toml` L58-59) |
| Float `factor` (L360, L372) | Gone with `--measure`. The bench reports the two integer counts |
| Rereads after lowering (L113, L252, L288) | Use the bytes the loader captured |
| Coverage in a subprocess with `--no-cache` (L179-185), any failure a `note` and exit 0 | Call `spock_engine::cover::cover` (`cover.rs` L213) in-process on the loaded `Program`, as `check_cover` does (`main.rs` L348-) |
| `unwrap_or` defaults on parsed JSON | No parsing: typed structs from the in-process call. A missing field is a bug, not line 0 |
| Completeness guessed as `distinct < budget` (L351) | The engine's stop reason (`Outcome::Error { kind: Budget }`) and `Coverage::complete` |
| Guard identity by line and column (L249-268) | Coverage goal ids |
| Default budget 1,000,000 (L50), unlike check | Check's default, so a coverage fact is the same in both commands |
| No stated order | (file, offset, code, id), with a test |
| No goldens | One per code and per status |

No lint cache. Static findings cost milliseconds after lowering, and `check --cover` is not
cached either (it returns before the cache opens, `main.rs` L325-328). If a key is ever
needed, it is RFD0002's: the build, the lowered program with spans, and `--max-distinct`.
No timeouts: a timeout is a wall clock.

### Intent and suppression

Rustc's `#[expect(lint)]` suppresses a lint and reports when the lint stops firing. Spock has
no place to write it:

- `#` and `@` are not tokens, so there are no attributes.
- The lexer skips comments (`spock_syntax/src/lexer.rs` L63-65, L80-81, L90). A marker in a
  comment would also give free text a meaning.
- Model settings are a closed list of 17 (`spock_types/src/lower.rs` L680-698). An unknown
  key is an error (L4357).
- The setting `expect` exists and means what `spock test` expects (`main.rs` L109-113).

So suppression has two layers, and no new syntax.

**1. Intent by construction.** Every lint names an existing construct that states the
intent and makes the finding go away:

| Lint | Intent form |
|---|---|
| `dead-action` | A model whose `next` leaves the action out |
| `symmetry-choose` | Pin the value (`x == e`, which `symmetry.rs` never reports), or check the plain model only |
| `symmetry-undeclared` | A sibling model, `model m_sym { ..m; symmetry = [T]; }`. Lint must then stop reporting `m` (today it does not) |
| `trace-field-ignored` (`exp/`) | Name the field as `f: _` rather than drop it with `..` (see below) |

This is RFD0001's "write `let`" applied to lints. No marker is written down, so none can go
stale, and there is no unused-suppression problem. A lint with no intent form stays a `note`.

**2. A golden of `--json` in the consumer.** The CI job checks in the expected findings and
diffs by `id`. A new finding fails. A vanished finding fails. That is `expect` with its
unfulfilled-expectation check, kept outside the spec. It needs the stable ids above.

**Is `f: _` distinguishable from `..`?** Checked at dfd2b5c:

- The AST keeps the difference. `PatternKind::Named { path, fields, rest }`
  (`spock_syntax/src/ast.rs` L444-448) lists each written field with its optional pattern,
  and `rest` is true when `..` was written (parser `spock_syntax/src/parser.rs` L1455-1475).
  `f: _` is a field entry whose pattern is `PatternKind::Wild` (parser L1419).
- Lowering erases it. In `spock_types/src/lower.rs` the `Named` arm (L3646-3691) builds
  one slot per constructor field. A written `f: _` lowers through `PatternKind::Wild =>
  Ok(ir::Pattern::Wild)` (L3573, via L3664). A field left out under `..` gets
  `unwrap_or(ir::Pattern::Wild)` (L3689). Both end as `ir::Pattern::Wild` in the same
  position of `ir::Pattern::Ctor`, and `ir::Pattern` carries no span
  (`spock_ir/src/lib.rs` L462-474). After lowering the two cannot be told apart.
- A field written as bare `f` is different: it lowers to `ir::Pattern::Bind` (L3665-3674),
  so it is visible in the IR as a binding.

So a lint that reads the distinction must read the AST, not the IR. `load_warned`
(`spock_types/src/lib.rs` L152-167) parses and lowers but returns only the program and its
warnings, and files reached by `use` are parsed inside lowering. There are two ways:

- (a) lowering records, per log-mapping arm, which fields were named, and returns it beside
  the warnings; or
- (b) lint parses the loader's captured bytes again and matches arms to IR by span.

(a) keeps one snapshot and is a small `spock_types` change with no `spock_ir` change. It is
the recommendation, and it is front-end work (AGENTS.md L16).

**Rejected:** a CLI `--allow` (a fact about the model on a flag, against RFD0008 L843
"There is no CLI flag"); a sidecar file spock finds by name (ambient configuration); an
environment variable for warnings-as-errors; `@allow`/`@expect` attributes with a `reason`
(new syntax, and `expect` is taken); `--list-suppressions` (nothing to list).

### Catalogue

| Lint | Placement | Level | Reason, and what would change it |
|---|---|---|---|
| `symmetry-choose` | Trunk candidate. The fact moves into `spock check` | `warning` | A "may", not exact. The fixture shows the harm (`tests/lint.rs` L53: plain 12, symmetric 0). An exact variant, where the engine reports a reached state with two matches, may be possible because under a symmetry the engine already runs `choose` to the end of its loop (`symmetry.rs` L14-17). Not verified |
| `dead-action` | Trunk candidate, after the determinism fixes, a census and a consumer | `warning`, only after a complete search | Exact on a complete search. Small models make actions dead on purpose, which the intent form covers. Corpus hits are commit-message claims, not verified |
| `redundant-guard` | `exp/` | `note` | Its own fix text says "or keep it as documentation" (L334), which admits effective false positives. Corpus hits are not verified or triaged |
| `symmetry-undeclared` | `exp/`, or a `note` that never gates | `note` | Does not check the constants. Fires when a `_sym` sibling already exists |
| `trace-field-ignored` | `exp/`, as an amendment to the trace work | `warning` when it lands | Exact if worded "this arm does not check `q`", which is a "not checked" fact. Needs the AST, as above. Evidence so far is EWD998 only |
| `trace-arg-unbound` | `exp/` | `warning` when it lands | Exact: an argument drawn from `any` over a type, not from the line. No evidence yet |
| `coverage-incomplete`, `coverage-unavailable` | Dropped as codes | | Run statuses, not findings. They become exit 20 |
| `trace-choice-unlogged` | Dropped | | A heuristic that is true of correct specs too |
| Shape heuristics, domain-size estimates, constraint advice, dead-message inference | Dropped | | Heuristic, or they hide bugs. Estimates also break lint's own rule, "reported only as measured, never estimated" (L6-8) |

The two trace lints belong in this RFD so that their levels, codes and exits follow it.
They touch the trace files and the log mapper, so they stay in `exp/` until the evidence
below exists, and the front-end session hears of them before they merge.

### Graduation from `exp/` to the trunk

Each gate is written down before any run.

**Precision, from a census.**

1. CI runs `spock lint --json` on every model of every spec in `specs/`, `examples/` and the
   testbed, and checks the output in as goldens.
2. A checked-in triage table has one row per finding `id`: `fix` (the author would change
   the spec), `intended` (it clears through its intent form) or `wrong`.
3. CI fails if any finding has no row. The denominator is always the whole corpus.
4. Report counts, not percentages. For a `warning`: zero `wrong`, and every `intended`
   finding clears through its intent form. Fewer findings than a stated minimum is
   "insufficient", never "pass".

**Recall, from an exhaustive seeded set.**

1. One deterministic mutation operator per lint, applied at every site in the corpus, and
   committed as a frozen set before any run. Examples: add an unpinned `choose` under a
   declared symmetry; strengthen a guard until an action dies; replace a bound log field
   with `..`.
2. Ground truth comes from the exact checker, never from the lint: plain against symmetric
   answers and counts, `--cover` on a complete search, and trace acceptance of field
   mutants.
3. Recall is flagged over truly broken. Fewer than 50 mutants is "insufficient".
4. Add cosmetic-workaround variants that must still be flagged. Agents clear warnings and
   keep the bug far more often than they suppress them (arXiv 2612.02421, a December 2026
   preprint).

**Value, by what the lint claims.** A lint that claims to find implementation bugs, as the
trace lints do, must kill machine mutants on implementation crates, by the evidence
program's rule (10 seeds, at least 2 kills in each of 2 protocols). A lint that claims no
kills needs a named CI consumer in the testbed, and a negative test that failed first: a
seeded spec that turns the testbed's lint step red.

No sampling with a confidence bound: that is a verdict from a sample. No telemetry with
automatic demotion: it needs users that do not exist, and it is not deterministic.

### Ownership

`crates/spock` is the front-end session's (AGENTS.md L16). `lint_cmd.rs` is fork-only; the
edits to `main.rs` are small (help text, and `not_checked` in check's JSON). The `not_checked`
field touches `spock_report` and is announced to whoever owns check's JSON. The trace lints
are amendments to the trace work and wait for it.

## Drawbacks

- Lint is a second command for an author to learn, beside `check --cover`.
- 20 is shared with `check` and `reach`. A consumer that runs several commands must know
  which one exited.
- Moving `--measure` to a bench removes a measured number an agent could read in one run.
- The census and the seeded sets cost more than the lints themselves.

## Rationale and alternatives

- **Fold lint into `spock check`.** `dead-action` and `redundant-guard` add no analysis
  beyond `--cover`, and one process means one snapshot. But check's exit codes are TLC's,
  and a redundant guard should not change them. Spec-quality findings also need the fix,
  verify and breaks shape. Placement by kind keeps the soundness fact in check and the rest
  out of it.
- **A rustc-style level ladder (`allow`/`warn`/`deny`/`forbid`) with per-run flags.** A
  fact about the model would live on a flag, and two runs would check differently.
- **Exit codes 0/1/2.** 1 and 2 are taken.
- **NDJSON, SARIF or LSP fields.** The trunk's convention is one JSON document with
  `version`. No consumer asks for the others.
- **A spec-side model setting for expected findings.** It changes the language, and old
  binaries reject it. Unresolved question 2.

## Prior art

- **rustc** lint levels and `#[expect]` with `unfulfilled_lint_expectations`
  (doc.rust-lang.org/rustc/lints/levels.html). The golden plays `expect`'s role here.
- **ESLint and Ruff** exit 0 clean, 1 findings, 2 tool failure.
- **Tricorder** (Google, CACM 2018): checks shown at review time keep effective false
  positives under 10%, and issues shown at compile time were rated real 74% of the time,
  against 21% later. The census replaces its kill switch.
- **SWE-agent** (arXiv 2405.15793): a lint gate on edits raised SWE-bench Lite from 15.0% to
  18.0%. The first diagnostic matters most.
- **"Green CI, Swallowed Errors"** (arXiv 2612.02421, preprint): agents rarely suppress (at
  most 1.2%), and clear the warning while keeping the bug in 22.5% to 75.0% of trap
  episodes.
- **Spock itself.** Leo's tiers: meaningless constructs are errors (RFD0001 L306), liveness
  under symmetry is an error where TLC warns (RFD0007 L209-212), and what was not checked is
  listed (`Report.unchecked`). There is no style-warning tier; `note` is the fork's.

## Unresolved questions

1. **Leo's view.** Does lint belong in Spock at all, and does `not_checked` belong in
   check's report? This RFD is written so that the answer can be no for lint without losing
   the soundness fact.
2. **A spec-side setting for expected findings.** Only if Leo agrees; it changes the
   language.
3. **Exit 20 when the model's own check failed.** Lint's 20 matches check's and reach's
   budget stop. When coverage has no goals because the check found a violation or an error,
   either (a) lint exits 20 and docs/exit-codes.md's row widens to "the analysis did not
   finish", or (b) lint exits with the check's own code (10-13 or 150), which names what
   was found. Recommended: (b), which keeps one meaning a code. Decide before step 2.
4. **An exact `symmetry-choose`.** Whether the engine can report a reached state where a
   `choose` under a symmetry has two matches, cheaply. Feasibility is not verified.
5. **Corpus firing counts.** The counts in commit messages (`dead-action` in
   flash_with_mutex 3, voucher_transaction 2, bcast_byz 1; `redundant-guard` in Paxos
   `one_acceptor` and 14 corpus specs; `symmetry-choose` on QuePaxa, `multi_paxos` and
   `simplified_paxos`) have not been rerun or triaged. The census settles them.
6. **Load warnings in `spock check` text.** Whether the stderr lines stay, or move into the
   report text only.
7. **The trace lints' AST access**: option (a) or (b) above.

## Rollout

Efforts are estimates from reading the code, not from prototypes.

| Step | What | Effort (estimate) |
|---|---|---|
| 1 | `not_checked` in `spock check --json` and text, with a golden on the `symmetry_choose` fixture | 1-2 days |
| 2 | Determinism: in-process coverage, loader bytes, typed results, the engine's stop reason, goal ids, check's budget, sort order, the version rule | 3-5 days |
| 3 | `Level` enum, `status`, exits 19 and 20, stable ids, JSON v2, goldens per code and status, each with a test that failed first; update `main.rs` help and docs/exit-codes.md | 2-3 days |
| 4 | Move `--measure` to a bench target | 1 day |
| 5 | Census job, triage table, and a testbed CI consumer with a negative test | 4-6 days |
| 6 | Graduate `symmetry-choose` and `dead-action` if they meet their gates | 1 day each, plus triage |
| 7 (`exp/`) | One mutation operator and frozen set per lint, ground truth from the exact checker | about 1 week per lint |
| 8 (`exp/`) | `trace-field-ignored`, then `trace-arg-unbound`, with the AST access above | 1-2 weeks |
| 9 (`exp/`) | An exact `symmetry-choose` in the engine, if question 4 says it is feasible | 1-2 weeks, feasibility unverified |

Steps 1 to 5 total about three weeks and touch fork files, plus one additive field in
check's JSON.
