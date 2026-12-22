# Elixir Stock Ledger Example

Demonstrates checking both a pure Elixir module (`StockLedger.Ledger`) and a `GenServer` (`StockLedger.LedgerServer`) against `spec/stock_ledger.spock` with zero Spock dependency in production code.

## Run

```sh
mix deps.get
mix test                         # passing suite (async: true)
mix test --only failing_example  # intentionally failing tests showing Spock diagnostics
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
