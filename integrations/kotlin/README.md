# Kotlin: check an observed stock-ledger run

A small JVM recipe, not a published library. `kotlin.test` assertions and annotations run
on JUnit Jupiter. The Kotlin implementation mutates its own stock; each attempt allocates
a fresh ledger and recorder and reads immutable `snapshot()` values after operations.
Gson only encodes/decodes JSON. Spock remains the only spec/trace parser and checker.

## Run

Requires JDK 21+, Kotlin compiler **2.5.0**, JUnit Console **1.10.1**, Gson **2.13.2**,
and the Spock CLI. Download into a private cache (no Gradle or global install needed):

```sh
export CACHE=/absolute/path/to/private/cache
mkdir -p "$CACHE/jars"
curl -fL https://github.com/JetBrains/kotlin/releases/download/v2.5.0/kotlin-compiler-2.5.0.zip -o "$CACHE/kotlin.zip"
unzip -q "$CACHE/kotlin.zip" -d "$CACHE"
curl -fL https://repo.maven.apache.org/maven2/org/junit/platform/junit-platform-console-standalone/1.10.1/junit-platform-console-standalone-1.10.1.jar -o "$CACHE/jars/junit-console.jar"
curl -fL https://repo.maven.apache.org/maven2/com/google/code/gson/gson/2.13.2/gson-2.13.2.jar -o "$CACHE/jars/gson.jar"
```

SHA-256 (verify before use, in the same order):

```text
eed3e0c994d7588d27f74e80c5623a97118006d78ed2c5bb756af97903815a27
b42eaa53d13576d17db5fb8b280722a6ae9e36daf95f4262bc6e96d4cb20725f
dd0ce1b55a3ed2080cb70f9c655850cda86c206862310009dcb5e5c95265a5e0
```

From this directory:

```sh
export JAVA_HOME=/path/to/jdk-21
export KOTLIN_HOME="$CACHE/kotlinc"
export JUNIT_CONSOLE_JAR="$CACHE/jars/junit-console.jar"
export GSON_JAR="$CACHE/jars/gson.jar"
export SPOCK_BIN=/absolute/path/to/spock
./run-tests.sh
# Red control: this ordinary positive test must fail (runner exit 1).
INJECT_DROPPED_CREDIT=1 ./run-tests.sh --select-method example.StockLedgerTest#healthyReserveCancelMatches
# Repair: remove the injected defect; all six tests pass again (exit 0).
./run-tests.sh
```

On a shared trial host, wrap downloads and each runner invocation with its `with-slot`.
Build output lives in a fresh `$TMPDIR` directory and is removed after each invocation.
There are no skipped/missing-binary passes.

## CLI contract

The copied `stock_ledger.spock` is checked with model **conserved**, including for the bug:

```sh
spock trace /absolute/path/to/stock_ledger.spock - --model conserved --json
```

NDJSON goes to stdin: first `{"state":...}`, then
`{"action":"reserve","args":[],"state":...}` and the corresponding `cancel` post-state.
The dropped-credit cancellation produces **14/diverges at line 3**, with 2 of 3 states
matched. Healthy and repaired runs produce **0/matches**, with all 3 states matched.
The tests also distinguish checker errors and missing executables from model rejection.
The helper checks the version-1 report and exit/outcome pair; timeout, malformed JSON,
output limits and process errors fail rather than count as conformance evidence.

**Discovered on the frozen main binary reporting 0.13.0:** `trace` rejects `--no-cache`
(exit 2, no JSON report). Before `trace` it is misparsed as a suite invocation. Trace
itself does not use the suite cache, so the command above intentionally omits that flag.
Other exits remain invariant 12, step property 13, coverage 16 and checker error 150.
`expect` does not turn a bad observation into a pass; `lost_unit` is never substituted
for the correct model. A finite match is not an all-runs, induction or liveness proof.
