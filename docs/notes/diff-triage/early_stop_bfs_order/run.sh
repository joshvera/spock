#!/usr/bin/env bash
# Demonstrates the ±1 early-stopping BFS count delta (TLC=7 vs Spock=8, both depth 3)
# and verifies exact parity when UniqueRefs=TRUE (exhaustive check).
# Usage: ./run.sh [path-to-spock]
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
SPOCK="${1:-${SPOCK_BIN:-$(command -v spock || echo "$HOME/.cache/spock/spock-34fbc7c0")}}"
JAVA="${JAVA_BIN:-/opt/homebrew/opt/openjdk/bin/java}"
TLC_JAR="${TLC_JAR:-$HOME/.cache/spock/tlc-deps/tools/tla2tools.jar}"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cp "$DIR/EarlyStopOrder.tla" "$DIR/EarlyStopOrder.cfg" "$TMP/"

echo "=== Early-stopping violation (UniqueRefs = FALSE) ==="
set +e
(cd "$TMP" && "$JAVA" -XX:+UseParallelGC -cp "$TLC_JAR" tlc2.TLC -workers 1 -cleanup \
  -metadir "$TMP/m1" -config "$TMP/EarlyStopOrder.cfg" "$TMP/EarlyStopOrder.tla") \
  | grep -E "Error:|State |states generated"
set -e
"$SPOCK" migrate "$DIR/EarlyStopOrder.tla" "$DIR/EarlyStopOrder.cfg" -o "$TMP/viol.spock" 2>/dev/null
set +e
"$SPOCK" check --exact --workers 1 --no-config --no-cache "$TMP/viol.spock" | grep -E "error:|a shortest|distinct states"
set -e

echo ""
echo "=== Exhaustive ok (UniqueRefs = TRUE) ==="
sed 's/UniqueRefs = FALSE/UniqueRefs = TRUE/' "$DIR/EarlyStopOrder.cfg" > "$TMP/ok.cfg"
echo "CHECK_DEADLOCK FALSE" >> "$TMP/ok.cfg"
(cd "$TMP" && "$JAVA" -XX:+UseParallelGC -cp "$TLC_JAR" tlc2.TLC -workers 1 -cleanup \
  -metadir "$TMP/m2" -config "$TMP/ok.cfg" "$TMP/EarlyStopOrder.tla") \
  | grep -E "states generated|No error"
"$SPOCK" migrate "$DIR/EarlyStopOrder.tla" "$TMP/ok.cfg" -o "$TMP/ok.spock" 2>/dev/null
"$SPOCK" check --exact --workers 1 --no-config --no-cache "$TMP/ok.spock" | grep -E "distinct states|passed"
