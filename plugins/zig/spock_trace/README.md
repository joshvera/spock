# `spock_trace` — Zig SDK for Spock (`trace`, `drive`, `dst`)

Zero-dependency Zig 0.17 package for:
- **NDJSON trace emission** (`DstEmitter`)
- **Universal WASI & native deterministic simulation** (`DstEnv`, `DstRng`)
- **`/dev/spock_ctl` fault-injection control plane** (`DstCtl`)
- **Closed-loop model-driven testing** (`handleDriveLine`)

## Install

Add `plugins/zig/spock_trace` as a path or URL dependency in your `build.zig.zon`, then import `@import("spock_trace")`.

## WASI DST Quickstart

```sh
zig build wasi-example
cd examples && spock test counter.spock
```

## Run Unit Tests

```sh
zig build test
```
