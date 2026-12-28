# Durable SQLite + WAL TTL Cache (Python DST Example)

End-to-end Deterministic Simulation Testing (DST) example running unmodified CPython 3.12 inside `spock-dst-wasm` with the `spock_trace.dst` (re-exported as `pytest_spock.dst`) SDK.

## What this exercises

- **Real Python `sqlite3` + POSIX VFS WAL** (`app/wal_cache.py`): CRC32-framed write-ahead log (`os.fsync`) paired with a durable SQLite checkpoint.
- **Virtual time-warp (`time.sleep`)**: `time.sleep(1..15)` advances deterministic virtual clocks instantaneously (`0ms` real time).
- **Control-plane fault injection (`Ctl`)**:
  - `vfs_power_loss()` — drops all unsynced VFS writes
  - `vfs_corrupt_file()` — injects silent on-disk bit-rot (caught & healed via CRC32)
  - `vfs_set_max_bytes()` — triggers kernel `ENOSPC` disk-full write failures
  - `time_jump_wall_ms()` — simulates ±60s NTP wall-clock jumps while monotonic TTL holds
  - `snapshot_save()` / `snapshot_restore()` — guarantees clean per-seed state isolation
- **Programmable monkeypatch faults (`Spy`)**: intercepts `WalCache._append_wal` to inject transient `OSError` failures.
- **Warm interpreter loop (`WarmLoop`)**: boots CPython 3.12 + `sqlite3` once via `/dev/spock_seed`, then runs 25 deterministic seeds in a couple of seconds.
- **Passing strict suite + genuine bug detection (`spec/wal_cache.spock`)**:
  - `python_wal_cache_dst` — 25 seeds with `coverage = strict` (6/6 actions, 8/8 fields)
  - `python_wal_cache_bug_no_fsync` (`expect = diverges`) — catches lost writes when `os.fsync()` / checkpointing is skipped
  - `python_wal_cache_bug_wall_clock` (`expect = diverges`) — catches premature TTL expiry under NTP wall-clock jumps when using `time.time()` instead of `time.monotonic()`

## Setup (one-time)

Download the official WASI CPython 3.12.0 runtime (~11 MB tarball, gitignored under `build/`):

```sh
mkdir -p build/python-rootfs
curl -fsSL \
  https://github.com/vmware-labs/webassembly-language-runtimes/releases/download/python%2F3.12.0%2B20231211-040d5a6/python-3.12.0-wasi-sdk-20.0.tar.gz \
  | tar -xz -C build/python-rootfs
```

Verify `build/python-rootfs/bin/python-3.12.0.wasm` exists, and ensure `spock` and `spock-dst-wasm` are on `PATH`.

## Run

Run all tests (passing strict multi-seed sweep + both `expect = diverges` bug checks):

```sh
spock test
```

Replay any specific seed deterministically:

```sh
spock test --filter python_wal_cache_dst --seed 7
spock test --filter python_wal_cache_bug_wall_clock --seed 0
```
