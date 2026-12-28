# Python Stock Ledger Example (`pytest-spock`)

Checks a pure-Python `StockLedger` (using only stdlib `logging`, zero Spock import in production code) against `spec/stock_ledger.spock`.

## Run

```sh
# Passing suite (strict coverage enforced by default)
uv run pytest -v

# Intentionally failing examples showing Spock diagnostics (divergence, invariant, coverage)
SPOCK_FAILING_EXAMPLES=1 uv run pytest -v tests/test_failing_examples.py
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
