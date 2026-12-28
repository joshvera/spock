# `spock_trace.h` — C11 SDK for Spock (`trace`, `drive`, `dst`)

Zero-dependency, single-header C11 SDK for:
- **NDJSON trace recording** (`spock trace`)
- **Universal WASI & native deterministic simulation** (`spock test`, `mode = dst`)
- **`/dev/spock_ctl` fault-injection control plane** (clocks, VFS power loss/corruption, network partitions, chaos)
- **Closed-loop model-driven testing** (`spock test`, `mode = drive`)

## Install

Copy `spock_trace.h` into your project. In one `.c` file:

```c
#define SPOCK_TRACE_IMPLEMENTATION
#include "spock_trace.h"
```

(Or `#define SPOCK_TRACE_STATIC` to include header-only `static inline` definitions.)

## WASI DST Quickstart

```sh
zig cc -target wasm32-wasi -std=c11 -O2 -o examples/build/dst_counter.wasm examples/dst_counter.c
spock test examples/counter.spock
```

## Run Unit Tests

```sh
make test
```
