#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

: "${JAVA_HOME:?Set JAVA_HOME to JDK 21 or newer}"
: "${KOTLIN_HOME:?Set KOTLIN_HOME to the unpacked Kotlin compiler}"
: "${JUNIT_CONSOLE_JAR:?Set JUNIT_CONSOLE_JAR to junit-platform-console-standalone-1.10.1.jar}"
: "${GSON_JAR:?Set GSON_JAR to gson-2.13.2.jar}"
export PATH="$JAVA_HOME/bin:$PATH"

# Each invocation gets separate output, including the fault and repair runs.
build=$(mktemp -d "${TMPDIR:-/tmp}/spock-kotlin.XXXXXX")
trap 'rm -rf "$build"' EXIT
test_cp="$KOTLIN_HOME/lib/kotlin-test.jar:$KOTLIN_HOME/lib/kotlin-test-junit5.jar"
"$KOTLIN_HOME/bin/kotlinc" src/main/kotlin/*.kt src/test/kotlin/*.kt \
  -jvm-target 21 -classpath "$test_cp:$JUNIT_CONSOLE_JAR:$GSON_JAR" -d "$build/classes"

if [ "$#" -eq 0 ]; then
  set -- --select-class example.StockLedgerTest
fi
"$JAVA_HOME/bin/java" -jar "$JUNIT_CONSOLE_JAR" execute \
  --class-path "$build/classes:$KOTLIN_HOME/lib/kotlin-stdlib.jar:$test_cp:$GSON_JAR" \
  --fail-if-no-tests --disable-banner --disable-ansi-colors --details tree "$@"
