# Kotlin Stock Ledger Example

Standalone Gradle project verifying a production Kotlin `StockLedger` (using only standard SLF4J — zero Spock import in production code) against `spec/stock_ledger.spock`.

## Run

```sh
# Passing suite (strict coverage defaults + opt-outs)
gradle test

# Intentionally failing examples (divergence, lost_unit invariant violation, strict coverage gate)
SPOCK_FAILING_EXAMPLES=1 gradle test
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
