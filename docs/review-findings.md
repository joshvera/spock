# Review findings

The Dec 6 adversarial review of `test-generation` (report: research/reports/Adversarial review of
test-generation merges.md in the project files) found these problems. Each row names the test that
pins its fix, so a finding is closed only when a test would fail if it came back. Workstreams: W1
trace, W2 shrink, W3 driver and codegen, W4 eval, W5 CI, W6 perf, P0-P2 the plan owner (plan
phases 0 to 2).

| # | Finding | Owner | Status | Test |
| --- | --- | --- | --- | --- |
| 1 | A packed seen set panics in the probability check (`SeenSet::find`) | P0 | fixed | `crates/spock/tests/probability.rs::a_probability_check_reads_a_seen_set_that_packs_its_states` |
| 2 | `--cover values` calls reachable values unreachable under a symmetry | P0 | removed from trunk (`exp/cover-values`) | `crates/spock/tests/check.rs::cover_values_and_all_are_not_families` |
| 3 | The CI verdict step can't fail (no `pipefail`) | W5 | open | |
| 4 | `trace --log` and `--depth-first` ignore `--require-*` and `--max-stutters` | W1 | fixed: they refuse them, exit 150 | `crates/spock/tests/trace_logs.rs::several_logs_or_depth_first_refuse_the_coverage_gates` |
| 5 | The same trace gets opposite verdicts in breadth-first and depth-first | W1 | fixed: depth first searches every state when the model checks anything | `crates/spock_engine/tests/trace_final_closure.rs::every_way_of_checking_gives_the_reference_semantics_answer` |
| 6 | `Session::enabled` is wrong for chained lines | W1 | fixed: `Check::takes` tries the line's action from each state | `crates/spock/tests/trace_strict.rs` |
| 7 | Value pin names collide | P0 | removed with `--cover values` | |
| 8 | Inserting a require renumbers every later guard pin | P2 | fixed: goal ids digest the goal's own text (Phase 2b, PR 35); `graph_fuzz.py`'s `insert-require` rewrite checks it on every seed | `crates/spock/tests/check.rs::inserting_a_require_keeps_every_other_goal_id` |
| 9 | A cut search gives a stronger guard witness than the full search (family-wide fallback) | P2 | fixed: one search, no fallback; a cut search reports only unique-cause witnesses (Phase 2a, PR 29); `graph_fuzz.py`'s budget check compares every cut witness with the full one | `crates/spock/tests/check.rs::a_budget_that_hides_a_short_circuit_fallback_writes_no_conflicting_case` |
| 10 | Codegen emits Rust that doesn't compile on name collisions, exit 0 | W3 | fixed | `crates/spock/tests/types_cmd.rs::rust_refuses_names_that_collide`, `::rust_driver_names_avoid_its_own_code` |
| 11 | A driver refusal and a harness error are the same value | W3 | fixed (`Applied` + `DriverError`) | `crates/spock/tests/types_cmd.rs::generates_a_rust_driver_with_a_method_per_step_action`; testbed `crates/harness/tests/contract.rs::a_driver_error_aborts_the_run` |
| 12 | The testbed harness reads only `coverage.unreachable`, so budget-missed goals pass | P0 | fixed (testbed) | testbed `harness::goal_status_tests` |
| 13 | `--cover conditions --pin` writes no rows, silently | P2 | fixed: `--cases` writes a case per reached row | `crates/spock/tests/check.rs::cases_check_says_which_input_the_spec_now_takes_differently` |
| 14 | Writes have a fifth status, `"undefined"`, outside `Status` | P2 | open | |
| 15 | Silent caps `MAX_PER_ACTION = 200`, `MAX_ALL_ROWS = 6` | P2 | open | |
| 16 | Control flow on error-message text (`culprit`, `writes::blame`, harness `whys.contains`) | P2 | in progress: errors are typed (`ErrorKind`) and `Builtin::Defined` catches only undefined ones; P2 deletes `culprit` and `blame` | `defined::defined_is_false_where_its_argument_is_undefined`, `defined::defined_does_not_catch_a_limit` |
| 17 | `--cover all` is 2x slower than separate runs | P0 | removed | `crates/spock/tests/check.rs::cover_values_and_all_are_not_families` |
| 18 | Shrink default `jump` is unsupported on Paxos and Multi-Paxos | W2 | open | |
| 19 | `spock reach` exits 0 when incomplete; `stopped` is a Debug string | W2 | open | |
| 20 | Failure signature is a Debug string; probe blame ignores `Diverges.line` | W2 | open | |
| 21 | `check_json` cache keyed on the top spec file only | W2 | open | |
| 22 | Shrinker has one trivial unit test and no CI | W2 | open | |
| 23 | `verdict_diff` baseline "main" already holds the perf changes | W5 | open | |
| 24 | No CI job runs `cargo test` | W5 | open | |
| 25 | `.expected` tables pin counts, not mutant names, across repos at an unpinned ref | W5 | open | |
| 26 | `SeenSet` has accessors that panic depending on the model's types | W6 | fixed: same as 39 (typed seen sets, PR 33) | PR 33 tests; `graph_fuzz.py` parity (`SPOCK_PACK=0`) |
| 27 | RFD0004's packing cost hides the worst case (PaxosCommit +10-15%) | W6 | open | |
| 28 | `--cover writes` takes 84 s vs 1.2 s plain on Multi-Paxos `small` | W6 | open | |
| 29 | Mutant edits stay in the tree when a run is killed | W4 | open | |
| 30 | Evidence fitted to features (co-designed mutants, no random-walk baseline) | W4 | open | |
| 31 | `trace --goal` prints an inverted message; exit 16 has three meanings | W1 | fixed: `--goal` removed, 16 means a coverage gate failed | `crates/spock/tests/trace_logs.rs::trace_has_no_goal_or_stats_flag` |
| 32 | The closure is implemented three times; batch and session disagree | W1 | fixed: one closure (`Check::close`), `Session::finish` | `crates/spock_engine/tests/trace_final_closure.rs::every_way_of_checking_gives_the_reference_semantics_answer` |
| 33 | A mapper bug exits 14 as a divergence | W1 | fixed: `mapping_error`, exit 17 | `crates/spock/tests/golden/trace/mapping_error.json` (`trace_golden`) |
| 34 | RFD0016, RFD0008, F0003 disagree with the code | P7 | fixed: RFD0016 and RFD0004 rewritten (PR 35), RFD0008 (PR 32), F0002 reviewed (PR 49), F0003 checked against the code; `reach`'s budget stop moved from 17 (trace's mapping error) to 20 | `crates/spock/tests/reach.rs::a_search_the_budget_stops_exits_20_and_says_so` |
| 35 | Strict mode treats only `Matches` as enabled, so a refused input whose step breaks an invariant passes | W3 | fixed (testbed harness) | testbed `crates/harness/tests/contract.rs::strict_fails_a_refusal_whose_step_breaks_an_invariant` |
| 36 | The Multi-Paxos driver re-checks spec guards, so its refusals test the driver | W3 | fixed (environment refusals in a labelled `environment` module) | testbed `crates/drivers/multipaxos` tiers in Testbeds CI |
| 37 | Rust and TS driver contracts differ (sync/async aside: init, teardown, refusal) | W3 | fixed | `crates/spock/tests/types_cmd.rs::generates_a_typescript_driver_on_request`; testbed `ts/test/replay.test.ts` |
| 38 | "All specs compile" isn't pinned by a test; TS `dispatch` didn't compile for one-action models | W3 | fixed | `.github/workflows/codegen.yml` (`redteam/codegen/compile_corpus.py`) |
| 39 | The packed seen set had panicking accessors (`SeenSet::get` on a packed set) | W6 | fixed: typed seen sets behind `Seen`, no panicking accessor (PR 33) | PR 33 tests |
| 40 | The seen set's insert ignored the hash it was given | W6 | fixed (PR 33) | PR 33 tests |
| 41 | `SPOCK_PACK` isn't echoed in the check JSON, so a run can't say which seen set it used | W6 | fixed: check JSON `seen_set` (PR 33) | PR 33 tests |
| 42 | `closed_value` has no budget: a closure can run unbounded | W6 | fixed: capped at 2^20 iterations, a `limit` error (PR 33) | PR 33 tests |
| 43 | `--cover writes` hides where its time goes (no per-search seconds) | W6 | fixed: `coverage.seconds` (PR 33) | PR 33 tests |
| 44 | Guard probes name the outer action, but a trace step is named by the innermost action it tail-calls, so `spock trace` refuses the probe line | W1 | fixed: trace and `cases check` take any name of the tail-call chain (PRs 36, 39) | `crates/spock/tests/check.rs::cases_check_takes_an_input_named_by_the_action_that_tail_calls` |
| 45 | `--cover writes` drops wrong versions past `MAX_PER_ACTION = 200`, and `--cover conditions` searches only N+1 rows past 6 conditions, both silently | P2 | fixed: `coverage.truncated` and a text note say what each cap left out | writes: `coverage.truncated`; the conditions test left with the family (branch `exp/conditions`) |
| 46 | `spock cases check` read case files untyped: version 99, missing or empty inputs, unknown keys, another model or spec, and a manifest of version 99 all passed (exit 0); errors printed Rust `Debug` | P2 (Specular) | fixed: typed case and manifest with unknown keys refused, version 1 required, model and spec must match the manifest, readable errors, exit 150 | `crates/spock/tests/check.rs::cases_check_refuses_a_case_file_it_cannot_trust` |
| 47 | `--cover guards` gives no goal to the requires of an action `next` reaches only through a tail call, and says nothing: every PlusCal port whose `next` binds a `process` action had 0 guards (Dijkstra mutex: 0 of 13; 70 such actions in 32 corpus specs) | testgen fuzz | fixed: goals for every action `next` reaches through calls on `self` (the calls that name a step), met through any caller; a call on a state the caller made stays the caller's step | `crates/spock/tests/check.rs::cover_guards_gives_goals_to_the_requires_of_actions_reached_by_tail_calls`; `redteam/testgen/graph_fuzz.py` (trunk fails 60 of 200 seeds) |
| 48 | `--cover conditions` and `--cover writes` have the same gap as 47: no rows or wrong writes for a tail-called action | testgen fuzz | open for writes; conditions left the trunk (branch `exp/conditions`) | |
| 49 | RFD0016 said the domains `next` calls an action on get goals as requires do; no code built them | testgen fuzz | fixed (docs): RFD0016 says they get none | |
| 50 | Under state constraints a goal is looked for only at expanded states, while an invariant is also checked at a state the constraints exclude, so a goal met only there is `unreachable_within_constraints` while `!goal` as an invariant fails | testgen fuzz | documented in RFD0016 (kept: constraints only prune goals) | `graph_fuzz.py` trap check |
| 51 | A run with `SPOCK_PACK=0` was answered by a packed run's cached report, so `check --json` said `"seen_set": "packed"` where `--no-cache` says `plain`: the cache key left out the one switch that changes the report (RFD0002 says stdout never differs) | cache fuzz | fixed: the key has `packing` (`spock_engine::seen::packing_allowed`, which the search reads too) | `crates/spock/tests/check.rs::a_run_without_packing_is_not_answered_by_a_packed_runs_report`, `redteam/engine/cache_fuzz.py` |
| 52 | Guard goal ids change with spacing, comments and inner parentheses in a `require` (issue #71) | rewrite fuzz | fixed: ids digest the condition's syntax tree; `rewrite.py` R10 now edits layout inside conditions too (trunk fails 59 of 120 R10 seeds) | `crates/spock/src/cases.rs::an_id_ignores_comments_and_redundant_parentheses`, `the_id_format_is_pinned` |
