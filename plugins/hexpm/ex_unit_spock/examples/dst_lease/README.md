# dst_lease — End-to-End BEAM DST Example (Elixir + AtomVM WASI)

A real multi-process Elixir actor system verified with `spock test` (`mode = dst; runtime = wasm`) using [`Spock.Dst`](../../lib/spock/dst.ex):

- **`DstLease.Coordinator`** — BEAM actor owning a private `:ets` lease table and monitoring worker processes with `:erlang.monitor/2`.
- **`DstLease.Worker`** — concurrent worker actors synchronized at startup with `Spock.Dst.Barrier`.
- **`DstLease.Sim` / `DstLease.SimBuggy`** — deterministic simulation driver using:
  - `Spock.Dst.Rng` (`:atomvm.random/0` inside `spock-dst-wasm`, SplitMix64 on OTP)
  - `Spock.Dst.Emitter` (zero-dependency JSONL trace emission)
  - `Spock.Dst.Ctl` (`/dev/spock_ctl` host control plane)
  - `Spock.Dst.Spy` & `Spock.Dst.Barrier`
  - Real `:erlang.exit(pid, :kill)` crashes + `{:DOWN, ...}` monitor revocation
  - Instant virtual time-warp via `:timer.sleep(12_000)` expiring 10s leases in sub-millisecond wall time

## Spec (`spec/beam_lease.spock`)

Contains two `test` blocks:

1. `beam_lease` — runs 100 seeds × 30 steps with `coverage = strict` against `DstLease.Sim` (passes).
2. `beam_lease_bug_steal` — runs against `DstLease.SimBuggy`, which steals an active lease without bumping the fencing epoch (`expect = diverges`, caught deterministically).

## Running on AtomVM WASI (`spock test`)

This example uses an AtomVM 0.7 WASI runtime (`atomvm-wasi.wasm` + `atomvmlib.avm`). Binaries are not committed to the repository.

### 1. Obtain or build AtomVM WASI

Build [AtomVM](https://github.com/atomvm/AtomVM) (v0.7+) targeting `wasm32-wasi` (for example with `zig cc -target wasm32-wasi` or `wasi-sdk`, enabling POSIX file NIFs `-DHAVE_OPEN -DHAVE_CLOSE` and mapping `sys_poll_events` to `nanosleep` for instant WASI virtual time-warp), alongside `atomvmlib.avm`.

### 2. Stage BEAM modules and AtomVM WASI

```sh
ATOMVM_WASI_DIR=/path/to/atomvm-wasi ./scripts/build_wasi.sh
```

Or pass individual paths via `ATOMVM_WASI_WASM` and `ATOMVM_LIB_AVM`.

### 3. Run `spock test`

```sh
spock test
```

Replay any specific seed deterministically:

```sh
spock test --filter beam_lease_bug_steal --seed 0
```

## Running on standard Elixir/OTP (`mix test`)

The exact same `DstLease` actor system and `Spock.Dst` SDK also run directly on standard OTP:

```sh
mix deps.get && mix test
```
