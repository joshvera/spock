# F0008 - `spock lint`: a thin, deterministic command that never alone carries a soundness fact

- Feature Name: `lint`
- Status: Draft (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-07
- Builds on: [RFD0001](RFD0001-spock-language.md), [RFD0002](RFD0002-never-rerun-unchanged-checks.md),
  [RFD0003](RFD0003-the-oracle.md) (the report's `version` rule),
  [RFD0007](RFD0007-symmetry-and-views.md), [RFD0008](RFD0008-trace-validation.md),
  [RFD0016](RFD0016-test-generation.md) (fork: [extensions](F0001-fork-extensions.md)),
  [docs/exit-codes.md](../exit-codes.md)

Code references are to `test-generation` at a81c7e7, the trunk commit this branch contains
(checked at daadced, which adds no code to it).

## Summary

`spock lint` stays a separate command. It is thin: it reads facts the loader and
`spock check --cover` already compute, and adds a fix, a way to verify it, and a gate. This
RFD fixes four things about it.

1. **One rule.** Lint is never the only carrier of a soundness fact. A fact that says an
   answer may be wrong goes in the checker's report first, as a `warnings` entry. Lint
   repeats it as advice.
2. **Two levels, no error.** `warning` is an exact fact about the spec that leaves part of
   the model unexercised, and it gates. `note` is advice, or a fact that is not exact, and it
   never gates. Anything that deserves an error is a `spock check` error.
3. **Exit codes and output that mean something.** 0 clean, 19 findings, check's own code
   when the model's check fails, 20 stopped at the budget, 150 error. JSON version 2, stable
   finding ids, a stated sort order, no clock.
4. **No new syntax for intent, and one gate.** Each gating lint names an existing construct
   that states the intent and clears the finding. A consumer's golden of `--json` holds
   notes and inconclusive entries only, never a `warning`, so re-blessing a golden can
   accept advice but never a gating finding.

It also says which lints may graduate to the trunk, and the evidence they need first. Its
scope is rollout steps 1 to 6. The mutation programme, the trace lints and an exact
`symmetry-choose` are a later RFD; [Later RFD](#later-rfd-non-normative) records only what
they must follow.

## Motivation

### What exists today

`spock lint` lives in one file, `crates/spock/src/lint_cmd.rs`. All of it is fork code. It
emits seven codes:

| Code | `severity` | `class` |
|---|---|---|
| `symmetry-choose` | warning | `soundness` |
| `symmetry-undeclared` | note | `exact` |
| `dead-action` | warning | `spec-bug` |
| `redundant-guard` | note | `simplify` |
| `dead-arm` | warning or note | `spec-bug` or `configuration` |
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
  `symmetry-choose`, on stderr for every command (`main.rs` L263-270), then drops it: it
  returns only the source and the program (L253-257). `spock check --json` does not carry
  it (`spock_report/src/json.rs` has no warnings field). So `spock check` can print `ok`,
  exit 0, and give a JSON consumer no sign that the answer may be wrong. Lint shows the
  fact, then exits 0 too.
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

- `symmetry-choose` is labelled a `warning`, but whether the reduction changes an answer is
  a "may". `spock_types/src/symmetry.rs` L9-11: whether more than one value can match "is a
  property of the reachable states, so this is a warning, not an error". What is exact is
  the syntactic fact: this `choose` ranges over a permuted type and its condition does not
  pin the value.
- `symmetry-undeclared` is labelled `exact` (L151) and says the atoms "are interchangeable"
  (L153). But `symmetry::candidates` says "Nothing here checks the constants"
  (`symmetry.rs` L282-284). It also fires on a model whose `_sym` sibling already exists, so
  the finding can never clear.

### Meanwhile

Today's `lint_cmd.rs` on the trunk writes a wall clock, exits 0 on a failed coverage run,
and has no consumer. Until step 5 of the rollout lands, `spock lint` is marked experimental
in its help text (`main.rs` L115-119) and in docs/exit-codes.md, and no gate may read its
exit code. Step 1, which takes `--measure` out, lands first, because it removes the wall
clock from trunk output.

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
what `tests/lint.rs` L81 checks today.) Either way the finding goes away. A consumer's CI
job runs lint and fails on exit 19. It keeps a golden of the `--json` output that may hold
notes and inconclusive entries, never a warning, so a golden cannot be updated to accept
the dead action.

A finding about soundness shows up in the checker's own report. Under a declared symmetry,
a `choose` that may break it adds an entry to the new `warnings` list of
`spock check --json`, with its fix and how to verify it. The check's exit code does not
change. Lint repeats the same fact as a `note`.

## Reference-level explanation

### Placement by kind

| Kind of finding | Home | Precedent |
|---|---|---|
| The answer may be wrong (`symmetry-choose`) | The checker's report and JSON, as a `warnings` entry. Lint mirrors it as a `note`; it does not gate until an exact variant exists (later RFD) | `Report.unchecked`, and "the following temporal properties were not fully checked" (`spock_report`) |
| A construct is meaningless or unsupported | `spock check` error, exit 150. Never a lint | RFD0001 L306 ("it is an error; write `let`"); RFD0007 L209-212 |
| An exact fact from a complete search (`dead-action`, `redundant-guard`) | `spock check --cover` owns the fact. Lint is a view that adds fix text and a gate | RFD0016 goal statuses |
| Advice (`symmetry-undeclared`) | Lint only, at `note`, never gates | None |

The rule: **lint is never the only carrier of a soundness fact.** If a lint finds that an
answer may be wrong, the checker's report must say so first.

### `warnings` in the checker's JSON

Every `--json` report whose answer comes from a model loaded through `load_with`
(`main.rs` L253) gains one field, `warnings`:

```
warnings: [ { code, message, location?: { file, line, column }, fix, verify } ]
```

One entry per `spock_types::Warning` (`spock_types/src/lib.rs` L85-96), keeping its `fix`
and `verify`. `message` and `location` come from the warning's `diagnostic`. The commands
are those that call `load` or `load_abstract` and print JSON: `check` (plain, `--cover` and
`--symbolic`, `main.rs` L295-299), `prove` (`prove.rs` L69), `trace` (`trace.rs` L152,
L463), `walk` (`walk_cmd.rs` L42) and `reach` (`reach_cmd.rs` L101). `load_with` returns
the warnings beside the program instead of dropping them. `walk` and `reach` both refuse a
model with a symmetry (`spock_engine/src/walk.rs` L16), and today's only load warning,
`symmetry-choose`, needs one. So on a walk or reach that runs, `warnings` is always empty
today. Both load the model before they refuse it, and with `--json` print a refusal
document, `{version, spec, model, refused}` (`walk_cmd.rs` L60-71, `reach_cmd.rs`
L131-144, exit 150). That document carries `warnings` too, and there it holds the
`symmetry-choose` entry. Step 2 has one test for that. The field is carried anyway on a
walk or reach that runs, so a later load warning reaches it without a second change.

- **Always present**, empty when there is nothing to say. So every golden of a report from
  a loaded model changes once, in the step that adds the field. Counted with `git ls-files`
  at daadced, that is two sets of goldens in this repo and none in the testbed:
  - the 7 check goldens in `crates/spock/tests/golden/` (`golden.rs`), all of them reports
    of a loaded model, the two runtime-error goldens included;
  - the 17 `.json` trace goldens in `crates/spock/tests/golden/trace/` (`trace_golden.rs`),
    each a report on the checked model, the error ones included. The 11 `.jsonl` files
    there are input logs and do not change;
  - the testbed's shrink goldens (`shrink-goldens` job, `crates/xtask/golden/` at
    `SHRINK_TESTBED_REF`) hold case inputs, read summaries and lengths that the testbed's
    xtask builds from its own records, which it reads as untyped JSON. They hold no spock
    report verbatim, so the field does not change them. This was checked by reading the tree
    at that ref and sampling the `inbox` goldens, not by running the job.
  - `docs/rfds/f0004-example/taken/trace.json` is committed `spock trace --json` output and
    `run.json` is the run record that points at it. No test compares them, so they do not
    fail, but `trace.json` goes stale when `trace` gains `warnings`. Step 2 regenerates both.
- **Built from the load, not from the report.** The cache keeps the `Report` (RFD0002), and
  the warnings are computed by lowering on every run, so a cache hit carries them too.
- **The name.** Leo's `Report.unchecked` lists temporal properties the check did not get
  to, as strings, and keeps its meaning. A name close to it (such as `not_checked`) would
  invite a consumer to read `unchecked == []` as "everything was checked". `warnings` is the
  name the code already uses, and says what the entries are: the checked answer stands, but
  the reduction or mapping behind it may be unjustified.

This is a new field. By RFD0003's rule, "`version` changes when a field changes meaning; new
fields don't change it" (RFD0003 L213), it needs no version bump. Check's exit codes stay
TLC's (`main.rs` L6-7). The oracle compares outcomes, not this field, so parity is
unaffected. The text report prints the same lines it prints on stderr today.

### Levels and codes

The level is a typed enum, not a free `&'static str` (today `Lint.severity`, L63):

```rust
enum Level { Warning, Note }
```

- **`warning`**: an exact fact about the spec that leaves an answer unjustified or a part of
  the model unexercised, and that has an intent form. It gates: exit 19.
- **`note`**: advice, a fact that is not exact, or a fact with no intent form. It never
  gates.

The same word gates only in lint: `spock check` prints `warning:` for a load warning and
exits with the check's own code, while a lint `warning` exits 19. A load warning surfaces in
lint as a `note` until it meets the definition above.

There is no `error` level. There are no per-run level flags (`-D`, `-A`, `--deny`,
`--allow`). One fixed level per code keeps "every run checks the same way" (RFD0008
L841-843).

| Code | Level | Class |
|---|---|---|
| `dead-action` | warning, only after a complete search | `unreachable` |
| `symmetry-choose` | note | `soundness` |
| `redundant-guard` | note | `simplify` |
| `symmetry-undeclared` | note | `advice` |

`symmetry-choose` is a `note` because it has no intent form. "Pin the value" changes the
spec's meaning and "check the plain model only" is the fix; an author who knows the match
is unique has nothing to write. It fires today on QuePaxa, `multi_paxos` and
`simplified_paxos` (commit-message claims, not rerun), which would otherwise exit 19 for
good. The fact stays in the checker's `warnings`, so nothing is lost. It becomes a
`warning` only with an exact variant, which is later work.

The class `spec-bug` becomes `unreachable`: RFD0016 says not to "invent ... bug claims".
`symmetry-undeclared` loses `exact`, which it is not. `coverage-unavailable` and
`coverage-incomplete` stop being codes; they become statuses (below).

### Status and exit codes

| Exit | `status` | Meaning |
|---|---|---|
| 0 | `clean` | The analysis finished, and found no `warning` |
| 19 | `findings` | At least one `warning` |
| 10-13, or 150 from the check | `check_failed` | The model's own check failed (a violation, a deadlock, or a runtime error in the model), so coverage has no goals. Lint exits with the check's own code, as `check --cover` does |
| 20 | `inconclusive` | The budget stopped the model's check or the coverage search. 20 keeps exactly check's meaning |
| 150 | `error` | The spec does not load, a flag is wrong, or the engine failed |

**Which combinations occur.** Lint runs one model, and the parts are nearly exclusive. If
the model's check fails or the budget stops it, there is no coverage, so no `warning` and
nothing else to report: the status is `check_failed` or `inconclusive`. One combination
remains: the check and the actions search complete, a dead action is found, and the guards
search stops at the budget (`Covered::failure`, `cover.rs` L209-212). Then lint exits 19,
`status` is `findings`, and `inconclusive` lists the guards search with `cause` `budget`.
`Covered::failure` is also set by an error outside any goal (`cover.rs` L209-212); an error
there is an engine failure: exit 150, `status: "error"`.

A check that ends in a runtime error in the model exits 150 with `status: "check_failed"`
(`report.rs` L184); 150 with `status: "error"` means the spec did not load, a flag is wrong,
or the engine failed. A consumer that reads 150 reads `status` to tell them apart.

Any later lint that adds a combination states its place in the order 150, 19, 10-13, 20, 0.

The `check_failed` case follows `check --cover`. When the model's own check fails,
`spock_engine::cover::cover` returns the report with no coverage (`cover.rs` L209-221).
`check_cover` reports a failed goals' search as a failed check (`main.rs` L370-374) and
exits with the report's code (`main.rs` L510). So lint names what was found with the code
that already means it, and needs no code of its own.

`--no-search` is removed. With `symmetry-choose` a `note`, a static-only run cannot find a
`warning`, so it would exit 0 `clean` on an analysis that skipped the search. The static
facts are in the checker's `warnings` already.

With `--json`, lint prints a document on every exit, 150 included (`status: "error"`,
`message`, and `location` when the spec failed to load), as `check --json` does through
`json::spec_error` (`main.rs` L300-305).

Codes already taken on the trunk, from the code at a81c7e7 and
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

So the usual 0/1/2 of ESLint and Ruff is not available. 19 is free (no use in `crates/`).
20 is taken, and lint joins its row with the same meaning: stopped at the budget.
docs/exit-codes.md gives a code one meaning across commands, as 12 and 13 mean the same in
`check` and `trace`, and lint keeps that: 10-13 and 20 mean in lint what they mean in
check.

`reach` used to exit 17 at the budget, a second meaning for trace's 17. That was fixed in
8f095c2 ("reach: budget stop exits 20, not 17"), so it is not a conflict here.

### Budget and workers

Lint takes check's `--max-distinct N` and `--workers N`, with check's defaults
(`Options::default`, `spock_engine/src/report.rs` L28-33): no budget, and one worker per
core. With no `--max-distinct`, lint runs a full search, which on a large model may not
end. That is check's behaviour and lint does not hide it; a consumer passes a budget, and
the census and the testbed job write theirs in the workflow file.

Determinism across worker counts:

- A finding from the search is reported only after a complete search, and a complete
  search's goals do not depend on the worker count.
- Lint reports no finding from the search that stopped, and the `inconclusive` entry
  carries the `budget`, not the `distinct` count, which may depend on the worker count.
- A test runs lint at `--workers 1` and `--workers 4` on every fixture, and on one model the
  budget stops, and requires byte-equal JSON. Whether a budget stop itself is the same at
  every worker count is not verified; the test settles it.

### The report, JSON version 2

```
{
  version: 2,
  spec, model,
  status: "clean" | "findings" | "check_failed" | "inconclusive" | "error",
  inconclusive: [ { part, cause, message, budget?, outcome? } ],
  findings: [ {
    id, code, level, class, message,
    location?: { file, line, column },
    fix, verify, breaks: [..]
  } ]
}
```

- `part` is `check` or `coverage`. `cause` is `budget` (with `budget`) or `check` (with the
  check's `outcome.kind`).
- `lints` is renamed `findings`, `severity` becomes `level`, `measured` leaves (see
  Determinism), and `search` is not added since `--no-search` is gone. Those are changes of
  meaning and of name, so the version goes to 2.
- From version 2 on, lint follows RFD0003's rule: `version` changes when a field changes
  meaning; new fields don't change it. The comment at L35 changes to say so.
- **Stable ids.** `id` is `code:model:subject`. The subject is a name, never a line or a
  column:
  - `dead-action`: the action's name.
  - `redundant-guard`: the guard's coverage goal id, a 12-hex-digit digest of the model,
    family, action, source text (as its syntax tree when it parses, issue #71) and occurrence (`cases.rs` `ids`,
    added to `check --cover --json` at `main.rs` L436). Lint ignores them today and matches
    guards by line and column (L249-268).
  - `symmetry-choose`: the enclosing action or function, and the `choose`'s occurrence in
    it. `spock_types::Warning` has neither (L85-96), so it gains a `subject` field: an API
    change to `spock_types`, listed under Ownership.
  - `symmetry-undeclared`: the type's name.
- **What an id survives, and what changes it.** An id survives edits elsewhere in the file,
  span shifts and whitespace. It changes when the model is renamed, when the guard's text
  changes other than in whitespace, and when an identical guard is added earlier in the same
  action, which shifts the occurrence index of the later ones. The first two are intended.
  The third is a known cost: such an edit shows as one vanished and one new finding.
- **Readable goldens.** A digest id says nothing to a reviewer. The golden is the whole
  `--json` document, so each finding's `message` and `location` sit beside its id.
- **Location** comes from IR spans against the loader's bytes, never a reread.
- **Sort order.** Findings sort by (file, byte offset, code), then `id`, where file is the
  byte order of the path string as printed. Findings with no location sort last, by `id`. A
  test states it.
- **Goldens in this repo.** One per code and one per status, in text and in JSON, under
  `crates/spock/tests/lint/`.

The text form keeps today's shape: `file:line:col: <level> [<code>]: <message>`, then `fix:`,
`verify:` and `breaks:` lines, then a status line.

### Goal ids in typed code

Coverage goal ids are computed today from a `serde_json::Value` of the coverage report:
`cases::goal_keys` and `cases::ids` read the JSON (`cases.rs` L51-101), and `add_ids`
(L104) writes them in, inside `crates/spock`. Typed coverage from an in-process call has no
ids. Step 3 moves the id function onto typed goals, in `spock_report` beside the JSON
writers (front-end code, AGENTS.md), and both `check --cover --json` and lint call it. A
test requires the same ids as today's JSON path on every corpus model, so no case file
(F0001) changes id.

### Determinism

The output is a pure function of the build; the spec path as typed (it is in `spec` and in
`location.file`); `--model`; the lowered program with its spans; and `--max-distinct`.
`--workers` is not an input, by the test above. Goldens are run from the repository root,
so paths are relative to it. Changes, all in fork code:

| Today | Change |
|---|---|
| `seconds` in `measured` (L398) | Removed. `--measure` moves out of lint to a bench target, as `multilog_stats` did (`spock_engine/Cargo.toml` L58-59) |
| Float `factor` (L360, L372) | Gone with `--measure`. The bench reports the two integer counts |
| Rereads after lowering (L113, L252, L288) | Use the bytes the loader captured |
| Coverage in a subprocess with `--no-cache` (L179-185), any failure a `note` and exit 0 | Call `spock_engine::cover::cover` (`cover.rs` L213) in-process on the loaded `Program`, as `check_cover` does (`main.rs` L348-) |
| `unwrap_or` defaults on parsed JSON | No parsing: typed structs from the in-process call, and goal ids from typed goals. A missing field is a bug, not line 0 |
| Completeness guessed as `distinct < budget` (L351) | The engine's stop reason (`Outcome::Error { kind: Budget }`) and `Coverage::complete` |
| Guard identity by line and column (L249-268) | Coverage goal ids |
| Default budget 1,000,000 (L50), unlike check | Check's default (none), so a coverage fact is the same in both commands |
| `distinct` on a stop | Not reported; the `budget` is |
| No stated order | (file, offset, code, id), with a test |
| No goldens | One per code and per status, compared byte for byte |

No lint cache. Static findings cost milliseconds after lowering, and `check --cover` is not
cached either (it returns before the cache opens, `main.rs` L325-328). If a key is ever
needed, it is RFD0002's: the build, the lowered program with spans, and `--max-distinct`.
No timeouts: a timeout is a wall clock.

### Intent and suppression

Rustc's `#[expect(lint)]` suppresses a lint and reports when the lint stops firing. Spock has
no place to write it:

- `#` and `@` are not tokens, so there are no attributes.
- Comments carry no tokens: line comments are skipped and block comments are discarded
  (`spock_syntax/src/lexer.rs` L63-65, L80-81, L90, L217). A marker in a comment would also
  give free text a meaning.
- Model settings are a closed list of 17 (`spock_types/src/lower.rs` L680-698). An unknown
  key is an error (L4360).
- The setting `expect` exists and means what `spock test` expects (`main.rs` L109-113).

So suppression has two layers, and no new syntax.

**1. Intent by construction.** Every gating lint names an existing construct that states
the intent and makes the finding go away:

| Lint | Intent form |
|---|---|
| `dead-action` | A model whose `next` leaves the action out |
| `symmetry-undeclared` (`note`) | A sibling model, `model m_sym { ..m; symmetry = [T]; }`. Lint must then stop reporting `m` (today it does not) |

This is RFD0001's "write `let`" applied to lints. No marker is written down, so none can go
stale, and there is no unused-suppression problem. A lint with no intent form stays a
`note`; that is why `symmetry-choose` is one.

**2. One gate in the consumer.** A consumer's CI job has two rules:

1. Any exit other than 0 or 20 fails. A `warning` is never accepted by a golden.
2. The golden records `note` findings and `inconclusive` entries only. The job compares
   lint's `--json` with the golden byte for byte; a new or vanished entry fails until the
   golden changes in the same commit. A golden that contains a `warning` is refused by the
   job.

So re-blessing can accept advice, never a gating finding. An agent that adds a dead action
cannot clear the job by updating the golden: the golden would hold a `warning`, which the
job refuses, and lint would still exit 19. Because the comparison is byte for byte, a change
to a message's wording re-blesses every golden that holds that code; that is the price of a
diff a reviewer can read.

Rule 1 accepts 20, and that leaves one way around the gate: lower the budget in the workflow
file until the search stops before it finds the dead action, then re-bless a golden that
holds an `inconclusive` entry. One rule closes it, and one makes it visible. A model the
consumer knows completes is listed as such in `ci/lint_golden.sh`'s model list, and for it
the job requires exit 0, not 0 or 20. For any other model, `--write` refuses to add an
`inconclusive` entry to a golden that had none unless it is given
`--accept-inconclusive MODEL`, so accepting a stopped search is a typed act a reviewer sees,
not a side effect of a re-bless. The byte comparison already fails when the job's budget and
the golden's recorded `budget` differ; that catches a budget change with no re-bless, and
nothing more. The named consumer in step 5
lists both its models this way, so for it 20 fails.

**How a golden is updated.** By a checked-in script with typed flags, `ci/lint_golden.sh`:
`--check` runs lint on the listed models and compares; `--write` rewrites the goldens,
refuses to write one that holds a `warning`, and refuses a new `inconclusive` entry without
`--accept-inconclusive MODEL`. No environment variable is involved, and CI
only ever runs `--check`. The repo's existing golden test uses the variable `SPOCK_BLESS`
(`crates/spock/tests/golden.rs` L43); that is a pre-existing, test-only exception and not a
model for this one.

**Rejected:** a CLI `--allow` (a fact about the model on a flag, against RFD0008 L843
"There is no CLI flag"); a sidecar file spock finds by name (ambient configuration); an
environment variable for warnings-as-errors or for blessing; `@allow`/`@expect` attributes
with a `reason` (new syntax, and `expect` is taken); a spec-side model setting for expected
findings (it changes the language); `--list-suppressions` (nothing to list).

### Catalogue

| Lint | Placement | Level | Reason, and what would change it |
|---|---|---|---|
| `dead-action` | Trunk candidate, after the determinism fixes, a census and a consumer | `warning`, only after a complete search | Exact on a complete search. Small models make actions dead on purpose, which the intent form covers. Corpus hits are commit-message claims, not verified |
| `symmetry-choose` | The fact moves into the checker's `warnings` (trunk). In lint, a `note` | `note` | No intent form, and inexact as to the answer. The fixture shows the harm (`tests/lint.rs` L53: plain 12, symmetric 0). An exact variant is later work |
| `redundant-guard` | `exp/` | `note` | Its own fix text says "or keep it as documentation" (L334), which admits effective false positives. Corpus hits are not verified or triaged |
| `symmetry-undeclared` | `exp/`, or a `note` that never gates | `note` | Does not check the constants. Fires when a `_sym` sibling already exists |
| `dead-arm` (Dec 7 2026, `lint_arms.rs`) | `exp/` | `warning` (`spec-bug`) when no model of the file takes the arm; `note` (`configuration`) when another model takes it or the decision reads only constants | From `spock check --arms` (`docs/design/arms.md`), only after a complete search; the file's other models are searched within the same budget. The constant test is by name. Found arms no model takes on lsm (`in_l0`) and admit (`after_ok`/`after_fail` on `Open`); none on raft-rs, whose searches don't complete |
| `unreachable-goal` (Dec 7 2026) | `exp/`, staged | `note` now. A goal kind becomes a `warning` only after it passes the two-bar census below and has an intent form | A goal `check --cover actions,guards,writes,conditions` reports unreachable after a complete search. Exact as to reach, so soundness should hold by construction; usefulness is the open question. 3c's C (conformance-testbed `eval/RULE.md` item 16) found 45 such goals on 11 clean testbed specs, 39 rated dead code or too narrow, but every one of those is a write goal, and a later review found the dead-code write goals look infeasible by construction (a generator artifact, not a spec bug) |
| `vacuous-property` (proposed Dec 7 2026) | `exp/` | `note` | A property whose trigger (the antecedent of an implication in an invariant, read with reflexive bindings, or `p` of `leads_to(p, q)`) no reachable state meets. Would be a `--cover triggers` family that lint reads. Intent form: a model that leaves the property out. No finding on the 11 testbed eval protocols; design in the report "Uncovered property triggers" |
| `coverage-incomplete`, `coverage-unavailable` | Dropped as codes | | Run statuses, not findings. They become `inconclusive` (20) and `check_failed` (check's code) |
| `trace-choice-unlogged` | Dropped | | A heuristic that is true of correct specs too |
| Shape heuristics, domain-size estimates, constraint advice, dead-message inference | Dropped | | Heuristic, or they hide bugs. Estimates also break lint's own rule, "reported only as measured, never estimated" (L6-8) |

The trace lints are in [Later RFD](#later-rfd-non-normative).

### Graduation from `exp/` to the trunk

Each gate is written down before any run. In scope here: `dead-action` as a gating
`warning`. `redundant-guard` may graduate as a `note` by the same census.

**Parity, for the coverage lints.** `dead-action` and `redundant-guard` are views of
`check --cover` on a complete search, so recall against `--cover` is 100% by construction
and measures nothing. Their evidence is a parity test instead: on every corpus model whose
search completes under the census budget, lint's findings equal the goals of
`check --cover actions,guards --json`. The join key differs by lint, because the ids do:
`dead-action`'s subject is the action's name, and `redundant-guard`'s is the guard's goal id.

- `dead-action`: joined by action name with the action goals under `unreachable` and
  `unreachable_within_constraints`.
- `redundant-guard`: joined by goal id with the guard goals with status `unreachable`
  whose action is taken, minus
  the domain guards (`p in S` for a parameter `p`, today's `is_domain_guard`, L246-269).
  The test states the filter, so a change to it is a visible change to the test.

**Precision, from a census.** A measurement job, not a gate on the corpus:

1. CI runs `spock lint --json` with the budget and worker count written in the workflow
   file on every model of every spec in `specs/` and `examples/`: 143 `.spock` files and
   about 229 models at daadced (lines that open a `model`).
2. It records, for each lint: models complete, models `check_failed`, and models stopped at
   the budget. 17 files set `expect`, so bug models are in the census on purpose; their
   `check_failed` status is recorded, and they count toward no lint's denominator. Nor do
   budget-stopped models.
3. A checked-in triage table has one row per finding `id`: `fix` (the author would change
   the spec), `intended` (it clears through its intent form) or `wrong`. The census job
   fails if a finding has no row or a row names an id that no longer fires. The table is a
   separate file from the census record because the record is lint's output, regenerated
   mechanically, and the dispositions are a person's judgment that must survive a
   regeneration; they join by `id`.
4. Report counts, not percentages. To graduate `dead-action`: at least 100 models complete
   under the census budget; at least 5 findings from at least 3 spec files (fewer is
   "insufficient", never "pass"); zero `wrong`; and every `intended` finding cleared
   through its intent form, so the corpus then has no `warning` and the census can become a
   gate under the two rules above.

**The basis of these numbers.** They were set before the census, by the author of this RFD,
knowing the unverified commit-message claims for `dead-action`: 3 + 2 + 1 = 6 findings in
exactly 3 spec files (Unresolved 3). So "at least 5 findings from at least 3 spec files"
sits just under the one number it will be compared with, and it looks fitted to that
number. It was not derived from anything else, and this RFD does not claim it was. Read it
as a floor below which the census says nothing, not as evidence of precision: zero `wrong`
among 5 findings supports only "no wrong finding was seen". 100 is under half of the 229
models and is the floor for calling the corpus exercised; the record states the actual
count. If every finding is `intended`, the result is reported as "fires only on models that
are small on purpose", and graduation is then a decision recorded in the triage table's
commit, not an automatic pass. The same holds if the census confirms the 6 claimed findings
and nothing more: meeting the floor by exactly the findings that set it is reported as such.

The census record is regenerated only by `ci/lint_census.sh --write`, run by a person and
committed; it has no bless path in CI.

**`unreachable-goal`: staged, two bars (Dec 7 2026).** Josh approved this in the project
chat; the evidence program states the same rule as conformance-testbed `eval/RULE.md` item 19,
which replaces item 16's "default-on warning". It adds a precision bar to this section's
soundness bar rather than choosing between them, because they measure different things.

1. **Stage 1, now:** a `note`. It never gates, and `spock check` does not print it by
   default.
2. **Stage 2, a `warning`,** per goal kind (actions, guards, conditions, writes), only when
   the census passes all of:
   - **Soundness: zero `wrong`.** Wrong means some reachable state meets the goal. Each
     finding's model is rerun with `SPOCK_VM=1 --workers 1`, and, on a model that declares a
     `symmetry`, on a copy without it (when that copy completes); a disagreement is `wrong`.
     One `wrong` fails stage 2 for every kind.
   - **Precision: more than half useful,** once `intended` findings leave the denominator
     (a tie fails). Useful is `fix` (dead code in a guard, condition or action) or
     `too narrow` (the model's constants exclude a state the implementation reaches). A
     write goal whose wrong version is infeasible by construction is a `generator artifact`
     and not useful. Every finding is rated (no sample): three raters with the testbed's
     `eval/lint-rubric.md` plus the `generator artifact` label, majority, no majority =
     `intended`.
   - **Floor:** at least 100 complete models, and at least 10 findings over at least 3 spec
     files in `specs/` and `examples/`. `redteam/` and test fixtures are reported apart and
     never decide.
   - **An intent form for the kind.** This section's rule 4 holds: a gating `warning` must
     clear through a construct in the spec. Action goals have one (`dead-action`'s). A guard
     goal's finding means the require never decides alone, so its intent form is
     `redundant-guard`'s: delete the require. A require kept on purpose as documentation has
     no intent form today, and nor does a write or condition goal. Those kinds stay `note`
     after a passing census unless this RFD adds a way to mark them (Unresolved 5).
3. **Marking `intended` in the census.** The triage table's `intended` rows, joined by goal
   id, as above. The table is the census's record, not something spock reads, so it cannot
   clear a finding in a user's run; that is why stage 2 also needs the intent form.

**Consumer.** A lint that claims no bug kills needs a named consumer and a negative test
that failed first; see step 5.

No sampling with a confidence bound: that is a verdict from a sample. No telemetry with
automatic demotion: it needs users that do not exist, and it is not deterministic.

### Ownership

`crates/spock`, `spock_types` and `spock_report` are the front-end session's (AGENTS.md
L16). `lint_cmd.rs` is fork-only. Changes outside it:

- `main.rs`: help text, `load_with` returning the warnings, and `warnings` in each command's
  JSON.
- `spock_report`: the `warnings` field, and the goal-id function on typed goals.
- `spock_types`: `Warning` gains `subject` (a public API change, though `spock_ir` is
  untouched).

The `warnings` field and the `Warning` change are announced to whoever owns check's JSON and
`spock_types`. Nothing here touches `spock_ir` or the engine.

## Drawbacks

- Lint is a second command for an author to learn, beside `check --cover`.
- 20 and 10-13 are shared with `check`. A consumer that runs several commands must know
  which one exited; the meanings are the same.
- `symmetry-choose` no longer gates in lint. A consumer that wants it to must read the
  checker's `warnings`.
- Moving `--measure` to a bench removes a measured number an agent could read in one run.
- Adding `warnings` changes 24 goldens once: the 7 check goldens and the 17 trace JSON
  goldens. The two committed `f0004-example` files are regenerated with them.
- The census costs more than the lints themselves.

## Rationale and alternatives

- **Fold lint into `spock check`.** `dead-action` and `redundant-guard` add no analysis
  beyond `--cover`, and one process means one snapshot. But check's exit codes are TLC's,
  and a dead action should not change them. Spec-quality findings also need the fix,
  verify and breaks shape. Placement by kind keeps the soundness fact in check and the rest
  out of it. This is also why lint can be dropped without losing the soundness fact.
- **`symmetry-choose` as a gating `warning`, cleared only by pinning the value or dropping
  the symmetry.** Rejected: the three corpus specs would have to change their meaning
  before graduation, and the gate would rest on an inexact fact.
- **A rustc-style level ladder (`allow`/`warn`/`deny`/`forbid`) with per-run flags.** A
  fact about the model would live on a flag, and two runs would check differently.
- **Levels named `gate` and `note`.** Clearer, but `warning` is what `spock_types` and
  every other tool call it; one sentence in Levels says it gates only in lint.
- **Exit codes 0/1/2.** 1 and 2 are taken.
- **Exit 20 when the model's check failed.** It would widen 20's row from "stopped at the
  budget" to "did not finish". Check's own code says more and means the same as in check.
- **NDJSON, SARIF or LSP fields.** The trunk's convention is one JSON document with
  `version`. No consumer asks for the others.
- **A spec-side model setting for expected findings.** Rejected in the fork: it changes the
  language, and old binaries reject it.

## Prior art

- **rustc** lint levels and `#[expect]` with `unfulfilled_lint_expectations`
  (doc.rust-lang.org/rustc/lints/levels.html). The golden plays `expect`'s role here.
- **ESLint and Ruff** exit 0 clean, 1 findings, 2 tool failure.
- **Tricorder** (Google, CACM 2018): checks shown at review time, with a kill switch for
  checks developers find noisy. The census replaces the kill switch. Cited, not verified.
- **SWE-agent** (arXiv 2405.15793): a lint gate on edits improved its results; the first
  diagnostic matters most. Cited, not verified.
- **"Green CI, Swallowed Errors"** (arXiv 2612.02421, preprint): agents rarely suppress
  warnings and more often clear the warning while keeping the bug. Cited, not verified; it
  is why a golden may never hold a gating finding.
- **Spock itself.** Leo's tiers: meaningless constructs are errors (RFD0001 L306), liveness
  under symmetry is an error where TLC warns (RFD0007 L209-212), and what was not checked is
  listed (`Report.unchecked`). There is no style-warning tier; `note` is the fork's.

## Unresolved questions

1. **Upstream.** Decided: this is a fork RFD and is not proposed upstream. It is written
   so that lint can be dropped without losing the soundness fact, which lives in the
   checker's `warnings`.
2. **A spec-side setting for expected findings.** Decided: rejected in the fork, because it
   changes the language.
3. **Corpus firing counts.** The counts in commit messages (`dead-action` in
   flash_with_mutex 3, voucher_transaction 2, bcast_byz 1; `redundant-guard` in Paxos
   `one_acceptor` and 14 corpus specs; `symmetry-choose` on QuePaxa, `multi_paxos` and
   `simplified_paxos`) have not been rerun or triaged. The census settles them.
4. **Load warnings in `spock check` text.** Whether the stderr lines stay, or move into the
   report text only.
5. **Marks for unreachable goals with no intent form.** A defensive require, a condition
   row or a write variant that is unreachable on purpose has no construct that clears it, so
   under rule 4 it can never gate. The options are to keep those kinds at `note` (no new
   syntax, Unresolved 2 stands), or to reopen Unresolved 2 for this lint alone with a model
   setting that lists goal ids, which needs an unused-mark check and the front-end owner's
   agreement. Open, with Josh (Dec 7).

## Rollout

Efforts are estimates from reading the code, not from prototypes. Each step has a gate,
and each test in a gate is written to fail before the change.

| Step | What | Gate | Effort (estimate) |
|---|---|---|---|
| 1 | Mark `spock lint` experimental in its help text and docs/exit-codes.md. Move `--measure` to a bench target | A test that `--json` on every fixture has no `seconds` or `factor` and prints the same bytes twice; the help text test names "experimental" | 1 day |
| 2 | `warnings` in the JSON of `check` (all modes), `prove`, `trace`, `walk` and `reach`, and in check's text; `load_with` returns the warnings; `docs/rfds/f0004-example/taken/trace.json` and `run.json` regenerated | A `--json` golden on the `symmetry_choose` fixture, written to fail first; a cache-hit test that still carries the entry; a test that `walk --json` and `reach --json` on a symmetric model with a `symmetry-choose` warning print the refusal document with that entry in `warnings`; in this commit, the 7 check goldens in `crates/spock/tests/golden/` and the 17 `.json` trace goldens in `crates/spock/tests/golden/trace/` updated, and no other file under either; the testbed's shrink goldens unchanged; the oracle's parity run unchanged | 2-3 days |
| 3 | Determinism: in-process coverage, loader bytes, typed results, goal ids moved to typed goals, the engine's stop reason, check's budget and workers, sort order, the version rule | The id test (same ids as today's JSON path on every corpus model); the parity test (action goals by name, guard goals by id); the 1-against-4 workers test; no `serde_json::Value` read in `lint_cmd.rs` | 4-6 days |
| 4 | `Level` enum, `status` with `check_failed`, exits 19, 10-13, 20 and 150 with the two 150 statuses, `--no-search` removed, stable ids, `Warning.subject`, JSON v2, goldens per code and status; update `main.rs` help and docs/exit-codes.md | One golden and one exit test per status and per code, each failing first; one test for the dead-action-with-guards-stopped case (exit 19, one `inconclusive` entry); one for a runtime error in the model (exit 150, `check_failed`); one for a spec that does not load (exit 150, `error`) | 3-4 days |
| 5 | The consumer: a `lint` job in `.github/workflows/testbeds.yml` that runs `ci/lint_golden.sh --check` with `bin/spock lint --json` on the conformance testbed's `testbed/specs/paxos/paxos.spock` with `--model three_acceptors` and `testbed/specs/multipaxos/multipaxos.spock` with `--model small` (at `TESTBED_REF`), the models the `verdicts` job checks, with `--max-distinct 2000000` written in the job. Measured at `TESTBED_REF` 86ed3da with `check --cover actions,guards`: `three_acceptors` has 3,921 distinct states and `small` has 1,300,711 (about 8 s), so today's lint default of 1,000,000 would stop `small`. The count is the model's own search; if the guards search needs more, the job's number is raised in the commit that wires it, with the measured count in a comment. Both searches must complete, so the job requires exit 0, not 0 or 20, comparing with goldens under `.github/testbeds/lint/`, as the mutant tables compare with `.github/testbeds/<protocol>.expected`. The census job and triage table | The job's negative step: a committed seed, `.github/testbeds/lint/paxos_dead.patch`, applied to the testbed's `paxos.spock` (one action's guard made unsatisfiable), must make lint exit 19 and `--check` fail; it is added before the job is wired green. `--write` refuses a golden with a `warning` (a test); `--write` refuses a new `inconclusive` entry without `--accept-inconclusive` (a test) | 4-6 days |
| 6 | Graduate `dead-action` if it meets its gates, and drop "experimental" | The census counts in Graduation, and the parity test green on every completed model | 1 day, plus triage |

Steps 1 to 5 total about three to four weeks and touch fork files, plus one additive field
in the JSON of the commands that load a model.

## Later RFD (non-normative)

This appendix records work that is out of scope here. It is not part of this RFD's
decisions, except one rule: any lint that lands later uses this RFD's levels, codes,
statuses, exits and gate rules.

**Mutation recall, where lint and ground truth differ.** Mutation recall applies to an
exact `symmetry-choose` and to the trace lints, never to the coverage lints (see Parity).
Before any run, a pre-registration step:

- L1. For each lint, write the operator as a source rewrite with its site definition,
  count the sites per protocol, and commit the operators and counts. Fewer than 50
  non-trivial mutants (the mutant loads and its plain check completes under the stated
  budget), or fewer than 2 protocols, is "insufficient", and the lint stays in `exp/`.

The operators:

- `symmetry-choose` (exact variant): for each `choose x in S where c` in a model whose
  `symmetry` lists a type that `S` mentions, where `c` has a top-level conjunct `x == e` or
  `e == x`, delete that conjunct. One site per such `choose` per model. Ground truth: the
  plain and symmetric checks of the mutant differ in answer or in distinct-state count. 13
  files in `specs/` and `examples/` declare a symmetry.
- `trace-field-ignored`: for each arm of a log mapping, and each field the arm binds by name
  whose binding is used, drop the field entry and add `..` if absent. Ground truth: a log
  that differs from an accepted one only in that field is rejected before the mutation and
  accepted after it.
- `trace-arg-unbound`: for each action argument in a mapping arm that is taken from a field
  of the line, replace it with a value drawn from `any` over the argument's type. Ground
  truth as for `trace-field-ignored`, on the argument's field.

Only one file in the tree has a `log` setting (`specs/ewd998_chan.spock` L312), so the
trace lints cannot meet "2 protocols" in-repo, nor the evidence programme's "at least 2
kills in each of 2 protocols" on implementation crates. They stay in `exp/` until a second
logged protocol exists.

**The trace lints' access to `f: _` against `..`.** Checked at daadced:

- The AST keeps the difference. `PatternKind::Named { path, fields, rest }`
  (`spock_syntax/src/ast.rs` L444-448) lists each written field with its optional pattern,
  and `rest` is true when `..` was written (parser `spock_syntax/src/parser.rs` L1455-1475).
  `f: _` is a field entry whose pattern is `PatternKind::Wild` (parser L1419).
- Lowering erases it. In `spock_types/src/lower.rs` the `Named` arm (L3649-3694) builds one
  slot per constructor field. A written `f: _` lowers to `ir::Pattern::Wild` (L3576, via
  L3667). A field left out under `..` gets `unwrap_or(ir::Pattern::Wild)` (L3692). Both end
  as `ir::Pattern::Wild` in the same position of `ir::Pattern::Ctor`, and `ir::Pattern`
  carries no span (`spock_ir/src/lib.rs` L462-474).

So the distinction is visible only while lowering. The recommended route is a lowering
warning: lowering, which has the AST and already emits `Warning`s (as for
`symmetry-choose`), emits `trace-field-ignored` for a log-mapping arm that drops a field
under `..`. It appears in `spock trace`'s `warnings`, and lint mirrors it. No AST leaves
`spock_types`, nothing is reread, there is one snapshot, and `load_warned`'s signature does
not change. Returning per-arm field lists from lowering would change a public `spock_types`
function; parsing the captured bytes again is a second snapshot. Both are rejected.

This must answer RFD0001's rule. Lowering says "this pattern doesn't say field X; add it or
`..`" (`lower.rs` L3683-3689), which makes `..` the language's explicit way to ignore
fields, and the warning would say it is not explicit enough. The later RFD must argue why a
log-mapping arm differs: elsewhere, a field dropped under `..` is a value the spec itself
made, so nothing is lost; in a log mapping, the field is an observation of the
implementation, and dropping it narrows what trace validation checks. If that argument does
not hold, the lint is a `note`.

**An exact `symmetry-choose`.** Whether the engine can report a reached state where a
`choose` under a symmetry has two matches, cheaply, since under a symmetry it already runs
`choose` to the end of its loop (`symmetry.rs` L14-17). Feasibility is not verified. With
it, `symmetry-choose` could become a `warning` whose intent form is a model without the
symmetry.
