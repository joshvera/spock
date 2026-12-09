# Go trace integration

A warehouse ledger and `go test` checks. Each test reads the ledger after the step and asks `spock trace` whether that observation matches `spec/stock_ledger.spock`. The module does not check the model itself, and it does not publish a package.

A match is one finite run. It is not proof that every run conforms, and it is not a liveness proof.

`spock trace` does not accept `--no-cache` and does not use the suite cache. The tests run:

```text
spock trace SPEC - --model NAME --json
```

## Run

From this directory, pointing `SPOCK_BIN` at a `spock` binary from the same checkout:

```text
CGO_ENABLED=0 GOPROXY=off GOSUMDB=off GOFLAGS=-mod=readonly \
  SPOCK_BIN=/absolute/path/to/spock go test -count=1 -timeout 60s ./...
```

There is no cgo.
