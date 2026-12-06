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
| 8 | Inserting a require renumbers every later guard pin | P2 | open | |
| 9 | A cut search gives a stronger guard witness than the full search (family-wide fallback) | P2 | open | |
| 10 | Codegen emits Rust that doesn't compile on name collisions, exit 0 | W3 | fixed | `crates/spock/tests/types_cmd.rs::rust_refuses_names_that_collide`, `::rust_driver_names_avoid_its_own_code` |
| 11 | A driver refusal and a harness error are the same value | W3 | fixed (`Applied` + `DriverError`) | `crates/spock/tests/types_cmd.rs::generates_a_rust_driver_with_a_method_per_step_action`; testbed `crates/harness/tests/contract.rs::a_driver_error_aborts_the_run` |
| 12 | The testbed harness reads only `coverage.unreachable`, so budget-missed goals pass | P0 | fixed (testbed) | testbed `harness::goal_status_tests` |
| 13 | `--cover conditions --pin` writes no rows, silently | P2 | open | |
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
| 26 | `SeenSet` has accessors that panic depending on the model's types | W6 | open | |
| 27 | RFD0004's packing cost hides the worst case (PaxosCommit +10-15%) | W6 | open | |
| 28 | `--cover writes` takes 84 s vs 1.2 s plain on Multi-Paxos `small` | W6 | open | |
| 29 | Mutant edits stay in the tree when a run is killed | W4 | open | |
| 30 | Evidence fitted to features (co-designed mutants, no random-walk baseline) | W4 | open | |
| 31 | `trace --goal` prints an inverted message; exit 16 has three meanings | W1 | fixed: `--goal` removed, 16 means a coverage gate failed | `crates/spock/tests/trace_logs.rs::trace_has_no_goal_or_stats_flag` |
| 32 | The closure is implemented three times; batch and session disagree | W1 | fixed: one closure (`Check::close`), `Session::finish` | `crates/spock_engine/tests/trace_final_closure.rs::every_way_of_checking_gives_the_reference_semantics_answer` |
| 33 | A mapper bug exits 14 as a divergence | W1 | fixed: `mapping_error`, exit 17 | `crates/spock/tests/golden/trace/mapping_error.json` (`trace_golden`) |
| 34 | RFD0016, RFD0008, RFD0018 disagree with the code | P7 | open | |
| 35 | Strict mode treats only `Matches` as enabled, so a refused input whose step breaks an invariant passes | W3 | fixed (testbed harness) | testbed `crates/harness/tests/contract.rs::strict_fails_a_refusal_whose_step_breaks_an_invariant` |
| 36 | The Multi-Paxos driver re-checks spec guards, so its refusals test the driver | W3 | fixed (environment refusals in a labelled `environment` module) | testbed `crates/drivers/multipaxos` tiers in Testbeds CI |
| 37 | Rust and TS driver contracts differ (sync/async aside: init, teardown, refusal) | W3 | fixed | `crates/spock/tests/types_cmd.rs::generates_a_typescript_driver_on_request`; testbed `ts/test/replay.test.ts` |
| 38 | "All specs compile" isn't pinned by a test; TS `dispatch` didn't compile for one-action models | W3 | fixed | `.github/workflows/codegen.yml` (`redteam/codegen/compile_corpus.py`) |
