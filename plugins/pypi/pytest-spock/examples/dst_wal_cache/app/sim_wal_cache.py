"""Deterministic simulation harness for ``WalCache`` inside ``spock-dst-wasm``.

Exercises the full Python DST SDK (``spock_trace.dst``):
- ``WarmLoop`` (`/dev/spock_seed`) — boots CPython 3.12 once across all seeds
- ``Ctl`` (`/dev/spock_ctl`) — VFS power loss, bit-rot, ENOSPC disk quota, NTP clock jump, snapshots
- ``Rng`` — deterministic SplitMix64 PRNG seeded per run
- ``Emitter`` — buffered JSONL trace output for ``spock test`` (``mode = dst``)
- ``Spy`` — programmable monkeypatch fault injector on WAL writes
- ``time.sleep`` — virtual time-warp intercepted deterministically by ``spock-dst-wasm``
"""

from __future__ import annotations

import os
import sys
import time
from pathlib import Path

# Allow importing `spock_trace` when mounted under `/app/vendor` inside WASI.
for candidate in ("/app/vendor", "/app"):
    if candidate not in sys.path and os.path.isdir(candidate):
        sys.path.insert(0, candidate)

from spock_trace.dst import Ctl, Emitter, Rng, Spy, WarmLoop
from wal_cache import WalCache

DB_PATH = "/tmp/wal_cache.db"
WAL_PATH = "/tmp/wal_cache.wal"
TTL_SECS = 10


def _snapshot(
    cache: WalCache,
    *,
    crashes: int,
    corrupts_caught: int,
    write_errs: int,
    clock_jumps: int,
) -> dict[str, object]:
    return {
        "committed": cache.committed,
        "live": cache.is_live(),
        "now": cache.now_mono_secs(),
        "expires_at": cache.expires_at,
        "crashes": crashes,
        "corrupts_caught": corrupts_caught,
        "write_errs": write_errs,
        "clock_jumps": clock_jumps,
    }


def _cleanup_files() -> None:
    for path in (DB_PATH, WAL_PATH, f"{DB_PATH}-journal"):
        p = Path(path)
        if p.exists():
            p.unlink()


def run_seed(
    ctl: Ctl | None,
    seed: int,
    steps: int,
    faults: dict[str, object],
    *,
    bug_no_fsync: bool,
    bug_wall_clock: bool,
) -> None:
    if ctl is not None:
        ctl.snapshot_restore("boot")
        ctl.faults_clear()

    _cleanup_files()
    rng = Rng(seed)
    cache = WalCache(
        DB_PATH,
        WAL_PATH,
        ttl_secs=TTL_SECS,
        bug_no_fsync=bug_no_fsync,
        bug_wall_clock=bug_wall_clock,
    )

    crashes = 0
    corrupts_caught = 0
    write_errs = 0
    clock_jumps = 0

    crash_pct = int(faults.get("crash", 20)) if isinstance(faults.get("crash"), int) else 20
    drop_pct = int(faults.get("drop", 15)) if isinstance(faults.get("drop"), int) else 15
    corrupt_pct = min(15, crash_pct)
    enospc_pct = drop_pct
    jump_pct = drop_pct

    with Emitter() as out:
        out.init(
            _snapshot(
                cache,
                crashes=crashes,
                corrupts_caught=corrupts_caught,
                write_errs=write_errs,
                clock_jumps=clock_jumps,
            )
        )

        for step_idx in range(steps):
            roll = rng.below(100)

            if ctl is not None and cache.committed > 0 and roll < corrupt_pct:
                # Inject silent on-disk bit-rot into byte 0 of the WAL and verify CRC32 recovery.
                changed = ctl.vfs_corrupt_file(WAL_PATH, 0, 0xFF)
                corrupted = cache.recover()
                if changed and corrupted:
                    corrupts_caught += 1
                    out.step0(
                        "CacheState::bitrot_recover",
                        _snapshot(
                            cache,
                            crashes=crashes,
                            corrupts_caught=corrupts_caught,
                            write_errs=write_errs,
                            clock_jumps=clock_jumps,
                        ),
                    )
                    continue

            if ctl is not None and roll < corrupt_pct + crash_pct:
                # Sudden power loss: discards unsynced dirty VFS pages.
                ctl.vfs_power_loss()
                cache.recover()
                crashes += 1
                out.step0(
                    "CacheState::power_loss_recover",
                    _snapshot(
                        cache,
                        crashes=crashes,
                        corrupts_caught=corrupts_caught,
                        write_errs=write_errs,
                        clock_jumps=clock_jumps,
                    ),
                )
                continue

            if roll < corrupt_pct + crash_pct + enospc_pct:
                # Exercise clean write rejection via either VFS disk quota (ENOSPC) or Spy EIO.
                if ctl is not None and rng.chance_pct(50):
                    stats = ctl.vfs_stats()
                    ctl.vfs_set_max_bytes(stats.total_bytes + 8)
                    try:
                        ok = cache.put(f"enospc-{step_idx}")
                    finally:
                        ctl.vfs_set_max_bytes(None)
                else:
                    with Spy(cache, "_append_wal").raise_error(OSError("spy injected EIO")) as spy:
                        ok = cache.put(f"spy-{step_idx}")
                        assert spy.call_count == 1
                if not ok:
                    write_errs += 1
                    out.step0(
                        "CacheState::put_rejected",
                        _snapshot(
                            cache,
                            crashes=crashes,
                            corrupts_caught=corrupts_caught,
                            write_errs=write_errs,
                            clock_jumps=clock_jumps,
                        ),
                    )
                    continue

            if ctl is not None and roll < corrupt_pct + crash_pct + enospc_pct + jump_pct:
                # Simulate NTP wall-clock skew (+/- 60s). Monotonic TTL must remain unaffected.
                delta_ms = 60_000 if rng.chance_pct(60) else -60_000
                ctl.time_jump_wall_ms(delta_ms)
                clock_jumps += 1
                out.step0(
                    "CacheState::wall_clock_jump",
                    _snapshot(
                        cache,
                        crashes=crashes,
                        corrupts_caught=corrupts_caught,
                        write_errs=write_errs,
                        clock_jumps=clock_jumps,
                    ),
                )
                continue

            if rng.chance_pct(45):
                # Virtual time-warp via stdlib `time.sleep` (0ms real time inside spock-dst-wasm).
                dt = rng.randint(1, 15)
                time.sleep(dt)
                out.step(
                    "CacheState::sleep_warp",
                    [dt],
                    _snapshot(
                        cache,
                        crashes=crashes,
                        corrupts_caught=corrupts_caught,
                        write_errs=write_errs,
                        clock_jumps=clock_jumps,
                    ),
                )
            else:
                ok = cache.put(f"v{seed}-{step_idx}")
                if ok:
                    out.step0(
                        "CacheState::put_ok",
                        _snapshot(
                            cache,
                            crashes=crashes,
                            corrupts_caught=corrupts_caught,
                            write_errs=write_errs,
                            clock_jumps=clock_jumps,
                        ),
                    )
                else:
                    write_errs += 1
                    out.step0(
                        "CacheState::put_rejected",
                        _snapshot(
                            cache,
                            crashes=crashes,
                            corrupts_caught=corrupts_caught,
                            write_errs=write_errs,
                            clock_jumps=clock_jumps,
                        ),
                    )

    cache.close()


def main(argv: list[str]) -> int:
    bug_no_fsync = "--bug-no-fsync" in argv
    bug_wall_clock = "--bug-wall-clock" in argv

    ctl = Ctl.try_connect()
    try:
        if ctl is not None:
            ctl.snapshot_save("boot")
        for seed, steps, faults in WarmLoop(default_steps=30):
            run_seed(
                ctl,
                seed,
                steps,
                faults,
                bug_no_fsync=bug_no_fsync,
                bug_wall_clock=bug_wall_clock,
            )
    finally:
        if ctl is not None:
            ctl.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
