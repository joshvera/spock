# Ruby Stock Ledger Example (`minitest-spock`)

Checks a production Ruby `StockLedger` (using only stdlib `::Logger`, zero Spock import in production code) against `spec/stock_ledger.spock`.

## Run

From this directory (`minitest-spock/examples/stock_ledger`):

```sh
# Passing suite
ruby -I../../../spock-trace/lib -I../../lib test/stock_ledger_test.rb

# Intentionally failing examples showing Spock's why/trace/coverage diagnostics
SPOCK_FAILING_EXAMPLES=1 ruby -I../../../spock-trace/lib -I../../lib test/failing_examples_test.rb
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
