# Node / `spock-trace` Stock Ledger Example

Checks a zero-dependency Node `StockLedger` (using only stdlib `node:diagnostics_channel` and `EventEmitter`) against `spec/stock_ledger.spock`.

## Run

```sh
npm install --package-lock=false --no-audit --no-fund

# Passing suite (strict coverage defaults)
npm test

# Intentionally failing examples showing Spock diagnostics (divergence, invariant, coverage)
npm run test:failing
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
