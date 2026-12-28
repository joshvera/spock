"""Durable SQLite + checksummed WAL TTL cache.

Demonstrates a realistic Python persistence layer suitable for Deterministic
Simulation Testing (DST) under ``spock-dst-wasm``:

- Every ``put()`` appends a CRC32-framed JSONL record to a write-ahead log on
  the POSIX VFS, calls ``os.fsync()``, and checkpoints into a real ``sqlite3``
  database.
- Entry expiration is tracked with ``time.monotonic()`` so NTP wall-clock jumps
  cannot expire entries early or keep expired entries alive.
- ``recover()`` validates every WAL frame's CRC32 checksum; if silent on-disk
  bit-rot corrupts a frame, it detects the mismatch and rebuilds the WAL from
  the durable SQLite checkpoint without losing committed writes.
- Intentional bug toggles (``bug_no_fsync``, ``bug_wall_clock``) demonstrate
  how ``spock test`` catches durability and clock-skew bugs automatically.
"""

from __future__ import annotations

import json
import os
import sqlite3
import time
import zlib
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class WalEntry:
    seq: int
    value: str
    expires_at: int


def _encode_frame(entry: WalEntry) -> bytes:
    payload = json.dumps(
        {"seq": entry.seq, "val": entry.value, "exp": entry.expires_at},
        separators=(",", ":"),
        sort_keys=True,
    )
    crc = zlib.crc32(payload.encode("utf-8")) & 0xFFFFFFFF
    return f"{crc:08x}:{payload}\n".encode("utf-8")


def _decode_frame(line: bytes) -> WalEntry | None:
    try:
        text = line.decode("utf-8").strip()
        crc_hex, payload = text.split(":", 1)
        expected = int(crc_hex, 16)
        actual = zlib.crc32(payload.encode("utf-8")) & 0xFFFFFFFF
        if actual != expected:
            return None
        obj = json.loads(payload)
        return WalEntry(
            seq=int(obj["seq"]),
            value=str(obj["val"]),
            expires_at=int(obj["exp"]),
        )
    except Exception:
        return None


class WalCache:
    """Durable single-slot TTL cache backed by a CRC32 WAL and ``sqlite3``."""

    def __init__(
        self,
        db_path: str | os.PathLike[str] = "/tmp/wal_cache.db",
        wal_path: str | os.PathLike[str] = "/tmp/wal_cache.wal",
        *,
        ttl_secs: int = 10,
        bug_no_fsync: bool = False,
        bug_wall_clock: bool = False,
    ) -> None:
        self.db_path = Path(db_path)
        self.wal_path = Path(wal_path)
        self.ttl_secs = int(ttl_secs)
        self.bug_no_fsync = bool(bug_no_fsync)
        self.bug_wall_clock = bool(bug_wall_clock)

        self._mono_origin = time.monotonic()
        self._wall_origin = time.time()
        self._committed = 0
        self._latest: WalEntry | None = None
        self._conn = self._open_db()
        self._ensure_wal()

    def _open_db(self) -> sqlite3.Connection:
        conn = sqlite3.connect(str(self.db_path))
        conn.execute("PRAGMA journal_mode=DELETE")
        conn.execute("PRAGMA synchronous=FULL")
        conn.execute(
            """
            CREATE TABLE IF NOT EXISTS checkpoint (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                seq INTEGER NOT NULL,
                val TEXT NOT NULL,
                exp INTEGER NOT NULL
            )
            """
        )
        conn.commit()
        return conn

    def _ensure_wal(self) -> None:
        if not self.wal_path.exists():
            with open(self.wal_path, "wb") as fh:
                fh.flush()
                os.fsync(fh.fileno())

    def close(self) -> None:
        self._conn.close()

    def now_mono_secs(self) -> int:
        return int(round(time.monotonic() - self._mono_origin))

    def _ttl_clock_secs(self) -> int:
        if self.bug_wall_clock:
            return int(round(time.time() - self._wall_origin))
        return self.now_mono_secs()

    def _append_wal(self, frame: bytes) -> None:
        """Append one framed record to the WAL file (hookable by ``Spy``)."""
        prev_size = self.wal_path.stat().st_size if self.wal_path.exists() else 0
        try:
            with open(self.wal_path, "ab") as fh:
                fh.write(frame)
                fh.flush()
                if not self.bug_no_fsync:
                    os.fsync(fh.fileno())
        except OSError:
            # Roll back any partial/torn write cleanly.
            try:
                os.truncate(self.wal_path, prev_size)
            except OSError:
                pass
            raise

    def put(self, value: str) -> bool:
        """Persist a new value with TTL. Returns ``False`` on clean write failure."""
        next_seq = self._committed + 1
        expires_at = self._ttl_clock_secs() + self.ttl_secs
        entry = WalEntry(seq=next_seq, value=value, expires_at=expires_at)
        frame = _encode_frame(entry)

        prev_size = self.wal_path.stat().st_size if self.wal_path.exists() else 0
        try:
            self._append_wal(frame)
        except OSError:
            return False

        if not self.bug_no_fsync:
            try:
                self._conn.execute(
                    """
                    INSERT INTO checkpoint (id, seq, val, exp)
                    VALUES (1, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        seq = excluded.seq,
                        val = excluded.val,
                        exp = excluded.exp
                    """,
                    (entry.seq, entry.value, entry.expires_at),
                )
                self._conn.commit()
            except (OSError, sqlite3.Error):
                try:
                    os.truncate(self.wal_path, prev_size)
                    with open(self.wal_path, "ab") as fh:
                        os.fsync(fh.fileno())
                except OSError:
                    pass
                return False

        self._committed = next_seq
        self._latest = entry
        return True

    def is_live(self) -> bool:
        """Return ``True`` if the latest committed entry has not expired."""
        if self._latest is None:
            return False
        return self._ttl_clock_secs() < self._latest.expires_at

    @property
    def committed(self) -> int:
        return self._committed

    @property
    def expires_at(self) -> int:
        return self._latest.expires_at if self._latest is not None else 0

    def recover(self) -> bool:
        """Re-open SQLite and replay/verify the WAL after a crash or bit-rot.

        Returns ``True`` if on-disk WAL corruption was detected and healed.
        """
        self._conn.close()
        self._conn = self._open_db()

        corrupted = False
        wal_latest: WalEntry | None = None
        if self.wal_path.exists():
            raw_lines = self.wal_path.read_bytes().splitlines()
            for raw in raw_lines:
                if not raw:
                    continue
                entry = _decode_frame(raw)
                if entry is None:
                    corrupted = True
                    break
                wal_latest = entry

        row = self._conn.execute("SELECT seq, val, exp FROM checkpoint WHERE id = 1").fetchone()
        db_latest = WalEntry(seq=int(row[0]), value=str(row[1]), expires_at=int(row[2])) if row else None

        # Choose the highest durable sequence across WAL and SQLite checkpoint.
        chosen: WalEntry | None = None
        if wal_latest is not None and db_latest is not None:
            chosen = wal_latest if wal_latest.seq >= db_latest.seq else db_latest
        elif wal_latest is not None:
            chosen = wal_latest
        else:
            chosen = db_latest

        self._latest = chosen
        self._committed = chosen.seq if chosen is not None else 0

        if corrupted:
            # Rewrite WAL cleanly from durable state so subsequent reads see clean frames.
            with open(self.wal_path, "wb") as fh:
                if chosen is not None:
                    fh.write(_encode_frame(chosen))
                fh.flush()
                if not self.bug_no_fsync:
                    os.fsync(fh.fileno())

        return corrupted
