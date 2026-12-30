#!/usr/bin/env bash
# Reproduces the spock_migrate parameter-narrowing bug from microsoft/duroxide DurableHandles.tla.
# Usage: ./run.sh [path-to-spock]
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
SPOCK="${1:-${SPOCK_BIN:-$(command -v spock || echo "$HOME/.cache/spock/spock-34fbc7c0")}}"
JAVA="${JAVA_BIN:-/opt/homebrew/opt/openjdk/bin/java}"
TLC_JAR="${TLC_JAR:-$HOME/.cache/spock/tlc-deps/tools/tla2tools.jar}"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cp "$DIR/DurableHandlesMin.tla" "$DIR/DurableHandlesMin.cfg" "$TMP/"

echo "=== 1. TLC ==="
set +e
(cd "$TMP" && "$JAVA" -XX:+UseParallelGC -cp "$TLC_JAR" tlc2.TLC -workers 1 -cleanup \
  -metadir "$TMP/meta" -config "$TMP/DurableHandlesMin.cfg" "$TMP/DurableHandlesMin.tla") \
  | grep -E "Error:|states generated|Finished"
TLC_RC=${PIPESTATUS[0]}
set -e
echo "TLC exit code: $TLC_RC (expected 12: Invariant Inv violated)"

echo ""
echo "=== 2. Spock migrate + check --exact ==="
"$SPOCK" migrate "$DIR/DurableHandlesMin.tla" "$DIR/DurableHandlesMin.cfg" -o "$TMP/out.spock"
echo "--- emitted reply_msg signature ---"
grep -n -A 2 "^fn reply_msg" "$TMP/out.spock" || true
set +e
"$SPOCK" check --exact --workers 1 --no-config --no-cache "$TMP/out.spock"
SPOCK_RC=$?
set -e
echo "Spock check exit code: $SPOCK_RC (bug: 150 choose-empty runtime error; fixed: 1 invariant State::inv violated)"
