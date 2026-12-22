# pytest-spock

Thin `pytest11` plugin providing `@pytest.mark.spock` and the `spock` fixture for [`spock trace`](https://github.com/leostera/spock) runtime conformance, backed by the zero-dependency [`spock-trace`](../spock-trace/) core.

- **One-line tests with `@pytest.mark.spock`**: automatically records via stdlib `logging`, callbacks, or the `spock` recorder and verifies conformance when the test passes (skips automatically if the test already failed).
- **Zero Spock import in production code**: pass `spock.logger()` or `loggers=["my.service"]` to capture standard Python `logging` records (auto-sanitizing non-JSON extras), or use `spock.callback(fn)` / `spock.async_callback(fn)` / `spock.step(...)`.
- **Strict coverage by default**: `require_all_actions=True`, `require_all_fields=True`, and `max_stutters=0` are enabled automatically (opt out with `partial=True` or `fields=False`).
- **Rich failure diagnostics**: multi-line `why:` + `trace:` + coverage `hint:` output directly in pytest failure reports.

## Install

```sh
pip install pytest-spock
# or
uv add --dev pytest-spock
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, `--spock-bin`, or `spock_bin` in `pyproject.toml`.

## Usage

### 1. `@pytest.mark.spock` + stdlib `logging` (zero Spock import in prod code)

```python
import pytest

@pytest.mark.spock("spec/stock_ledger.spock", model="conserved")
def test_warehouse_conforms(spock):
    ledger = Ledger(2, logger=spock.logger())
    ledger.reserve()
    ledger.cancel()

@pytest.mark.spock("spec/stock_ledger.spock", model="conserved", partial=True)
def test_reserve_alone(spock):
    ledger = Ledger(2, logger=spock.logger())
    ledger.reserve()
```

### 2. Zero-fixture named logger capture

```python
@pytest.mark.spock(
    "spec/stock_ledger.spock",
    model="conserved",
    loggers=["stock_ledger"],
)
def test_named_logger():
    ledger = Ledger(2)  # logs to logging.getLogger("stock_ledger")
    ledger.reserve()
    ledger.cancel()
```

### 3. Imperative `spock.expect(...)` (for hooks, middleware, or callbacks)

```python
def test_with_explicit_recorder(spock):
    rec = spock.expect(
        "spec/stock_ledger.spock",
        model="conserved",
        init={"free": 2, "held": 0},
    )
    rec.step("reserve", {"free": 1, "held": 1})
    rec.step("cancel", {"free": 2, "held": 0})
```

### Marker & `spock.expect` options

- `model="..."` — model name in the `.spock` file
- `init={...}` — pre-seed initial state for systems that only emit transition events
- `partial=True` — opt out of strict coverage defaults (`require_all_actions`, `require_all_fields`, `max_stutters=0`)
- `fields=False` — action-only mode (emits `{}` states and disables `require_all_fields`)
- `loggers=["pkg.mod"]` — attach `SpockLogHandler` to named loggers and restore levels on teardown
- `log_mapper=fn` — map human-prose `logging.LogRecord`s into `("init", state)`, `("step", action, state)`, `("observe", state)`, or `None`

## Examples

### 1. Pytest trace conformance (`examples/stock_ledger`)

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone runnable project with both passing and intentionally failing tests:

```sh
cd examples/stock_ledger
uv run pytest -v
SPOCK_FAILING_EXAMPLES=1 uv run pytest -v tests/test_failing_examples.py
```

### 2. Deterministic Simulation Testing (`pytest_spock.dst` + `examples/dst_wal_cache`)

`pytest_spock.dst` re-exports the full zero-dependency DST SDK from `spock_trace.dst` (`Ctl`, `WarmLoop`, `Rng`, `Emitter`, `Spy`, `Barrier`).

See [`examples/dst_wal_cache`](examples/dst_wal_cache/) for a complete end-to-end WASI Python DST example exercising real `sqlite3`, a CRC32 POSIX VFS WAL, `time.sleep` virtual time-warp, `Ctl` fault injection (`vfs_power_loss`, `vfs_corrupt_file`, `vfs_set_max_bytes`, `time_jump_wall_ms`), `Spy`, and `WarmLoop`:

```sh
cd examples/dst_wal_cache
spock test
spock test --filter python_wal_cache_dst --seed 7
```
