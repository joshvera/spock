# spock-trace

Zero-dependency pure-Python trace recorder, stdlib `logging` bridge, callback/async adapter, and [`spock trace`](https://github.com/leostera/spock) verifier.

- **Zero runtime dependencies**: pure Python stdlib (`>=3.10`), safe for libraries, `unittest`, scripts, and `asyncio`.
- **Zero-annotation production code**: attach to standard Python `logging` (`rec.logger()` or `rec.attach_logger("my.service")`), wrap sync/async trace callbacks (`rec.callback(fn)`, `rec.async_callback(fn)`), or use the explicit thread-safe `Recorder` / `Trace`.
- **Strict coverage by default**: `assert_conforms` and `expect` enforce `require_all_actions=True`, `require_all_fields=True`, and `max_stutters=0` unless opted out with `partial=True` or `fields=False`.
- **Auto-sanitizing & concurrency-safe**: drops non-JSON objects (locks, sockets, exceptions, functions, cycles) in logging/hook payloads, protects shared state with locks, and isolates concurrent `asyncio` tasks via `contextvars`.

For pytest integration (`@pytest.mark.spock` and the `spock` fixture), see [`pytest-spock`](../pytest-spock/).

## Install

```sh
pip install spock-trace
# or
uv add --dev spock-trace
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spock_bin=...`.

## Usage

### 1. Context manager with stdlib `logging` (zero Spock import in prod code)

```python
import logging
import spock_trace

class Ledger:
    def __init__(self, free: int, logger: logging.Logger) -> None:
        self.free = free
        self.held = 0
        self.log = logger
        self.log.info("init", extra={"free": self.free, "held": self.held})

    def reserve(self) -> None:
        self.free -= 1
        self.held += 1
        self.log.info("reserve", extra={"free": self.free, "held": self.held})

    def cancel(self) -> None:
        self.free += 1
        self.held -= 1
        self.log.info("cancel", extra={"free": self.free, "held": self.held})

with spock_trace.expect("spec/stock_ledger.spock", model="conserved") as rec:
    ledger = Ledger(2, rec.logger())
    ledger.reserve()
    ledger.cancel()
```

### 2. Explicit recorder or `Trace` builder

```python
from dataclasses import dataclass
from spock_trace import Trace, assert_conforms

@dataclass
class Snap:
    free: int
    held: int

trace = Trace(Snap(2, 0))
trace.step("reserve", Snap(1, 1), [])
trace.step("cancel", Snap(2, 0), [])

assert_conforms(trace, "spec/stock_ledger.spock", model="conserved")
```

### 3. Options

- `model="..."` — target model name in the `.spock` file
- `init={...}` — pre-seed initial state for systems that only emit transition events
- `partial=True` — opt out of strict coverage defaults (`require_all_actions`, `require_all_fields`, `max_stutters=0`)
- `fields=False` — action-only mode (emits `{}` states and disables `require_all_fields`)
- `loggers=["my.service"]` — attach `SpockLogHandler` to existing named loggers and automatically restore levels on exit
- `log_mapper=fn` — translate human-prose `logging.LogRecord`s into `("init", state)`, `("step", action, state)`, `("observe", state)`, or `None`
- `coverage=tracker` — accumulate suite-wide coverage across multiple runs

## Deterministic Simulation Testing (`spock_trace.dst`)

Pure-Python DST guest SDK for harnesses running under `spock-dst-wasm` (`spock test` with `mode = dst; runtime = wasm`) or natively in Python:

- `Ctl` — context-manager client for `/dev/spock_ctl` (`vfs_power_loss`, `vfs_inject_write_err`, `vfs_inject_torn_write`, `vfs_set_max_bytes`, `vfs_corrupt_file`, `vfs_stats`, `time_now`, `time_advance_ms`, `time_jump_wall_ms`, `net_partition`, `net_heal`, `faults_chaos`, `faults_clear`, `trace_enable`, `trace_read`, `snapshot_save`, `snapshot_restore`)
- `WarmLoop` — `--warm` loop over `/dev/spock_seed` that boots Python once, yields `(seed, steps, faults)`, flushes stdio, and acknowledges `{"done":true}` (with single-seed env fallback outside `--warm`)
- `Rng` — deterministic SplitMix64 PRNG seeded from `SPOCK_SEED` or `os.urandom`
- `Emitter` — buffered JSONL emitter (`init(state)`, `step(action, args, state)`, `step0(action, state)`)
- `Spy` — programmable monkeypatch spy context manager (`call_through`, `return_value`, `raise_error`, `sequence`, `calls`)
- `Barrier` — deterministic cooperative race barrier for Python generators (`yield barrier.arrive()`) and coroutines (`await barrier.arrive()`)

```python
from spock_trace.dst import Ctl, Emitter, Rng, Spy, WarmLoop

with Ctl() as ctl:
    ctl.snapshot_save("boot")
    for seed, steps, faults in WarmLoop(default_steps=30):
        ctl.snapshot_restore("boot")
        rng = Rng(seed)
        with Emitter() as out:
            out.init({"count": 0})
            out.step("State::inc", [1], {"count": 1})
```
