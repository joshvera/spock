# Spock Kotlin / JVM / Maven Plugins

Publishable Maven packages under `dev.leostera.spock` for [`spock trace`](https://github.com/leostera/spock) conformance checking:

- [`spock-trace/`](spock-trace/) (`dev.leostera.spock:spock-trace:0.15.0`) — Shared Kotlin/JVM core: thread-safe `Trace` & `SpockRecorder`, strict coverage defaults, rich multi-line failure diagnostics, and zero-annotation SLF4J, OpenTelemetry, and Kotlin Coroutines hooks.
- [`spock-junit5/`](spock-junit5/) (`dev.leostera.spock:spock-junit5:0.15.0`) — Thin JUnit 5 Extension adapter (`@SpockSpec`, `SpockExtension`, suite-level `CoverageTracker`).
- [`examples/stock_ledger/`](examples/stock_ledger/) — Standalone runnable Gradle project with both passing and intentionally failing examples.

## Local Verification

```sh
(cd spock-trace && gradle test build)
(cd spock-junit5 && gradle test build)
(cd examples/stock_ledger && gradle test)
(cd examples/stock_ledger && ! SPOCK_FAILING_EXAMPLES=1 gradle test)
```
