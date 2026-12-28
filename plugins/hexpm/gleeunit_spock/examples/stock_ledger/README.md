# Gleam Stock Ledger Example

Checks a Gleam `ledger` module against `spec/stock_ledger.spock` using `use <- spock.expect(...)` on both Erlang and JavaScript targets.

## Run

```sh
# Passing suite
gleam test --target erlang
gleam test --target javascript

# Intentionally failing demo showing Spock diagnostics
gleam run -m failing_demo --target erlang
gleam run -m failing_demo --target javascript
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
