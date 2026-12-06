#!/usr/bin/env bash
# The quick check before merging into `test-generation` (see MERGING.md). About 3 minutes
# warm on a laptop, 5 to 7 cold in the cloud.
#
#     ci/gate.sh [--testbed DIR] [--no-testbed]
#
# 1. clippy -D warnings, without spock_smt and spock_gpu (the fork doesn't change them).
#    Clean on Rust 1.97 (CI pins it); a newer clippy may add lints.
# 2. Workspace tests without spock_smt, spock_gpu and the two `spock test` tests that need
#    z3: nothing here needs a solver, a GPU or a baseline (ci/known-failures.txt lists what
#    those fail on a machine without them; ci/nightly.sh runs them).
# 3. Release build of `spock`.
# 4. Same answers with packed seen sets off, in every --cover mode, on small models (~30 s;
#    writes skips Multi-Paxos small, which takes minutes).
# 5. The conformance testbed's quick tests against that build, if a checkout is found
#    (--testbed DIR, $TESTBED, or ../conformance-testbed): its ci/gate.sh.
#
# Not here, nightly on the Mac instead (ci/nightly.sh): solver and GPU tests, the oracle
# against TLC, verdicts against the fork's main on the 14 bench models, the mutant tables.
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
step() { printf '\n== %s (%ss)\n' "$1" "$(( $(date +%s) - start ))"; }

step "clippy"
cargo clippy --workspace --exclude spock_smt --exclude spock_gpu --all-targets --locked -- -D warnings

step "tests (no solver, no GPU)"
cargo test --workspace --exclude spock_smt --exclude spock_gpu --locked -- \
  --skip spock_test_auto_proves_unbounded_models_alongside_finite_models \
  --skip spock_test_rejects_unchecked_abstract_ok_and_cti_as_violation

step "release build"
cargo build --release --locked -p spock-cli
spock="$PWD/target/release/spock"

step "same answers with SPOCK_PACK=0, every --cover mode"
extra="examples/sensor_trace.spock:hidden_samples"
if [ -d "$testbed/specs" ]; then
  extra="$extra $testbed/specs/paxos/paxos.spock:three_acceptors"
  extra="$extra $testbed/specs/multipaxos/multipaxos.spock:small"
fi
# shellcheck disable=SC2086
python3 redteam/perf/verdict_diff.py "$spock" "$spock" --root . --no-bench --workers 4 \
  --baseline-env SPOCK_PACK=0 --cover actions,guards,conditions --extra $extra | tail -1
# writes without Multi-Paxos small, which takes minutes there (CI's nightly run covers it).
# shellcheck disable=SC2086
python3 redteam/perf/verdict_diff.py "$spock" "$spock" --root . --no-bench --workers 4 \
  --baseline-env SPOCK_PACK=0 --cover writes --extra ${extra% *multipaxos*} | tail -1

if [ "$run_testbed" = 1 ]; then
  if [ -x "$testbed/ci/gate.sh" ]; then
    step "conformance testbed quick tests ($testbed)"
    SPOCK_BIN="$spock" "$testbed/ci/gate.sh"
  else
    echo "no testbed at $testbed with ci/gate.sh: skipped (pass --testbed DIR)" >&2
  fi
fi

step "gate passed"
