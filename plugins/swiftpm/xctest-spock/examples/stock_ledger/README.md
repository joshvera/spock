# Swift Stock Ledger Example

Checks a Swift `StockLedger` (using only `apple/swift-log`, zero Spock import in production code) against `spec/stock_ledger.spock`.

## Run

```sh
# Passing suite
swift test --enable-xctest --disable-swift-testing

# Intentionally failing examples showing Spock diagnostics (divergence, invariant, coverage)
SPOCK_FAILING_EXAMPLES=1 swift test --enable-xctest --disable-swift-testing --filter FailingExamplesTests
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
