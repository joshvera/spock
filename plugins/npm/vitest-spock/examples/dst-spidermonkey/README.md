# SpiderMonkey WASI P2 Deterministic Simulation Testing Example

End-to-end Deterministic Simulation Testing (`spock test`, `mode = dst`, `runtime = wasm`) of a real TypeScript offline-first HTTP outbox sync client (`SyncOutboxClient`) running inside Firefox SpiderMonkey ([StarlingMonkey](https://github.com/bytecodealliance/StarlingMonkey) `starling.wasm`) via `spock-dst-wasm`.

Exercises every primitive of `vitest-spock/dst` / `spock-trace/dst`:

- **`DstCtl`** (`http://spock.ctl/rpc`): programmable in-memory `http.mock`, `http.set_faults` (5xx/429, drop, disconnect, virtual delay), `faults.chaos`, `faults.clear`, `time.advance_ms`, `time.jump_wall_ms` (negative NTP skew), and `trace.enable` / `trace.read`.
- **`DstRng`**: deterministic 64-bit SplitMix64 PRNG seeded per run.
- **`DstEmitter`**: clean Spock JSONL `init` / `step` / `step0` emission.
- **`createSpy`**: programmable spy injecting transient `onCommit` persistence throws and recording calls.
- **`createBarrier`**: deterministic async microtask race barrier interleaving two overlapping `flush()` calls.

## Prerequisites

1. Build or install `spock` and `spock-dst-wasm` on `PATH`.
2. Download a StarlingMonkey WASI Preview 2 component (`starling.wasm`) into this directory (not committed to git because of binary size):

```sh
# Fetch a prebuilt StarlingMonkey runtime release (or symlink your local starling.wasm):
curl -L -o starling.wasm \
  https://github.com/bytecodealliance/StarlingMonkey/releases/latest/download/starling.wasm
```

## Run

```sh
npm install --package-lock=false --no-audit --no-fund
npm run build
spock test spec/sync_outbox.spock
```

This runs BOTH tests in `spec/sync_outbox.spock`:

1. `spidermonkey_sync_outbox_dst` — 25 seeds × 25 steps with `coverage = strict` (all 6 actions & 7 state fields covered, 100% bit-for-bit deterministic, zero real network traffic).
2. `spidermonkey_sync_outbox_bug_concurrent_flush` (`expect = diverges`) — runs `SyncOutboxClient` with its single-flight guard disabled; `createBarrier` deterministically races two concurrent `flush()` calls and catches the double-ack conservation bug (`pending + acked != enqueued`).

Replay any single seed deterministically:

```sh
spock test spec/sync_outbox.spock --filter spidermonkey_sync_outbox_dst --seed 0
spock test spec/sync_outbox.spock --filter spidermonkey_sync_outbox_bug_concurrent_flush --seed 0
```
