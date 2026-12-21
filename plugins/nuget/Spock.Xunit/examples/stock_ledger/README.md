# C# Stock Ledger Example (xUnit)

Checks a C# `StockLedger` (using only standard `Microsoft.Extensions.Logging.ILogger` and `System.Diagnostics.ActivitySource`, zero Spock dependency in production code) against `spec/stock_ledger.spock`.

## Run

```sh
# Passing suite (strict coverage defaults, ILogger, ActivitySource, Partial, Fields=false, InitState)
dotnet test --disable-build-servers

# Intentionally failing examples showing Spock's red multi-line diagnostics
# (divergence, invariant violation on lost_unit, strict coverage failure)
SPOCK_FAILING_EXAMPLES=1 dotnet test --filter "FullyQualifiedName~FailingExamplesTests" --disable-build-servers
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
