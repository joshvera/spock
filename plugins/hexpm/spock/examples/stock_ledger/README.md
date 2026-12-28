# Erlang Stock Ledger Example

Checks a pure Erlang `ledger` module against `spec/stock_ledger.spock` using `?SPOCK/3,4`.

## Run

```sh
rebar3 eunit                                        # passing suite
rebar3 as failing eunit --module=failing_examples   # intentionally failing tests
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
