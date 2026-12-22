# `spock_trace.hpp` — C++20 SDK for Spock (`trace`, `drive`, `dst`)

Zero-dependency, header-only C++20 SDK in `namespace spock` for:
- **NDJSON trace recording** (`spock::Trace`)
- **Universal WASI & native deterministic simulation** (`spock::DstEnv`, `spock::DstRng`, `spock::DstEmitter`)
- **`/dev/spock_ctl` fault-injection control plane** (`spock::DstCtl`)
- **Closed-loop model-driven testing** (`spock::run_drive`)

## Install

Copy `spock_trace.hpp` into your include path and `#include "spock_trace.hpp"`.

## WASI DST Quickstart

```sh
zig c++ -target wasm32-wasi -std=c++20 -fno-exceptions -O2 -o examples/build/dst_counter.wasm examples/dst_counter.cpp
cd examples && spock test counter.spock
```

## Run Unit Tests

```sh
make test
```
