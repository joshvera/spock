# spocktest (Go)

Zero-dependency Go testing package (`github.com/leostera/spock/plugins/go/spocktest`) bridging `testing` + `log/slog` and [`spock trace`](https://github.com/leostera/spock).

- **One-line tests with `t.Cleanup`**: `rec := spocktest.Expect(t, "spec/stock_ledger.spock", "conserved")` checks automatically when the test finishes (skips if `t.Failed()`).
- **Works with `log/slog` AND typed hooks/channels**: pass `rec.Logger()` to `slog`-instrumented code (100% `t.Parallel()`-safe), or call thread-safe `rec.Init(s)` / `rec.Step("action", s)` with any Go struct or `map[string]any` from observers/tracers.
- **Strict coverage by default**: `RequireAllActions`, `RequireAllFields`, and `MaxStutters: 0` are enabled automatically (opt out with `spocktest.Partial()` or `spocktest.WithFields(false)`).

## Install

```sh
go get github.com/leostera/spock/plugins/go/spocktest
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spocktest.WithSpockBin`.

## Usage

### 1. With standard `*slog.Logger` (zero Spock import in prod code)

```go
func TestLedgerConforms(t *testing.T) {
    t.Parallel()
    rec := spocktest.Expect(t, "spec/stock_ledger.spock", "conserved")

    l := stockledger.New(2, rec.Logger())
    l.Reserve()
    l.Cancel()
}
```

### 2. With channels, observers, or trace hooks (e.g. `etcd-io/raft`, `hashicorp/raft`)

```go
rec := spocktest.Expect(
    t,
    "spec/raft_role.spock",
    "election",
    spocktest.WithInit(roleState{Role: "Follower", Term: 0}),
)
rec.Step("become_candidate", roleState{Role: "Candidate", Term: 1})
rec.Step("become_leader", roleState{Role: "Leader", Term: 1})
```

### 3. Closed-loop `spock test` (`mode = drive`) stdio driver

```go
func main() {
    var l *stockledger.Ledger
    spocktest.DriveMain(spocktest.DriverFuncs{
        ResetFunc: func(req spocktest.ResetRequest) (any, error) {
            l = stockledger.New(2, nil)
            return l.State(), nil
        },
        StepFunc: func(req spocktest.StepRequest) (any, error) {
            switch req.Action { // ShortAction already stripped ("State::reserve" -> "reserve")
            case "reserve":
                l.Reserve()
            case "cancel":
                l.Cancel()
            }
            return l.State(), nil
        },
    })
}
```

### 4. Deterministic Simulation Testing (`spocktest/dst`) for native Go and WASI (`GOOS=wasip1 GOARCH=wasm`)

Import `github.com/leostera/spock/plugins/go/spocktest/dst` to drive deterministic simulations inside `spock-dst-wasm` (`spock test` with `mode = dst; runtime = wasm`):

```go
package main

import (
    "github.com/leostera/spock/plugins/go/spocktest/dst"
)

func main() {
    rng := dst.NewRngFromEnv()
    steps := dst.EnvSteps(30)
    ctl, err := dst.Connect() // talks to /dev/spock_ctl inside spock-dst-wasm
    if err != nil {
        panic(err)
    }
    defer ctl.Close()

    out := dst.StdoutEmitter()
    defer out.Flush()

    _, _ = ctl.FaultsChaos(dst.IntensityMedium, "vfs")
    _, _ = ctl.TimeAdvanceMs(60_000)

    _ = out.Init(map[string]any{"committed": 0})
    for i := 0; i < steps; i++ {
        _ = out.Step("State::tick", []any{rng.Intn(4)}, map[string]any{"committed": i + 1})
    }
}
```

Key primitives in `spocktest/dst`:
- **`dst.Ctl`**: `/dev/spock_ctl` JSON-lines client (`VFSPowerLoss`, `VFSInjectWriteErr`, `VFSInjectTornWrite`, `VFSSetMaxBytes`, `VFSCorruptFile`, `VFSStats`, `TimeNow`, `TimeAdvanceMs`, `TimeJumpWallMs`, `NetPartitionNode`, `NetPartitionLink`, `NetHeal`, `FaultsChaos`, `FaultsClear`, `TraceEnable`, `TraceRead`, `SnapshotSave`, `SnapshotRestore`).
- **`dst.Rng`**: SplitMix64 PRNG seeded from `SPOCK_SEED` (`Intn`, `ChancePct`, `Shuffle`, generic `ShuffleSlice` / `Choose`).
- **`dst.Emitter`**: thread-safe buffered JSONL trace emitter (`Init`, `Step`, `Step0`, `Flush`).
- **`dst.Spy[A, R]`**: generic programmable spy (`CallThrough`, `Return`, `Sequence`, `Invoke`, `Calls`).
- **Environment helpers**: `EnvSeed()`, `EnvSteps(defaultSteps)`, `EnvFaults()`, `FaultInt(...)`.

### Options

- `spocktest.Partial()` — relax strict coverage defaults for partial scenarios
- `spocktest.WithInit(state)` — pre-seed initial state for systems without an `init` event
- `spocktest.WithFields(false)` — action-only mode (emits `{}` states and disables `RequireAllFields`)
- `spocktest.WithDefaultLogger()` — temporarily install `rec.Logger()` as `slog.Default()` (non-parallel tests)
- `spocktest.WithSlogMapper(fn)` — translate human-prose `slog.Record` messages into Spock events
- `spocktest.WithCoverage(tracker)` — accumulate suite-wide coverage across tests
- `spocktest.WithDaemon()` / `spocktest.WithNoDaemon()` / `spocktest.WithSocket(path)` — opt into or configure `spock daemon` warm JIT reuse

## Examples

- [`examples/stock_ledger`](examples/stock_ledger/): Go `Ledger` using `*slog.Logger` and `spocktest.Expect` (passing + intentionally failing tests):
  ```sh
  cd examples/stock_ledger
  go test -race -v ./...
  SPOCK_FAILING_EXAMPLES=1 go test -v -run TestFailing ./...
  ```
- [`examples/dst_wal`](examples/dst_wal/): Go CRC32-framed WAL compiled to `GOOS=wasip1 GOARCH=wasm` and verified via `spock test` (`mode = dst; runtime = wasm`) under VFS power-loss, torn writes, `ENOSPC`, silent bit-rot + snapshots, NTP clock jumps, and `dst.Spy`:
  ```sh
  cd examples/dst_wal
  go test -race -v ./...
  mkdir -p build && GOOS=wasip1 GOARCH=wasm go build -o build/dst_wal.wasm ./cmd/dst_wal
  spock test
  spock test --filter go_dst_wal_bug_no_fsync --seed 0
  ```
