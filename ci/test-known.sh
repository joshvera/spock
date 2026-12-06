#!/usr/bin/env bash
# `cargo test --workspace --no-fail-fast`, failing only on failures not listed in
# ci/known-failures.txt (tests that need z3, cvc5 or CUDA). Every other failure, and any
# build error, fails it. So does a listed test that passes, so the list only shrinks:
# remove it in the same commit. --allow-passing turns that off, for a machine with the
# solvers (the Mac), where most listed tests pass.
#
#     ci/test-known.sh [--allow-passing] [OUT_DIR]   # OUT_DIR keeps tests.raw, failures.txt, ...
set -uo pipefail
allow_passing=0
if [ "${1:-}" = --allow-passing ]; then allow_passing=1; shift; fi
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$(mktemp -d)}"
mkdir -p "$out"
known="$here/known-failures.txt"

cargo test --workspace --locked --no-fail-fast > "$out/tests.raw" 2>&1
rc=$?
awk '/^ *Running/{p=$NF; gsub(/[()]/,"",p); n=split(p,a,"/"); b=a[n]; sub(/-[0-9a-f]+$/,"",b)}
     /^test .* FAILED$/{print b"::"$2}' "$out/tests.raw" | sort -u > "$out/failures.txt"
grep -v '^#' "$known" | grep . | sort -u > "$out/known.txt"
comm -23 "$out/failures.txt" "$out/known.txt" > "$out/new-failures.txt"
comm -13 "$out/failures.txt" "$out/known.txt" > "$out/known-passing.txt"

grep -E '^test result:' "$out/tests.raw" | awk '{p+=$4; f+=$6; i+=$8} END {print p" passed, "f" failed, "i" ignored"}'
echo "$(wc -l < "$out/failures.txt" | tr -d ' ') failing: $(wc -l < "$out/new-failures.txt" | tr -d ' ') not in ci/known-failures.txt, $(wc -l < "$out/known-passing.txt" | tr -d ' ') listed ones passed"

status=0
if [ $rc != 0 ] && ! [ -s "$out/failures.txt" ]; then
  echo "cargo test failed (exit $rc) with no failing test: a build error?"
  grep -E '^error' -A8 "$out/tests.raw" | head -60
  status=1
fi
if grep -qE '^error: test failed, to rerun pass' "$out/tests.raw" && grep -qE '^error\[E[0-9]+\]|^error: could not compile' "$out/tests.raw"; then
  echo "a test target failed to build:"
  grep -E '^error' -A8 "$out/tests.raw" | head -60
  status=1
fi
if [ -s "$out/new-failures.txt" ]; then
  echo "new failures:"
  sed 's/^/  /' "$out/new-failures.txt"
  for t in $(sed 's/.*:://' "$out/new-failures.txt"); do
    grep -A15 -- "---- .*$t stdout ----" "$out/tests.raw" | head -20
  done
  status=1
fi
if [ -s "$out/known-passing.txt" ] && [ $allow_passing = 0 ]; then
  echo "listed in ci/known-failures.txt but passed (remove them from the list):"
  sed 's/^/  /' "$out/known-passing.txt"
  status=1
fi
exit $status
