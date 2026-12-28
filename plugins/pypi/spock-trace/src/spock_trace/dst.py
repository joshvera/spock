"""Deterministic Simulation Testing (DST) guest SDK for Python.

Zero-dependency pure-Python SDK for deterministic simulation harnesses running
inside ``spock-dst-wasm`` (or natively in Python/pytest):

- :class:`Ctl`: client for the ``/dev/spock_ctl`` JSON-lines host control plane
  (VFS power loss, write errors, torn writes, disk quotas, bit-rot, virtual
  clocks, network partitions, ambient chaos, event tracing, snapshots).
- :class:`WarmLoop`: ``--warm`` interpreter loop over ``/dev/spock_seed`` that
  boots heavy Python apps once and executes each seed in milliseconds.
- :class:`Rng`: deterministic SplitMix64 PRNG seeded from ``SPOCK_SEED`` or
  ``os.urandom`` (WASI ``random_get``).
- :class:`Emitter`: buffered NDJSON trace emitter (``init`` / ``step`` / ``step0``)
  for ``spock test`` (``mode = dst``).
- :class:`Spy`: programmable monkeypatch spy context manager
  (``call_through``, ``return_value``, ``raise_error``, ``sequence``, ``calls``).
- :class:`Barrier`: deterministic cooperative race barrier for Python
  generators and coroutines.
"""

from __future__ import annotations

import json
import os
import sys
from collections import deque
from collections.abc import (
    Callable,
    Generator,
    Iterable,
    Iterator,
    Mapping,
    MutableSequence,
    Sequence,
)
from dataclasses import dataclass
from enum import Enum
from typing import Any, BinaryIO, NamedTuple, TextIO, TypeVar

from .trace import _snapshot_args, _snapshot_state

CTL_PATH: str = "/dev/spock_ctl"
WARM_SEED_PATH: str = "/dev/spock_seed"

_MASK64 = 0xFFFFFFFFFFFFFFFF
_GAMMA = 0x9E3779B97F4A7C15
_MUL1 = 0xBF58476D1CE4E5B9
_MUL2 = 0x94D049BB133111EB

T = TypeVar("T")


# ---------------------------------------------------------------------------
# Environment helpers
# ---------------------------------------------------------------------------


def env_seed(default: int = 0) -> int:
    """Read ``SPOCK_SEED`` from the environment (defaults to ``default``)."""
    raw = os.environ.get("SPOCK_SEED")
    if raw is None:
        return default
    try:
        return int(raw.strip())
    except ValueError:
        return default


def env_steps(default: int = 100) -> int:
    """Read ``SPOCK_STEPS`` from the environment (defaults to ``default``)."""
    raw = os.environ.get("SPOCK_STEPS")
    if raw is None:
        return default
    try:
        return int(raw.strip())
    except ValueError:
        return default


def env_faults() -> dict[str, Any]:
    """Read ``SPOCK_FAULTS`` JSON object from the environment (defaults to ``{}``)."""
    raw = os.environ.get("SPOCK_FAULTS")
    if not raw:
        return {}
    try:
        parsed = json.loads(raw)
    except (ValueError, TypeError):
        return {}
    return dict(parsed) if isinstance(parsed, Mapping) else {}


# ---------------------------------------------------------------------------
# Exceptions & protocol data types
# ---------------------------------------------------------------------------


class CtlError(RuntimeError):
    """Raised when a ``/dev/spock_ctl`` control-plane request fails."""


class BarrierDeadlockError(RuntimeError):
    """Raised when cooperative tasks deadlock waiting at a :class:`Barrier`."""


class Intensity(str, Enum):
    """Ambient chaos intensity presets matching the ``spock-dst-wasm`` control plane."""

    LOW = "low"
    MEDIUM = "medium"
    HIGH = "high"


@dataclass(frozen=True)
class VfsStats:
    """Virtual filesystem telemetry returned by :meth:`Ctl.vfs_stats`."""

    writes: int = 0
    reads: int = 0
    syncs: int = 0
    ioerrs: int = 0
    enospc: int = 0
    torn_writes: int = 0
    power_losses: int = 0
    corrupts: int = 0
    total_bytes: int = 0
    dirty_files: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VfsStats:
        return cls(
            writes=int(data.get("writes", 0)),
            reads=int(data.get("reads", 0)),
            syncs=int(data.get("syncs", 0)),
            ioerrs=int(data.get("ioerrs", 0)),
            enospc=int(data.get("enospc", 0)),
            torn_writes=int(data.get("torn_writes", 0)),
            power_losses=int(data.get("power_losses", 0)),
            corrupts=int(data.get("corrupts", 0)),
            total_bytes=int(data.get("total_bytes", 0)),
            dirty_files=int(data.get("dirty_files", 0)),
        )


@dataclass(frozen=True)
class VirtualTime:
    """Virtual clock snapshot returned by :meth:`Ctl.time_now`."""

    wall_ns: int = 0
    wall_ms: int = 0
    mono_ns: int = 0
    mono_ms: int = 0
    warped_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VirtualTime:
        return cls(
            wall_ns=int(data.get("wall_ns", 0)),
            wall_ms=int(data.get("wall_ms", 0)),
            mono_ns=int(data.get("mono_ns", 0)),
            mono_ms=int(data.get("mono_ms", 0)),
            warped_ms=int(data.get("warped_ms", 0)),
        )


@dataclass(frozen=True)
class NetStats:
    """Virtual network telemetry returned by :meth:`Ctl.net_stats`."""

    sent: int = 0
    dropped: int = 0
    duplicated: int = 0
    delivered: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetStats:
        return cls(
            sent=int(data.get("sent", 0)),
            dropped=int(data.get("dropped", 0)),
            duplicated=int(data.get("duplicated", 0)),
            delivered=int(data.get("delivered", 0)),
        )


class SeedRun(NamedTuple):
    """Per-seed dispatch parameters yielded by :class:`WarmLoop`."""

    seed: int
    steps: int
    faults: dict[str, Any]


# ---------------------------------------------------------------------------
# Internal stream helpers
# ---------------------------------------------------------------------------


def _write_all(stream: BinaryIO, payload: bytes) -> None:
    view = memoryview(payload)
    total = 0
    while total < len(payload):
        written = stream.write(view[total:])
        if written is None:
            total = len(payload)
            break
        if written <= 0:
            raise OSError("short write to DST control stream")
        total += written
    flush = getattr(stream, "flush", None)
    if callable(flush):
        flush()


def _read_line(stream: BinaryIO) -> bytes:
    """Read one ``\\n``-terminated line from a binary stream (buffered or raw)."""
    readline = getattr(stream, "readline", None)
    if callable(readline):
        line = readline()
        if isinstance(line, (bytes, bytearray)):
            return bytes(line)
        raise TypeError(f"expected bytes from binary stream, got {type(line).__name__}")
    buf = bytearray()
    while True:
        chunk = stream.read(1)
        if not chunk:
            break
        buf.extend(chunk)
        if chunk == b"\n":
            break
    return bytes(buf)


# ---------------------------------------------------------------------------
# Ctl: /dev/spock_ctl JSON-lines host control plane client
# ---------------------------------------------------------------------------


class Ctl:
    """Client for the ``/dev/spock_ctl`` JSON-lines host control plane.

    Supports use as a context manager::

        with Ctl() as ctl:
            ctl.vfs_power_loss()
            ctl.time_advance_ms(60_000)
    """

    def __init__(
        self,
        path: str | os.PathLike[str] = CTL_PATH,
        *,
        _reader: BinaryIO | None = None,
        _writer: BinaryIO | None = None,
    ) -> None:
        self._closed = False
        if _reader is not None or _writer is not None:
            if _reader is None or _writer is None:
                raise ValueError("Ctl requires both _reader and _writer when injecting streams")
            self._reader: BinaryIO = _reader
            self._writer: BinaryIO = _writer
            self._owns_streams = False
        else:
            fh: BinaryIO = open(os.fspath(path), "r+b", buffering=0)  # noqa: SIM115
            self._reader = fh
            self._writer = fh
            self._owns_streams = True

    @classmethod
    def connect(cls, path: str | os.PathLike[str] = CTL_PATH) -> Ctl:
        """Open ``/dev/spock_ctl``. Raises ``OSError`` outside ``spock-dst-wasm``."""
        return cls(path)

    @classmethod
    def try_connect(cls, path: str | os.PathLike[str] = CTL_PATH) -> Ctl | None:
        """Open ``/dev/spock_ctl`` if running inside ``spock-dst-wasm``, else ``None``."""
        try:
            return cls(path)
        except OSError:
            return None

    @classmethod
    def from_streams(cls, writer: BinaryIO, reader: BinaryIO) -> Ctl:
        """Build a :class:`Ctl` client around injected binary streams (for tests)."""
        return cls(_reader=reader, _writer=writer)

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self._owns_streams:
            try:
                self._writer.close()
            finally:
                if self._reader is not self._writer:
                    self._reader.close()

    def __enter__(self) -> Ctl:
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.close()

    def call(self, req: Mapping[str, Any]) -> dict[str, Any]:
        """Send a raw JSON request to ``/dev/spock_ctl`` and return the parsed reply."""
        if self._closed:
            raise CtlError("spock_ctl client is closed")
        line = json.dumps(req, allow_nan=False, separators=(",", ":")).encode("utf-8") + b"\n"
        _write_all(self._writer, line)

        raw = _read_line(self._reader)
        if not raw:
            raise CtlError("spock_ctl closed unexpectedly before replying")
        try:
            resp = json.loads(raw.decode("utf-8").strip())
        except (UnicodeDecodeError, ValueError) as exc:
            raise CtlError(f"invalid JSON reply from spock_ctl: {exc}") from exc
        if not isinstance(resp, dict):
            raise CtlError(f"expected JSON object from spock_ctl, got {type(resp).__name__}")
        if resp.get("ok") is not True:
            msg = resp.get("error") or "spock_ctl request failed"
            raise CtlError(str(msg))
        return resp

    def ping(self) -> dict[str, Any]:
        """Ping the host control plane."""
        return self.call({"op": "ping"})

    # -- VFS fault injection & telemetry --

    def vfs_power_loss(self) -> int:
        """Discard all unsynced dirty VFS writes, reverting every file to its last ``fsync``."""
        resp = self.call({"op": "vfs.power_loss"})
        return int(resp.get("power_losses", 0))

    def vfs_inject_write_err(self, count: int = 0) -> None:
        """Inject ``EIO`` after ``count`` subsequent VFS writes (``0`` = next write fails)."""
        self.call({"op": "vfs.inject_write_err", "count": int(count)})

    def vfs_inject_torn_write(self, max_bytes: int) -> None:
        """Tear the next VFS write after writing at most ``max_bytes``, then return ``EIO``."""
        self.call({"op": "vfs.inject_torn_write", "max_bytes": int(max_bytes)})

    def vfs_set_max_bytes(self, max_bytes: int | None) -> None:
        """Set or clear (``None``) a virtual disk quota in bytes (``ENOSPC`` when exceeded)."""
        self.call({"op": "vfs.set_max_bytes", "bytes": None if max_bytes is None else int(max_bytes)})

    def vfs_corrupt_file(self, path: str, offset: int, xor_mask: int = 0xFF) -> bool:
        """Flip bits in a VFS file (dirty + durable) to simulate silent on-disk bit-rot."""
        resp = self.call(
            {
                "op": "vfs.corrupt_file",
                "path": path,
                "offset": int(offset),
                "xor_mask": int(xor_mask) & 0xFF,
            }
        )
        return bool(resp.get("changed", False))

    def vfs_stats(self) -> VfsStats:
        """Fetch virtual filesystem telemetry counters."""
        return VfsStats.from_dict(self.call({"op": "vfs.stats"}))

    # -- Virtual clocks --

    def time_now(self) -> VirtualTime:
        """Read current deterministic monotonic and wall virtual clocks."""
        return VirtualTime.from_dict(self.call({"op": "time.now"}))

    def time_advance_ms(self, ms: int) -> int:
        """Instantly advance both monotonic and wall virtual clocks by ``ms`` milliseconds."""
        resp = self.call({"op": "time.advance_ms", "ms": int(ms)})
        return int(resp.get("wall_ms", 0))

    def time_jump_wall_ms(self, delta_ms: int) -> int:
        """Jump ONLY the wall clock forward or backward by ``delta_ms`` (NTP skew)."""
        resp = self.call({"op": "time.jump_wall_ms", "delta_ms": int(delta_ms)})
        return int(resp.get("wall_ms", 0))

    # -- Virtual network --

    def net_partition(
        self,
        node: int | None = None,
        *,
        isolated: bool = True,
        src: int | None = None,
        dst: int | None = None,
        blocked: bool = True,
        asymmetric: bool = False,
    ) -> None:
        """Isolate a virtual network ``node`` or block a link between ``src`` and ``dst``."""
        if src is not None or dst is not None:
            if src is None or dst is None:
                raise ValueError("net_partition requires both src and dst for link partitions")
            self.call(
                {
                    "op": "net.partition",
                    "from": int(src),
                    "to": int(dst),
                    "blocked": bool(blocked),
                    "asymmetric": bool(asymmetric),
                }
            )
            return
        if node is None:
            raise ValueError("net_partition requires either node or both src and dst")
        self.call({"op": "net.partition", "node": int(node), "isolated": bool(isolated)})

    def net_partition_node(self, node: int, isolated: bool = True) -> None:
        """Isolate or reconnect a single virtual network node."""
        self.net_partition(node=node, isolated=isolated)

    def net_partition_link(
        self,
        src: int,
        dst: int,
        *,
        blocked: bool = True,
        asymmetric: bool = False,
    ) -> None:
        """Block or unblock traffic between ``src`` and ``dst``."""
        self.net_partition(src=src, dst=dst, blocked=blocked, asymmetric=asymmetric)

    def net_heal(self) -> None:
        """Clear all node and link network partitions."""
        self.call({"op": "net.heal"})

    def net_set_faults(
        self,
        *,
        drop_pct: int | None = None,
        reorder_pct: int | None = None,
        duplicate_pct: int | None = None,
    ) -> None:
        """Configure probabilistic virtual network drop/reorder/duplicate percentages."""
        req: dict[str, Any] = {"op": "net.set_faults"}
        if drop_pct is not None:
            req["drop_pct"] = int(drop_pct)
        if reorder_pct is not None:
            req["reorder_pct"] = int(reorder_pct)
        if duplicate_pct is not None:
            req["duplicate_pct"] = int(duplicate_pct)
        self.call(req)

    def net_stats(self) -> NetStats:
        """Fetch virtual network counters."""
        return NetStats.from_dict(self.call({"op": "net.stats"}))

    # -- Ambient chaos & tracing & snapshots --

    def faults_chaos(
        self,
        intensity: str | Intensity = Intensity.MEDIUM,
        domains: Sequence[str] = ("vfs", "net"),
    ) -> dict[str, Any]:
        """Enable ambient seeded chaos across ``domains`` (``"vfs"``, ``"net"``)."""
        level = intensity.value if isinstance(intensity, Intensity) else str(intensity)
        return self.call(
            {
                "op": "faults.chaos",
                "intensity": level,
                "domains": list(domains),
            }
        )

    def faults_clear(self) -> None:
        """Clear all injected VFS/Net faults, disk quotas, and partitions."""
        self.call({"op": "faults.clear"})

    def trace_enable(self, channels: Sequence[str] | None = None) -> None:
        """Enable host-side control-plane event tracing on ``channels`` (default: all)."""
        req: dict[str, Any] = {"op": "trace.enable"}
        if channels is not None:
            req["channels"] = list(channels)
        self.call(req)

    def trace_disable(self) -> None:
        """Disable host-side control-plane event tracing."""
        self.call({"op": "trace.disable"})

    def trace_read(self, channel: str | None = None) -> list[dict[str, Any]]:
        """Read recorded host-side control-plane trace events (optionally filtered by channel)."""
        req: dict[str, Any] = {"op": "trace.read"}
        if channel is not None:
            req["channel"] = channel
        resp = self.call(req)
        events = resp.get("events")
        return list(events) if isinstance(events, list) else []

    def snapshot_save(self, name: str = "default") -> None:
        """Save a named host-side snapshot of VFS + virtual clocks mid-run."""
        self.call({"op": "snapshot.save", "name": name})

    def snapshot_restore(self, name: str = "default") -> None:
        """Restore a previously saved host-side snapshot mid-run."""
        self.call({"op": "snapshot.restore", "name": name})


# ---------------------------------------------------------------------------
# WarmLoop: /dev/spock_seed --warm interpreter snapshot loop
# ---------------------------------------------------------------------------


class WarmLoop:
    """Iterate deterministic simulation seeds in ``--warm`` mode (``/dev/spock_seed``).

    Heavy imports and initialization run ONCE before entering the loop; on the
    first read of ``/dev/spock_seed``, ``spock-dst-wasm`` snapshots VFS, virtual
    clocks, and SQLite state, then dispatches each seed in milliseconds::

        # Heavy imports / boot once here ...
        for seed, steps, faults in WarmLoop():
            rng = Rng(seed)
            with Emitter() as out:
                ...

    After each iteration finishes cleanly, ``WarmLoop`` flushes ``sys.stdout``
    and ``sys.stderr`` and writes ``{"done":true}\\n`` to ``/dev/spock_seed``.

    When running outside ``--warm`` (cold WASI run or native Python), yields a
    single ``SeedRun(env_seed(), env_steps(default_steps), env_faults())``
    unless ``fallback_to_env=False``.
    """

    def __init__(
        self,
        path: str | os.PathLike[str] = WARM_SEED_PATH,
        *,
        default_steps: int = 100,
        fallback_to_env: bool = True,
        auto_flush: bool = True,
        update_env: bool = True,
        _reader: BinaryIO | None = None,
        _writer: BinaryIO | None = None,
    ) -> None:
        self._path = os.fspath(path)
        self._default_steps = int(default_steps)
        self._fallback_to_env = bool(fallback_to_env)
        self._auto_flush = bool(auto_flush)
        self._update_env = bool(update_env)
        if (_reader is None) != (_writer is None):
            raise ValueError("WarmLoop requires both _reader and _writer when injecting streams")
        self._injected_reader = _reader
        self._injected_writer = _writer
        self._is_warm = False
        self._seeds_completed = 0

    @classmethod
    def from_streams(
        cls,
        reader: BinaryIO,
        writer: BinaryIO,
        *,
        default_steps: int = 100,
        fallback_to_env: bool = False,
        auto_flush: bool = True,
        update_env: bool = True,
    ) -> WarmLoop:
        """Build a :class:`WarmLoop` over injected binary streams (for tests)."""
        return cls(
            default_steps=default_steps,
            fallback_to_env=fallback_to_env,
            auto_flush=auto_flush,
            update_env=update_env,
            _reader=reader,
            _writer=writer,
        )

    @property
    def is_warm(self) -> bool:
        """``True`` if seeds were dispatched over ``/dev/spock_seed``."""
        return self._is_warm

    @property
    def seeds_completed(self) -> int:
        """Number of seeds completed by this loop."""
        return self._seeds_completed

    def _flush_stdio(self) -> None:
        if not self._auto_flush:
            return
        sys.stdout.flush()
        sys.stderr.flush()

    def _apply_env(self, run: SeedRun) -> None:
        if not self._update_env:
            return
        os.environ["SPOCK_SEED"] = str(run.seed)
        os.environ["SPOCK_STEPS"] = str(run.steps)
        os.environ["SPOCK_FAULTS"] = json.dumps(run.faults, separators=(",", ":"))

    def _yield_env_fallback(self) -> Iterator[SeedRun]:
        if not self._fallback_to_env:
            return
        run = SeedRun(env_seed(), env_steps(self._default_steps), env_faults())
        self._apply_env(run)
        yield run
        self._flush_stdio()
        self._seeds_completed += 1

    def __iter__(self) -> Iterator[SeedRun]:
        owned: BinaryIO | None = None
        if self._injected_reader is not None and self._injected_writer is not None:
            reader = self._injected_reader
            writer = self._injected_writer
        else:
            try:
                owned = open(self._path, "r+b", buffering=0)  # noqa: SIM115
            except OSError:
                yield from self._yield_env_fallback()
                return
            reader = owned
            writer = owned

        seen_any = False
        try:
            while True:
                raw = _read_line(reader)
                if not raw:
                    break
                text = raw.decode("utf-8").strip()
                if not text:
                    continue
                req = json.loads(text)
                if not isinstance(req, Mapping):
                    raise ValueError(f"spock_seed expected JSON object, got {type(req).__name__}")
                raw_faults = req.get("faults")
                faults = dict(raw_faults) if isinstance(raw_faults, Mapping) else {}
                run = SeedRun(
                    seed=int(req.get("seed", 0)),
                    steps=int(req.get("steps", self._default_steps)),
                    faults=faults,
                )
                seen_any = True
                self._is_warm = True
                self._apply_env(run)
                yield run
                self._flush_stdio()
                _write_all(writer, b'{"done":true}\n')
                self._seeds_completed += 1
        finally:
            if owned is not None:
                owned.close()

        if not seen_any:
            yield from self._yield_env_fallback()

    def run(self, fn: Callable[[int, int, dict[str, Any]], Any]) -> int:
        """Execute ``fn(seed, steps, faults)`` for every dispatched seed."""
        for seed, steps, faults in self:
            fn(seed, steps, faults)
        return self._seeds_completed


# ---------------------------------------------------------------------------
# Rng: deterministic SplitMix64 PRNG
# ---------------------------------------------------------------------------


class Rng:
    """Deterministic SplitMix64 PRNG seeded from ``SPOCK_SEED`` or ``os.urandom``.

    Bit-for-bit identical to ``spock_trace::dst::Rng`` in Rust. When constructed
    with ``seed=None``, reads ``SPOCK_SEED`` from the environment if present,
    falling back to ``os.urandom(8)`` (which ``spock-dst-wasm`` intercepts
    deterministically via WASI ``random_get``).
    """

    def __init__(self, seed: int | None = None) -> None:
        if seed is None:
            raw = os.environ.get("SPOCK_SEED")
            if raw is not None:
                try:
                    seed = int(raw.strip())
                except ValueError:
                    seed = int.from_bytes(os.urandom(8), "little")
            else:
                seed = int.from_bytes(os.urandom(8), "little")
        self.seed: int = int(seed) & _MASK64
        self._state: int = (self.seed ^ _GAMMA) & _MASK64

    @classmethod
    def from_seed(cls, seed: int) -> Rng:
        """Construct an :class:`Rng` from an explicit 64-bit integer seed."""
        return cls(seed)

    @classmethod
    def from_env(cls) -> Rng:
        """Construct an :class:`Rng` from ``SPOCK_SEED`` (or ``os.urandom``)."""
        return cls(None)

    @classmethod
    def from_urandom(cls) -> Rng:
        """Construct an :class:`Rng` seeded from 8 bytes of ``os.urandom``."""
        return cls(int.from_bytes(os.urandom(8), "little"))

    def next_u64(self) -> int:
        """Return the next unsigned 64-bit pseudorandom integer."""
        self._state = (self._state + _GAMMA) & _MASK64
        z = self._state
        z = ((z ^ (z >> 30)) * _MUL1) & _MASK64
        z = ((z ^ (z >> 27)) * _MUL2) & _MASK64
        return (z ^ (z >> 31)) & _MASK64

    def next_u32(self) -> int:
        """Return the next unsigned 32-bit pseudorandom integer."""
        return self.next_u64() >> 32

    def next_float(self) -> float:
        """Return a uniform float in ``[0.0, 1.0)`` with 53 bits of precision."""
        return (self.next_u64() >> 11) * (1.0 / (1 << 53))

    def below(self, bound: int) -> int:
        """Return an integer in ``[0, bound)`` (returns ``0`` if ``bound <= 0``)."""
        if bound <= 0:
            return 0
        return self.next_u64() % bound

    def randrange(self, start: int, stop: int | None = None) -> int:
        """Return a random integer from ``range(start)`` or ``range(start, stop)``."""
        if stop is None:
            if start <= 0:
                raise ValueError("empty range for randrange()")
            return self.below(start)
        span = stop - start
        if span <= 0:
            raise ValueError("empty range for randrange()")
        return start + self.below(span)

    def randint(self, a: int, b: int) -> int:
        """Return a random integer ``N`` such that ``a <= N <= b``."""
        if a > b:
            raise ValueError(f"empty range for randint({a}, {b})")
        return a + self.below(b - a + 1)

    def chance(self, probability: float) -> bool:
        """Return ``True`` with probability ``probability`` in ``[0.0, 1.0]``."""
        if probability <= 0.0:
            return False
        if probability >= 1.0:
            return True
        return self.next_float() < probability

    def chance_pct(self, pct: int) -> bool:
        """Return ``True`` with probability ``pct / 100`` (matching Rust ``Rng::chance_pct``)."""
        return pct > 0 and (self.next_u64() % 100) < pct

    def choice(self, seq: Sequence[T]) -> T:
        """Choose a random element from a non-empty sequence."""
        if not seq:
            raise IndexError("cannot choose from an empty sequence")
        return seq[self.below(len(seq))]

    def shuffle(self, items: MutableSequence[T]) -> None:
        """In-place Fisher-Yates shuffle (matching Rust ``Rng::shuffle``)."""
        for i in range(len(items) - 1, 0, -1):
            j = self.below(i + 1)
            items[i], items[j] = items[j], items[i]

    def bytes(self, n: int) -> bytes:
        """Generate ``n`` deterministic pseudorandom bytes."""
        if n <= 0:
            return b""
        out = bytearray()
        while len(out) < n:
            out.extend(self.next_u64().to_bytes(8, "little"))
        return bytes(out[:n])


# ---------------------------------------------------------------------------
# Emitter: buffered JSONL trace emitter for `spock test` (`mode = dst`)
# ---------------------------------------------------------------------------


class Emitter:
    """Buffered JSONL trace emitter for ``spock test`` (``mode = dst``).

    Buffers encoded NDJSON lines and writes them in batches to minimize
    WASI ``fd_write`` boundary crossings. Supports use as a context manager
    to flush automatically::

        with Emitter() as out:
            out.init({"count": 0})
            out.step("State::inc", [1], {"count": 1})
    """

    def __init__(
        self,
        stream: TextIO | None = None,
        *,
        flush_every: int = 64,
        sanitize: bool = False,
    ) -> None:
        self._stream = stream
        self._flush_every = max(1, int(flush_every))
        self._sanitize = bool(sanitize)
        self._buf: list[str] = []

    @classmethod
    def stdout(cls, *, flush_every: int = 64, sanitize: bool = False) -> Emitter:
        """Create an :class:`Emitter` targeting ``sys.stdout``."""
        return cls(None, flush_every=flush_every, sanitize=sanitize)

    def _append(self, payload: Mapping[str, Any]) -> None:
        self._buf.append(json.dumps(payload, allow_nan=False, separators=(",", ":")) + "\n")
        if len(self._buf) >= self._flush_every:
            self.flush()

    def init(self, state: Any) -> Emitter:
        """Emit the initial state line (``{"state": ...}``)."""
        snap = _snapshot_state(state, "Emitter.init.state", sanitize=self._sanitize)
        self._append({"state": snap})
        return self

    def step(self, action: str, args: Sequence[Any] = (), state: Any = None) -> Emitter:
        """Emit a transition line (``{"action": ..., "args": [...], "state": ...}``)."""
        if not isinstance(action, str) or not action:
            raise ValueError(f"Emitter.step action must be a non-empty string, got {action!r}")
        args_snap = _snapshot_args(args, f"Emitter.step({action}).args", sanitize=self._sanitize)
        state_snap = _snapshot_state(state, f"Emitter.step({action}).state", sanitize=self._sanitize)
        self._append({"action": action, "args": args_snap, "state": state_snap})
        return self

    def step0(self, action: str, state: Any) -> Emitter:
        """Emit a zero-argument transition line."""
        return self.step(action, (), state)

    def observe(self, state: Any) -> Emitter:
        """Emit an unlabeled state observation (``{"state": ...}``)."""
        snap = _snapshot_state(state, "Emitter.observe.state", sanitize=self._sanitize)
        self._append({"state": snap})
        return self

    def flush(self) -> None:
        """Write all buffered lines to the underlying stream and flush it."""
        if not self._buf:
            return
        target = sys.stdout if self._stream is None else self._stream
        target.write("".join(self._buf))
        self._buf.clear()
        target.flush()

    def __enter__(self) -> Emitter:
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.flush()


# ---------------------------------------------------------------------------
# Spy: programmable monkeypatch spy context manager
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class SpyCall:
    """Record of a single invocation observed by :class:`Spy`."""

    args: tuple[Any, ...]
    kwargs: dict[str, Any]
    result: Any = None
    error: BaseException | None = None


class SpyAction:
    """Base class for scripted :class:`Spy` actions used in :meth:`Spy.sequence`."""


class _CallThroughAction(SpyAction):
    def __call__(self) -> _CallThroughAction:
        return self

    def __repr__(self) -> str:
        return "Spy.CallThrough"


@dataclass(frozen=True)
class _ReturnAction(SpyAction):
    value: Any


@dataclass(frozen=True)
class _RaiseAction(SpyAction):
    error: BaseException | type[BaseException]


@dataclass(frozen=True)
class _CallAction(SpyAction):
    fn: Callable[..., Any]


def _coerce_spy_action(item: Any) -> SpyAction:
    if isinstance(item, SpyAction):
        return item
    if item == "call_through":
        return Spy.CallThrough
    raise TypeError(
        f"unsupported Spy sequence action {item!r}; use Spy.CallThrough, "
        "Spy.Return(val), Spy.Raise(exc), or Spy.Call(fn)"
    )


def _instantiate_exc(exc: BaseException | type[BaseException]) -> BaseException:
    if isinstance(exc, BaseException):
        return exc
    if isinstance(exc, type) and issubclass(exc, BaseException):
        return exc()
    raise TypeError(f"expected an exception instance or class, got {exc!r}")


class Spy:
    """Programmable monkeypatch spy context manager.

    Monkeypatches ``setattr(target, attr, ...)`` for the duration of a ``with``
    block (restoring the original attribute or descriptor on exit), or wraps a
    standalone callable when ``attr`` is omitted.

    Example::

        with Spy(cache, "flush") as spy:
            spy.sequence(
                Spy.CallThrough,
                Spy.Raise(OSError("injected EIO")),
                Spy.Return(False),
            )
            cache.flush()  # calls real method
            ...
        assert len(spy.calls) >= 1
    """

    CallThrough: _CallThroughAction = _CallThroughAction()
    Return = _ReturnAction
    Raise = _RaiseAction
    Call = _CallAction

    def __init__(self, target: Any, attr: str | None = None) -> None:
        self._target = target
        self._attr = attr
        self._active = False
        self._had_own = False
        self._orig_raw: Any = None
        self._orig_callable: Callable[..., Any] | None = None
        self._default: SpyAction = Spy.CallThrough
        self._queue: deque[SpyAction] = deque()
        self.calls: list[SpyCall] = []

        if attr is None:
            if not callable(target):
                raise TypeError("Spy(fn) requires a callable when attr is None")
            self._orig_callable = target

    @property
    def call_count(self) -> int:
        return len(self.calls)

    def clear_calls(self) -> None:
        self.calls.clear()

    def call_through(self) -> Spy:
        """Set default behavior to invoke the original target (clears queued sequence)."""
        self._queue.clear()
        self._default = Spy.CallThrough
        return self

    def return_value(self, value: Any) -> Spy:
        """Set default behavior to return ``value`` (clears queued sequence)."""
        self._queue.clear()
        self._default = _ReturnAction(value)
        return self

    def raise_error(self, exc: BaseException | type[BaseException]) -> Spy:
        """Set default behavior to raise ``exc`` (clears queued sequence)."""
        _instantiate_exc(exc)  # validate eagerly
        self._queue.clear()
        self._default = _RaiseAction(exc)
        return self

    def sequence(self, *actions: Any) -> Spy:
        """Queue per-call scripted actions; falls back to the current default when exhausted.

        Accepts either varargs (``spy.sequence(Spy.CallThrough, Spy.Raise(OSError()))``)
        or a single iterable (``spy.sequence([...])``).
        """
        if len(actions) == 1 and isinstance(actions[0], Iterable) and not isinstance(
            actions[0], (str, bytes, SpyAction)
        ):
            items = list(actions[0])
        else:
            items = list(actions)
        coerced = [_coerce_spy_action(item) for item in items]
        self._queue = deque(coerced)
        return self

    def _invoke(self, *args: Any, **kwargs: Any) -> Any:
        action = self._queue.popleft() if self._queue else self._default
        try:
            if isinstance(action, _CallThroughAction):
                if self._orig_callable is None:
                    raise RuntimeError("Spy has no underlying callable to call through to")
                result = self._orig_callable(*args, **kwargs)
            elif isinstance(action, _ReturnAction):
                result = action.value
            elif isinstance(action, _RaiseAction):
                raise _instantiate_exc(action.error)
            elif isinstance(action, _CallAction):
                result = action.fn(*args, **kwargs)
            else:
                raise RuntimeError(f"unexpected Spy action: {action!r}")
        except BaseException as exc:
            self.calls.append(SpyCall(args=args, kwargs=dict(kwargs), result=None, error=exc))
            raise
        self.calls.append(SpyCall(args=args, kwargs=dict(kwargs), result=result, error=None))
        return result

    def __call__(self, *args: Any, **kwargs: Any) -> Any:
        return self._invoke(*args, **kwargs)

    def start(self) -> Spy:
        """Install the monkeypatch on ``target.<attr>``."""
        if self._attr is None or self._active:
            return self
        target = self._target
        attr = self._attr
        target_dict = getattr(target, "__dict__", None)
        self._had_own = isinstance(target_dict, Mapping) and attr in target_dict

        if isinstance(target, type):
            if self._had_own:
                self._orig_raw = target.__dict__[attr]
            else:
                self._orig_raw = getattr(target, attr)
            if isinstance(self._orig_raw, classmethod):
                orig_fn = self._orig_raw.__func__
                self._orig_callable = orig_fn

                def _cm(cls: type[Any], *args: Any, **kwargs: Any) -> Any:
                    return self._invoke(cls, *args, **kwargs)

                setattr(target, attr, classmethod(_cm))
            elif isinstance(self._orig_raw, staticmethod):
                orig_fn = self._orig_raw.__func__
                self._orig_callable = orig_fn

                def _sm(*args: Any, **kwargs: Any) -> Any:
                    return self._invoke(*args, **kwargs)

                setattr(target, attr, staticmethod(_sm))
            else:
                self._orig_callable = self._orig_raw

                def _method(*args: Any, **kwargs: Any) -> Any:
                    return self._invoke(*args, **kwargs)

                setattr(target, attr, _method)
        else:
            if self._had_own and target_dict is not None:
                self._orig_raw = target_dict[attr]
            self._orig_callable = getattr(target, attr)

            def _wrapper(*args: Any, **kwargs: Any) -> Any:
                return self._invoke(*args, **kwargs)

            setattr(target, attr, _wrapper)

        self._active = True
        return self

    def stop(self) -> None:
        """Restore the original attribute or descriptor on ``target.<attr>``."""
        if self._attr is None or not self._active:
            return
        if self._had_own:
            setattr(self._target, self._attr, self._orig_raw)
        else:
            delattr(self._target, self._attr)
        self._active = False

    def __enter__(self) -> Spy:
        return self.start()

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.stop()


# ---------------------------------------------------------------------------
# Barrier: deterministic cooperative race barrier for generators & coroutines
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class BarrierEvent:
    """Trace record emitted whenever a task arrives at a :class:`Barrier`."""

    task: Any
    label: str | None
    generation: int


class _ArriveToken:
    """Yield/await token returned by :meth:`Barrier.arrive`."""

    __slots__ = ("barrier", "label")

    def __init__(self, barrier: Barrier, label: str | None = None) -> None:
        self.barrier = barrier
        self.label = label

    def __await__(self) -> Generator[_ArriveToken, Any, int]:
        return (yield self)


class Barrier:
    """Deterministic cooperative race barrier for Python generators and coroutines.

    Synchronizes ``parties`` cooperative tasks at explicit race points without
    OS threads or event loops, making interleavings 100% deterministic under
    ``spock-dst-wasm`` and native Python.

    Works identically with generators (``yield barrier.arrive()``) and
    ``async def`` coroutines (``await barrier.arrive()``)::

        barrier = Barrier(parties=2, rng=rng)

        def worker(wid: int):
            val = state["x"]
            yield barrier.arrive(f"read:{wid}")
            state["x"] = val + 1
            return wid

        results = barrier.run([worker(1), worker(2)])
    """

    def __init__(self, parties: int, *, rng: Rng | None = None) -> None:
        if parties < 1:
            raise ValueError(f"Barrier parties must be >= 1, got {parties}")
        self._parties = int(parties)
        self._rng = rng
        self._generation = 0
        self._waiting = 0
        self.history: list[BarrierEvent] = []

    @property
    def parties(self) -> int:
        return self._parties

    @property
    def generation(self) -> int:
        return self._generation

    @property
    def waiting(self) -> int:
        return self._waiting

    def arrive(self, label: str | None = None) -> _ArriveToken:
        """Return a token to ``yield`` (generator) or ``await`` (coroutine) at the barrier."""
        return _ArriveToken(self, label)

    def reset(self) -> None:
        """Reset generation counter, waiting count, and recorded history."""
        self._generation = 0
        self._waiting = 0
        self.history.clear()

    def run(
        self,
        tasks: Sequence[Any] | Mapping[Any, Any],
        *,
        rng: Rng | None = None,
        max_steps: int = 100_000,
    ) -> Any:
        """Execute cooperative tasks deterministically until all complete.

        Accepts either a sequence of generators/coroutines (returning a ``list``
        of their return values in input order) or a mapping ``{name: task}``
        (returning a ``dict`` of return values).
        """
        picker = rng if rng is not None else (self._rng if self._rng is not None else Rng(0))

        is_mapping = isinstance(tasks, Mapping)
        if is_mapping:
            keys: list[Any] = list(tasks.keys())
            task_objs: dict[Any, Any] = {k: tasks[k] for k in keys}
        else:
            task_list = list(tasks)
            keys = list(range(len(task_list)))
            task_objs = dict(enumerate(task_list))

        ready: list[tuple[Any, Any]] = [(k, None) for k in keys]
        # Map barrier id -> (barrier, list[task_key])
        waiters: dict[int, tuple[Barrier, list[Any]]] = {}
        results: dict[Any, Any] = {}
        finished: set[Any] = set()
        steps = 0

        try:
            while len(finished) < len(keys):
                if not ready:
                    blocked = {
                        b_id: (b.parties, list(ws))
                        for b_id, (b, ws) in waiters.items()
                        if ws
                    }
                    raise BarrierDeadlockError(
                        f"cooperative tasks deadlocked at Barrier with waiting tasks: {blocked!r}"
                    )

                steps += 1
                if steps > max_steps:
                    raise RuntimeError(f"Barrier.run exceeded max_steps={max_steps}")

                idx = picker.below(len(ready))
                key, send_val = ready.pop(idx)
                task = task_objs[key]

                try:
                    yielded = task.send(send_val)
                except StopIteration as done:
                    results[key] = done.value
                    finished.add(key)
                    continue

                if isinstance(yielded, _ArriveToken):
                    bar = yielded.barrier
                    b_id = id(bar)
                    if b_id not in waiters:
                        waiters[b_id] = (bar, [])
                    _, wlist = waiters[b_id]
                    wlist.append(key)
                    bar._waiting = len(wlist)
                    bar.history.append(
                        BarrierEvent(task=key, label=yielded.label, generation=bar._generation)
                    )
                    if len(wlist) >= bar._parties:
                        bar._generation += 1
                        released = list(wlist)
                        wlist.clear()
                        bar._waiting = 0
                        picker.shuffle(released)
                        for rel_key in released:
                            ready.append((rel_key, bar._generation))
                else:
                    ready.append((key, None))
        finally:
            for bar, wlist in waiters.values():
                bar._waiting = 0
                wlist.clear()
            for key, task in task_objs.items():
                if key not in finished:
                    close = getattr(task, "close", None)
                    if callable(close):
                        close()

        if is_mapping:
            return {k: results[k] for k in keys}
        return [results[k] for k in keys]


__all__ = [
    "Barrier",
    "BarrierDeadlockError",
    "BarrierEvent",
    "CTL_PATH",
    "Ctl",
    "CtlError",
    "Emitter",
    "Intensity",
    "NetStats",
    "Rng",
    "SeedRun",
    "Spy",
    "SpyAction",
    "SpyCall",
    "VfsStats",
    "VirtualTime",
    "WARM_SEED_PATH",
    "WarmLoop",
    "env_faults",
    "env_seed",
    "env_steps",
]
