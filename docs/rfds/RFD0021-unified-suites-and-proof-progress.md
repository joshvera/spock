# RFD0021 - Unified suites and proof progress

- Feature Name: `unified-suites-and-proof-progress`
- Status: Draft
- Author: Leo Ostera
- Start Date: 2026-12-07

## Summary

Make `check` and `prove` share source discovery, model selection, parallel scheduling and
expectation assessment. `spock check` is the one way to run a suite: bare `spock` is
`spock check` with the same arguments, and `spock test` is removed. Show each result and
every available counterexample by default, including expected bugs. `--quiet` is only a
reporter: completion dots and `E`, followed by unexpected failures and a summary. Add
honest live proof progress from typed prover events, not a fabricated state-exploration
counter.
This records the v0.14.0 contract; it
supersedes the command split described in RFD0013 and in older RFDs' exit-code tables, and
the trace assertion contract is unchanged. Version 0.13.0 had the separate commands.

## Motivation

A silent solver looks stuck. A command named `check` that fails a deliberately buggy
regression model while `test` passes it creates two competing mental models. Requiring
a separate invocation for every proof model prevents project-level verification.
Users need one suite workflow and a clear distinction between an actual answer and
whether that answer meets the model's declared expectation.

## Guide-level explanation

```
spock check                         # all models recursively under ./spec
spock prove                         # the same discovery and parallelism
spock check spec/queue.spock         # every model in the selected file
spock prove spec/ --model safety     # exact model name across selected files
spock check --filter queue --quiet   # presentation changes, not execution or grading
spock check --ignore-expect          # raw actual-outcome exits, for debugging/oracles
```

Default output is dense, per-model, and includes available behaviors/CTIs even when
expected. An unexpected success names the missing expected violation; it invents no
counterexample. Quiet output uses `.` for a matched case and `E` for every unexpected,
unknown, unchecked or erroneous result. After the completion line, print failure detail
and the summary. File errors remain visible and do not stop other selected models.

Proof progress is model-scoped, for example (final lines on stdout, the live line on
stderr):

```
mutex_small: proved 24/24 obligations in 0.04 s
mutex_bug: failed (23/24 proved, 1 failed in 0.03 s)
⠙ spec/mutex.spock mutex_large: checking proof obligations · 17/42 obligations finished · 4 running [00:00:12]
```

A redirected stderr gets `proving spec/mutex.spock mutex_large: preparing`, then a plain
line of the same progress every two seconds.

Before planning finishes show the actual phase and elapsed time, without a percentage
or made-up total. Counterexample reachability checks are a separate phase. Terminal
animation goes to stderr; redirected logs receive bounded periodic plain updates.
Quiet and JSON modes suppress animation, and stdout JSON is always machine-readable.

## Reference-level explanation

### Discovery and source roots

All suite commands accept files/directories, exact `--model`, substring `--filter`, and
the same recursive defaults. Explicit files with multiple models are suites, not an
ambiguity error. Default missing/empty/no-selected-model suites are errors. Discovered
library-only files are ignored; explicitly selected library-only files are errors.
Dot/generated directories and directory symlinks are skipped. Overlapping selections
must not execute a model twice. Import-root selection is fixed per graph as specified
in RFD0020; it is not a second search strategy in this scheduler. `--root DIR` without
explicit paths selects DIR itself; with paths it changes only module resolution.

### Trace-only models

`check = false;` excludes a model from suite searches and proofs. This Boolean
setting defaults to `true` and follows `..base;` inheritance. Selection still
includes these models, so loading errors remain errors. After successful loading,
human output shows `SKIP` and “not checked”, quiet mode marks the model `S`, and
JSON emits `outcome.kind = "skipped"` with `reason = "check = false"` and no
engine statistics. Both `passed` and `expectation_matched` are false. Skips
count separately and do not change the exit when other models run. If every
selected model is skipped, both normal and raw grading exit 15.

`spock lint` keeps static diagnostics and excludes trace-only models from
coverage, measurements and searches of sibling models. The daemon and MCP
check and proof commands also report a skip. This policy lives on
`spock_types::Loaded.check`. Direct library calls that take a lowered
`Program` still operate on its full behavior, including trace validation.

### One worker budget

`--workers N` bounds the total solver/search worker allocations across concurrently
running models. Without the flag, a positive `SPOCK_WORKERS` supplies the budget, otherwise
use one worker per core. Invalid environment values are configuration errors; an explicit
flag takes precedence. Split it into at most min(N, selected cases) execution lanes and give
each lane a positive share, distributing the remainder deterministically. A model does
not independently acquire all cores. Proof obligations may run concurrently only within
that model's share. Coordinator/UI threads are not extra solver workers.

Both `--workers` and `SPOCK_WORKERS` set a ceiling. For floating-point proofs, the
native solver reuses one session per model so it builds the bit-level circuits once.
Independent models can still run in parallel. Native proofs without floats and proofs
using Z3 or cvc5 can use the full lane share.

Capture source bytes during discovery and run all selected cases, including after a
failure. Preserve discovery order in JSON; human completion output can follow actual
completion order. Thread creation, worker panic, missing completion and output errors
are infrastructure failures, never implicit success. Existing public engine/prover
entry points remain usable without CLI reporting.

### Actual outcome versus assessment

Keep the actual native/symbolic/proof report intact. Assess expectations from typed
outcomes, never by decoding or matching the human report. Include `expected`,
`expectation_matched` and `passed` as additive CLI JSON metadata. `--ignore-expect`
selects raw actual-outcome exits; it does not rewrite the recorded actual outcome.
Check/prove print one existing actual report per model as JSON lines, with additive
assessment fields. There is no aggregate suite document: the version-1 aggregate of the
removed `spock test --json` is gone, and a consumer counts the rows whose `passed` is true.

Runtime errors, limits, timeouts, unknowns and unchecked requirements cannot match a
semantic expectation. Proof success means applicable obligations proved; unsupported
model requirements are identified, not silently promoted to a complete model proof.
Models with no applicable obligations are explicitly identified, not counted as proved.
A vacuity failure is not safety proof success.

An induction counterexample may be unreachable. A model's `expect = invariant(...)`
requires a known reachable violation (e.g. an initiation failure), not merely a matching
name on an inductive-step CTI. The current grader recognizes matching initiation
failures directly; consecution CTIs stay incomplete for a violation expectation even
when separate bounded triage reaches the pre-state. Preserve that witness without
claiming triage was used to discharge the regression grade. Keep CTI, reachable
violation, unknown, unsupported and proved evidence distinct. Do not introduce an implicit `expect = CTI` interpretation.
Bounded triage cannot establish unreachability beyond its search depth.

Default check/prove suite exits: 0 when all cases match and their applicable scope is
complete; 1 for an unexpected semantic answer; 15 for unknown/incomplete solver work;
150 for source, checker or infrastructure errors. An empty selection exits 150. Raw mode preserves actual outcome exit priorities, with 150
highest and other failures chosen deterministically in discovery order.

### Progress lifecycle

The prover owns typed phase/plan/start/finish/cache events; the CLI owns rendering.
Events identify actual work and are thread-safe because obligations run in Rayon.
Do not add console output or callback fields to serialized proof options. The silent
public proof entry point delegates to the same implementation with a no-op observer.
Counts represent obligations, not states, and only use a total after a real plan exists.
Fast EPR and cached results must not claim external solver activity. Do not log source,
SMT bodies or state values per progress tick. Final reports remain authoritative.

Use a maintained terminal progress library rather than a custom ANSI animation engine.
Keep completion/detail output serialized so concurrently running models cannot interleave
counterexample lines. Restore/clear live displays on success, error and interruption.

## Drawbacks and alternatives

- Check/prove default exit grading changes intentionally. Raw mode is the explicit seam
  for external oracles and tools requiring actual exits. Trace conformance never applies
  model expectations and is not changed by this proposal.
- Keeping a separate `test` implementation would be smaller initially but would recreate
  option, parallelism and reporting drift. Keeping `test` as a second spelling of the
  suite, with its own aggregate JSON and 0/1 exits, would keep two contracts for one
  workflow, so it is removed. Because bare `spock` accepts paths, `spock test ...` is a
  usage error (exit 2) that names `spock check`, never a suite path named `test`.
- A spinner alone is responsive but hides which proof obligation is slow. Percentages
  during encoding or arbitrary solver internals are less honest than phase + elapsed time.
- Per-model full traces are more output; quiet mode addresses volume without suppressing
  evidence or changing what counts as a passing regression.
- A SAT/UNSAT model label exposes solver internals and obscures vacuity and CTI reachability.
  Use user-level evidence labels instead.

## Testing

Exercise real CLI processes on nested suites, files with multiple models, selection,
expected bugs, unexpected success, invalid files, unknown/unsupported proofs, cache and
JSON modes. Test full/quiet assessment equivalence and expected-counterexample visibility.
Assert worker-budget arithmetic and scheduling with deterministic synchronization, not
wall-clock races. Test progress events with in-memory sinks and terminal rendering with
a pseudo-terminal, plus non-TTY output without escape codes. Native/VM behavior and
raw JSON outcome/counterexample parity must be preserved apart from deliberate new
assessment fields and formatting. Do not replace unknowns/timeouts with synthetic passes.
