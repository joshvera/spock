#!/usr/bin/env bash
# The long checks, run locally (see MERGING.md): the same set as CI's nightly `long` jobs,
# plus the TLC oracle and the solver tests, for Josh's Mac or any big machine. Works in its own clones under $NIGHTLY_HOME, never in a
# thread's checkout, and keeps going after a failed step so one night reports them all.
#
#     ci/nightly.sh            # what launchd runs (ci/nightly.plist)
#     NIGHTLY_ONLY="tests oracle" ci/nightly.sh   # a subset, by step name
#
# Steps: build (trunk and the fork's main), tests (whole workspace; failures outside
# ci/known-failures.txt fail the step), clippy (whole workspace), verdicts (same answers as
# b8f68b3 (pre-perf) on the 14 bench models and the testbeds' models; every --cover mode with packed
# seen sets off), oracle (spock_oracle --baseline b8f68b3 on all pairs, and against TLC when
# its deps are in ~/.cache/spock/tlc-deps), testbed (conformance-testbed: every test,
# slow ones included, and the Paxos and Multi-Paxos mutant tables), raft (raft-vote-testbed
# tests and mutant table). Mutant tables must equal .github/testbeds/*.expected.
#
# No QuePaxa: Josh, Dec 6: don't build it until its storage and speed improve a lot.
#
# Output: $NIGHTLY_HOME/logs/<date>/{summary.md,<step>.log}; logs/latest -> that night.
# Exit 1 if any step failed.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

NIGHTLY_HOME="${NIGHTLY_HOME:-$HOME/github/nightly}"
TRUNK="${TRUNK:-test-generation}"
TESTBED_REF="${TESTBED_REF:-main}"
# The verdict baseline: b8f68b3, the trunk before the perf work (the fork's main already
# has compiled set folds and packed seen sets, so it can't catch a change they made).
BASELINE="${BASELINE:-b8f68b359413164983c49b827f05b132a0475509}"
# The testbed as the baseline reads it (before RFD0018/0019), as testbeds.yml's
# TESTBED_BASELINE_REF.
TESTBED_BASELINE="${TESTBED_BASELINE:-34f1f12e829a02301b44576d90346bf07f320ec7}"
ONLY="${NIGHTLY_ONLY:-}"
export CARGO_TERM_COLOR=never

day=$(date +%Y-%m-%d)
logs="$NIGHTLY_HOME/logs/$day"
mkdir -p "$logs"
ln -sfn "$logs" "$NIGHTLY_HOME/logs/latest"
summary="$logs/summary.md"

lock="$NIGHTLY_HOME/.lock"
if ! mkdir "$lock" 2>/dev/null; then
  echo "another nightly run holds $lock" >&2
  exit 1
fi
trap 'rmdir "$lock"' EXIT

failed=0
start=$(date +%s)
{
  echo "# Nightly $day"
  echo
  echo "| step | result | minutes |"
  echo "|---|---|---|"
} > "$summary"
notes=""

wanted() { [ -z "$ONLY" ] || case " $ONLY " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

# run NAME FUNCTION: runs it with output to NAME.log and a row in the summary.
run() {
  local name="$1"; shift
  wanted "$name" || return 0
  local t0 rc
  t0=$(date +%s)
  echo "== $name"
  ( set -e; "$@" ) > "$logs/$name.log" 2>&1
  rc=$?
  local mins=$(( ($(date +%s) - t0 + 30) / 60 ))
  if [ $rc = 0 ]; then
    echo "| $name | pass | $mins |" >> "$summary"
  else
    failed=1
    echo "| $name | **FAIL** (exit $rc, see $name.log) | $mins |" >> "$summary"
    notes="$notes\n### $name\n\n\`\`\`\n$(tail -25 "$logs/$name.log")\n\`\`\`\n"
  fi
}

# clone_or_update DIR REPO REF
clone_or_update() {
  if [ ! -d "$1/.git" ]; then
    git clone --quiet "https://github.com/$2" "$1"
  fi
  git -C "$1" fetch --quiet origin "$3"
  git -C "$1" checkout --quiet --detach FETCH_HEAD
  git -C "$1" clean -fdq -e target
  echo "$2 $3 $(git -C "$1" rev-parse --short HEAD)"
}

S="$NIGHTLY_HOME/spock"
M="$NIGHTLY_HOME/spock-baseline"
T="$NIGHTLY_HOME/conformance-testbed"
TO="$NIGHTLY_HOME/conformance-testbed-baseline"
R="$NIGHTLY_HOME/raft-vote-testbed"
X="$NIGHTLY_HOME/tlaplus-Examples"

update() {
  clone_or_update "$S" joshvera/spock "$TRUNK"
  clone_or_update "$M" joshvera/spock "$BASELINE"
  clone_or_update "$T" joshvera/conformance-testbed "$TESTBED_REF"
  clone_or_update "$TO" joshvera/conformance-testbed "$TESTBED_BASELINE"
  clone_or_update "$R" joshvera/raft-vote-testbed "$TESTBED_REF"
}

build() {
  (cd "$S" && cargo build --release --locked -p spock-cli -p spock_oracle)
  (cd "$M" && cargo build --release --locked -p spock-cli)
}

tests() {
  cd "$S"
  # The trunk's own script and list when it has them, else this script's copies.
  # --allow-passing: with z3 and cvc5 installed, most listed solver tests pass here.
  if [ -x ci/test-known.sh ]; then ci/test-known.sh --allow-passing "$logs"; else "$here/test-known.sh" --allow-passing "$logs"; fi
}

clippy() {
  cd "$S" && cargo clippy --workspace --all-targets --locked -- -D warnings
}

verdicts() {
  cd "$S"
  python3 redteam/perf/verdict_diff.py "$M/target/release/spock" target/release/spock \
    --root . --workers 1,4 --newer-than-baseline redteam/perf/newer-than-baseline.txt \
    --baseline-sub "specs/=$M/specs/" "$T/=$TO/" \
    --extra "$T/specs/paxos/paxos.spock:three_acceptors" "$T/specs/multipaxos/multipaxos.spock:small"
  python3 redteam/perf/verdict_diff.py target/release/spock target/release/spock \
    --root . --no-bench --workers 1,4 --baseline-env SPOCK_PACK=0 \
    --cover actions,guards,writes \
    --extra "$T/specs/paxos/paxos.spock:three_acceptors" "$T/specs/multipaxos/multipaxos.spock:small" \
            examples/sensor_trace.spock:hidden_samples
}

oracle() {
  cd "$S"
  # The baseline reads the ports from its own checkout: specs migrated since (RFD0019's
  # `exists`) must keep b8f68b3's answers.
  target/release/spock_oracle --baseline "$M/target/release/spock" --baseline-root "$M"
  if [ -f "$HOME/.cache/spock/tlc-deps/tools/tla2tools.jar" ]; then
    [ -d "$X/.git" ] || git clone --quiet --depth 1 https://github.com/tlaplus/Examples "$X"
    git -C "$X" pull --quiet --ff-only || true
    es=""
    command -v everystate >/dev/null || es="--no-everystate"
    # shellcheck disable=SC2086
    target/release/spock_oracle --examples "$X" --cache-dir "$NIGHTLY_HOME/oracle-cache" $es
  else
    echo "TLC oracle skipped: no ~/.cache/spock/tlc-deps (spock_oracle says how to fetch it)"
  fi
}

# mutants EXPECTED_FILE ARGS...: a mutant table that must equal the checked-in one.
mutants() {
  local expected="$1"; shift
  cargo xtask mutants "$@" | tee "$logs/$(basename "$expected" .expected).mutants.txt"
  diff -u "$expected" <(grep ' mutants caught$' "$logs/$(basename "$expected" .expected).mutants.txt")
}

testbed() {
  cd "$T"
  export SPOCK_BIN="$S/target/release/spock"
  cargo test --locked --workspace
  mutants "$S/.github/testbeds/paxos.expected" paxos
  mutants "$S/.github/testbeds/multipaxos.expected" multipaxos
}

raft() {
  cd "$R"
  export SPOCK_BIN="$S/target/release/spock"
  cargo test --locked
  mutants "$S/.github/testbeds/raft.expected"
}

run update update
run build build
if grep -q '| build | pass' "$summary" || [ -n "$ONLY" ]; then
  run tests tests
  run clippy clippy
  run verdicts verdicts
  run oracle oracle
  run testbed testbed
  run raft raft
fi

{
  echo
  echo "Total $(( ($(date +%s) - start) / 60 )) minutes. Heads:"
  echo
  for d in "$S" "$M" "$T" "$R"; do
    [ -d "$d/.git" ] && echo "- $(basename "$d") $(git -C "$d" log -1 --format='%h %s' 2>/dev/null)"
  done
  [ -n "$notes" ] && printf "\n## Failures\n%b" "$notes"
} >> "$summary"

cat "$summary"
if command -v osascript >/dev/null; then
  if [ $failed = 0 ]; then msg="all steps passed"; else msg="FAILED: see $summary"; fi
  osascript -e "display notification \"$msg\" with title \"spock nightly\"" || true
fi
exit $failed
