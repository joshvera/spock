# spock-trace (Kotlin / JVM / Maven)

Shared Kotlin/JVM core (`dev.leostera.spock:spock-trace:0.15.0`) for [`spock trace`](https://github.com/leostera/spock) conformance checking.

- **Zero-annotation production code**: captures structured events via standard SLF4J (`org.slf4j.Logger`), OpenTelemetry (`SpockSpanProcessor`), Kotlin Coroutines (`SpockRecorderElement` / `withSpockRecorder`), or domain event listeners (`onEvent` / `withLock`).
- **Auto-sanitizing & immutable**: snapshots states immediately to JSON (supports `Map`, Kotlin `data class`, Java `record`, `Enum`, `Instant`, `Duration`, `Atomic*`), safely drops non-JSON values from logging/tracing hooks, and is safe across threads and coroutines.
- **Strict coverage by default**: `SpockRecorder`, `spockTrace`, and `SpockTrace.assertConforms` enforce `requireAllActions = true`, `requireAllFields = true`, and `maxStutters = 0` (opt out via `partial = true`, `fields = false`, or `init = state`).
- **Rich multi-line failure reports**: prints `why:` field diffs, aligned `trace:` steps with failure markers, and coverage `hint:` suggestions.

## Install (Gradle Kotlin DSL)

```kotlin
dependencies {
    testImplementation("dev.leostera.spock:spock-trace:0.15.0")
}
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `SpockOptions(spockBin = ...)`.

## Usage

### 1. SLF4J structured logging (zero Spock import in prod code)

```kotlin
spockTrace("spec/stock_ledger.spock", model = "conserved") { rec ->
    val ledger = StockLedger(2, rec.logger())
    ledger.reserve()
    ledger.cancel()
}
```

### 2. OpenTelemetry `SpanProcessor` (optional dependency)

```kotlin
spockTrace("spec/stock_ledger.spock", model = "conserved") { rec ->
    val provider = SdkTracerProvider.builder()
        .addSpanProcessor(rec.spanProcessor())
        .build()
    // Drive code instrumented with OpenTelemetry Tracer...
}
```

### 3. Kotlin Coroutines propagation (optional dependency)

```kotlin
val rec = SpockRecorder("spec/stock_ledger.spock", SpockOptions(model = "conserved"))
withSpockRecorder(rec) {
    // Active across Dispatchers.Default / Dispatchers.IO hops and isolated per parallel test
    currentSpockRecorder()?.step("reserve", Snapshot(free = 1, held = 1))
}
rec.verify()
```

### 4. Explicit state machines & event publishers (Resilience4j, Ktor, Ratis)

```kotlin
spockTrace("spec/circuit_breaker.spock", model = "lifecycle", init = CbState(CLOSED, 0)) { rec ->
    cb.eventPublisher.onStateTransition { ev ->
        rec.withLock { step("trip_open", CbState(ev.stateTransition.toState, rejected)) }
    }
}
```

## Example

See [`../examples/stock_ledger`](../examples/stock_ledger/) for a standalone runnable project with both passing and intentionally failing tests.
