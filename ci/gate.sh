#!/usr/bin/env bash
# The quick check before merging into `test-generation` (see MERGING.md). About 2 to 3
# minutes warm after a small change; the first run in a fresh checkout compiles everything
# (5 to 7 minutes on 4 cores).
#
#     ci/gate.sh [--testbed DIR] [--no-testbed]
#
# Steps 2 and 3 build with flint (github.com/Ataraxy-Labs/flint, an LLVM-free codegen
# backend with a shared crate store) when it is on PATH: about 3x faster from a cold
# target on 4 cores, same answers. SPOCK_FLINT=0 builds them with cargo. Clippy always
# runs on cargo, so its lints stay those of the pinned toolchain. CI doesn't install
# flint: rust-cache keeps its dependencies warm, where flint gained nothing.
#
# 0. Nothing to do if the branch changes nothing under crates/, specs/, examples/, Cargo.*
#    (local runs only: CI always runs the whole gate).
# 1. clippy -D warnings, without spock_smt and spock_gpu (the fork doesn't change them).
#    Clean on Rust 1.97 (CI pins it); a newer clippy may add lints.
# 2. Workspace tests without spock_smt, spock_gpu and the `spock` tests that need z3 (two of
#    the suite in `check_suite.rs`, and upstream's suite and proof-progress tests that run `spock prove`):
#    nothing here needs a solver, a GPU or a baseline (ci/known-failures*.txt list what
#    those fail on a machine without them; CI's workspace-tests job runs them).
# 3. An optimized `spock` with the `gate` profile: release's optimizations without LTO and
#    with incremental builds, seconds to rebuild where release takes about 2 minutes.
# 4. Same answers with packed seen sets off, in every --cover mode, on Paxos and
#    sensor_trace (a few seconds). CI adds Multi-Paxos and the 1 vs 4 workers diff.
# 5. The conformance testbed's quick tests against that build, if a checkout is found
#    (--testbed DIR, $TESTBED, or ../conformance-testbed): its ci/gate.sh, about 45 s.
#
# Not here (CI on every push, or its nightly long jobs): solver and GPU tests, verdicts
# against b8f68b3 on the bench models, the oracle, the mutant tables.
set -euo pipefail
cd "$(dirname "$0")/.."

testbed="${TESTBED:-}"
run_testbed=1
while [ $# -gt 0 ]; do
  case "$1" in
    --testbed) testbed="$2"; shift 2 ;;
    --no-testbed) run_testbed=0; shift ;;
    *) echo "usage: ci/gate.sh [--testbed DIR] [--no-testbed]" >&2; exit 2 ;;
  esac
done
[ -n "$testbed" ] || testbed=../conformance-testbed

start=$(date +%s)

# A branch that changes no code (docs, CI, redteam scripts) needs no build or tests.
base=$(git merge-base HEAD origin/test-generation 2>/dev/null || true)
# Not in CI: a push to the trunk itself has no diff against it, and must still run.
if [ -z "${CI:-}" ] && [ -n "$base" ] && git diff --quiet "$base" -- crates Cargo.toml Cargo.lock specs examples \
  && git diff --quiet HEAD -- crates Cargo.toml Cargo.lock specs examples; then
  echo "no changes under crates/, specs/, examples/ or Cargo.* since test-generation: nothing to gate"
  exit 0
fi
step() { printf '\n== %s (%ss)\n' "$1" "$(( $(date +%s) - start ))"; }

build=cargo
if [ "${SPOCK_FLINT:-1}" != 0 ] && command -v flint >/dev/null 2>&1; then
  build=flint
fi
echo "building tests and the gate binary with $build"

step "clippy"
cargo clippy --workspace --exclude spock_smt --exclude spock_gpu --all-targets --locked -- -D warnings

# The tests and the optimized build + testbed run side by side: the tests are mostly
# compiling and linking test binaries, the other half mostly runs spock.
step "tests (no solver, no GPU), in the background"
tests_log=$(mktemp)
$build test --workspace --exclude spock_smt --exclude spock_gpu --locked -- \
  --skip check_auto_proves_unbounded_models_alongside_finite_models \
  --skip check_rejects_unchecked_abstract_ok_and_cti_as_violation \
  --skip bare_spock_is_check_with_the_same_arguments \
  --skip symbolic_options_apply_to_each_discovered_model \
  --skip migration_project_formats_and_proves_the_named_safe_model \
  --skip reachable_cti_diagnostics_do_not_deny_the_separate_triage_witness \
  --skip entry_files_outside_cwd_and_explicit_source_roots_do_not_change_import_resolution \
  --skip one_project_uses_the_same_language_and_source_graph_in_check_prove_fmt_types_and_generate \
  --skip an_actual_terminal_draws_progress_and_clears_it_before_the_final_report \
  --skip redirected_progress_is_plain_and_quiet_and_json_modes_are_silent \
  --skip actual_reports_survive_grading_and_expected_counterexamples_are_visible \
  --skip missing_named_sources_do_not_prevent_other_selected_cases \
  --skip no_obligations_unchecked_and_ctis_do_not_become_complete_proofs \
  --skip overlap_filter_exact_selection_and_library_errors_are_shared \
  --skip unexpected_success_is_a_failure_without_an_invented_counterexample \
  > "$tests_log" 2>&1 &
tests_pid=$!
trap 'kill $tests_pid 2>/dev/null || true' EXIT

step "optimized build (profile gate: incremental, no LTO; seconds after a small change)"
$build build --profile gate --locked -p spock-cli
spock="$PWD/target/gate/spock"

step "same answers with SPOCK_PACK=0, every --cover mode"
extra="examples/sensor_trace.spock:hidden_samples"
if [ -d "$testbed/specs" ]; then
  extra="$extra $testbed/specs/paxos/paxos.spock:three_acceptors"
fi
# shellcheck disable=SC2086
python3 redteam/perf/verdict_diff.py "$spock" "$spock" --root . --no-bench --workers 4 \
  --baseline-env SPOCK_PACK=0 --cover guards --extra $extra | tail -1
# shellcheck disable=SC2086
python3 redteam/perf/verdict_diff.py "$spock" "$spock" --root . --no-bench --workers 4 \
  --baseline-env SPOCK_PACK=0 --cover writes --extra $extra | tail -1

if [ "$run_testbed" = 1 ]; then
  if [ -x "$testbed/ci/gate.sh" ]; then
    step "conformance testbed quick tests ($testbed)"
    SPOCK_BIN="$spock" "$testbed/ci/gate.sh"
  else
    echo "no testbed at $testbed with ci/gate.sh: skipped (pass --testbed DIR)" >&2
  fi
fi

step "waiting for the tests"
if ! wait "$tests_pid"; then
  grep -E "^test .* FAILED|^error|panicked" -A12 "$tests_log" | head -80
  echo "tests failed: full log in $tests_log" >&2
  exit 1
fi
grep -E "^test result:" "$tests_log" | awk '{p+=$4; f+=$6} END {print p" passed, "f" failed"}'
rm -f "$tests_log"

step "gate passed"
