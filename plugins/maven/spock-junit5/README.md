# spock-junit5 (Kotlin / JVM / Maven)

Thin JUnit 5 Extension adapter (`dev.leostera.spock:spock-junit5:0.15.0`) on top of [`spock-trace`](../spock-trace/) for [`spock trace`](https://github.com/leostera/spock) conformance checking.

- **One-annotation JUnit 5 tests**: `@SpockSpec("spec/stock_ledger.spock", model = "conserved")` injects a per-test `SpockRecorder` (or `org.slf4j.Logger` / `Trace`) and verifies conformance automatically after each test.
- **Parallel-safe & non-masking**: stores each test's recorder in JUnit 5's `ExtensionContext.Store` (`ExecutionMode.CONCURRENT`-safe) and skips conformance checks when the test body already threw an exception.
- **Strict coverage defaults**: enforces `requireAllActions = true`, `requireAllFields = true`, and `maxStutters = 0` automatically (opt out with `partial = true` or `fields = false`).

## Install (Gradle Kotlin DSL)

```kotlin
dependencies {
    testImplementation("dev.leostera.spock:spock-junit5:0.15.0")
}
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `SpockOptions(spockBin = ...)`.

## Usage

### 1. Declarative `@SpockSpec` with SLF4J (zero Spock import in prod code)

```kotlin
import dev.leostera.spock.junit5.SpockRecorder
import dev.leostera.spock.junit5.SpockSpec
import org.junit.jupiter.api.Test

class StockLedgerTest {
    @Test
    @SpockSpec("spec/stock_ledger.spock", model = "conserved")
    fun reserveAndCancelConform(spock: SpockRecorder) {
        val ledger = StockLedger(2, spock.logger())
        ledger.reserve()
        ledger.cancel()
    }
}
```

You can also inject `org.slf4j.Logger` directly as a test parameter (`fun test(log: Logger)`).

### 2. Opt-outs & programmatic `@RegisterExtension`

```kotlin
// Partial scenario opt-out
@Test
@SpockSpec("spec/stock_ledger.spock", model = "conserved", partial = true)
fun partialScenario(spock: SpockRecorder) { ... }

// Action-only mode (emits `{}` states, disables requireAllFields)
@Test
@SpockSpec("spec/stock_ledger.spock", model = "conserved", fields = false)
fun actionOnly(spock: SpockRecorder) { ... }

// Pre-seeded initial state or suite-wide coverage via @RegisterExtension
@JvmField
@RegisterExtension
val spock = SpockExtension(
    spec = "spec/stock_ledger.spock",
    model = "conserved",
    init = mapOf("free" to 2, "held" to 0),
)
```

## Example

See [`../examples/stock_ledger`](../examples/stock_ledger/) for a standalone runnable project with both passing and intentionally failing tests:

```sh
cd ../examples/stock_ledger
gradle test
SPOCK_FAILING_EXAMPLES=1 gradle test
```
