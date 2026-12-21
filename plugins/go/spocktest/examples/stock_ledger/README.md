# Go Stock Ledger Example

Checks a Go `Ledger` (using only stdlib `*slog.Logger`, zero Spock import in production code) against `spec/stock_ledger.spock`.

## Run

```sh
# Passing suite (with race detector)
go test -race -v ./...

# Intentionally failing examples showing Spock diagnostics
SPOCK_FAILING_EXAMPLES=1 go test -v -run TestFailing ./...
```

Set `SPOCK_BIN=/path/to/spock` if `spock` is not on `PATH`.
