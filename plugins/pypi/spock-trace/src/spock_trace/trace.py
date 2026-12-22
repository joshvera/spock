"""Thread-safe trace recorder and JSON sanitizer for `spock trace` NDJSON input."""

from __future__ import annotations

import dataclasses
import datetime
import json
import math
import threading
import uuid
from collections.abc import Mapping, Sequence
from enum import Enum
from pathlib import Path
from typing import Any

_DROP = object()


def _is_namedtuple(obj: Any) -> bool:
    return isinstance(obj, tuple) and hasattr(obj, "_fields") and hasattr(obj, "_asdict")


def _is_dataclass_instance(obj: Any) -> bool:
    return dataclasses.is_dataclass(obj) and not isinstance(obj, type)


def _normalize_strict_value(value: Any, seen: set[int]) -> Any:
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError(f"non-finite float is not valid JSON: {value!r}")
        return value
    if isinstance(value, Enum):
        return _normalize_strict_value(value.value, seen)

    obj_id = id(value)
    if obj_id in seen:
        raise ValueError("circular reference in trace state")

    if _is_dataclass_instance(value):
        seen.add(obj_id)
        try:
            return {
                f.name: _normalize_strict_value(getattr(value, f.name), seen)
                for f in dataclasses.fields(value)
            }
        finally:
            seen.remove(obj_id)
    if _is_namedtuple(value):
        seen.add(obj_id)
        try:
            return {
                str(k): _normalize_strict_value(v, seen)
                for k, v in value._asdict().items()
            }
        finally:
            seen.remove(obj_id)
    if isinstance(value, Mapping):
        seen.add(obj_id)
        try:
            out: dict[str, Any] = {}
            for k, v in value.items():
                if isinstance(k, Enum) and isinstance(k.value, str):
                    key = k.value
                elif isinstance(k, str):
                    key = k
                else:
                    raise ValueError(f"JSON object keys must be strings, got {type(k).__name__}")
                out[key] = _normalize_strict_value(v, seen)
            return out
        finally:
            seen.remove(obj_id)
    if isinstance(value, (list, tuple)):
        seen.add(obj_id)
        try:
            return [_normalize_strict_value(item, seen) for item in value]
        finally:
            seen.remove(obj_id)

    raise ValueError(f"object of type {type(value).__name__} is not JSON serializable")


def sanitize_value(value: Any, _seen: set[int] | None = None) -> Any:
    """Convert arbitrary Python values into JSON-safe equivalents.

    Returns `None` for `None`, converts dataclasses, NamedTuples, Enums,
    datetimes, timedeltas, UUIDs, and Paths, and drops non-JSON-serializable
    values (locks, sockets, functions, framework objects, NaN/Inf, cycles).
    When called directly on a non-JSON value, returns `None`.
    """
    cleaned = _sanitize_inner(value, set() if _seen is None else _seen)
    return None if cleaned is _DROP else cleaned


def _sanitize_inner(value: Any, seen: set[int]) -> Any:
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else _DROP
    if isinstance(value, Enum):
        return _sanitize_inner(value.value, seen)
    if isinstance(value, (datetime.datetime, datetime.date)):
        return value.isoformat()
    if isinstance(value, datetime.timedelta):
        return value.total_seconds()
    if isinstance(value, (uuid.UUID, Path)):
        return str(value)

    obj_id = id(value)
    if obj_id in seen:
        return _DROP

    if _is_dataclass_instance(value):
        seen.add(obj_id)
        try:
            out: dict[str, Any] = {}
            for field in dataclasses.fields(value):
                try:
                    raw = getattr(value, field.name)
                except Exception:
                    continue
                cleaned = _sanitize_inner(raw, seen)
                if cleaned is not _DROP:
                    out[field.name] = cleaned
            return out
        finally:
            seen.remove(obj_id)

    if _is_namedtuple(value):
        seen.add(obj_id)
        try:
            out = {}
            for k, v in value._asdict().items():
                cleaned = _sanitize_inner(v, seen)
                if cleaned is not _DROP:
                    out[str(k)] = cleaned
            return out
        finally:
            seen.remove(obj_id)

    if isinstance(value, Mapping):
        seen.add(obj_id)
        try:
            out = {}
            for k, v in value.items():
                if isinstance(k, Enum) and isinstance(k.value, str):
                    key = k.value
                elif isinstance(k, str):
                    key = k
                else:
                    continue
                cleaned = _sanitize_inner(v, seen)
                if cleaned is not _DROP:
                    out[key] = cleaned
            return out
        finally:
            seen.remove(obj_id)

    if isinstance(value, (list, tuple, set, frozenset)):
        seen.add(obj_id)
        try:
            items: list[Any] = []
            for item in value:
                cleaned = _sanitize_inner(item, seen)
                if cleaned is not _DROP:
                    items.append(cleaned)
            return items
        finally:
            seen.remove(obj_id)

    return _DROP


def sanitize_state(state: Any) -> dict[str, Any]:
    """Sanitize a mapping, dataclass, or NamedTuple into a JSON-safe state dict.

    Non-JSON-encodable fields (locks, connections, requests, exceptions,
    functions, NaN/Inf, cyclic references) are silently dropped so raw
    logging extras and hook payloads never crash trace recording.
    """
    if state is None:
        return {}
    cleaned = _sanitize_inner(state, set())
    if isinstance(cleaned, dict):
        return cleaned
    return {}


def _snapshot_state(state: Any, label: str, *, sanitize: bool) -> dict[str, Any]:
    if state is None:
        return {}
    if sanitize:
        if not (isinstance(state, Mapping) or _is_dataclass_instance(state) or _is_namedtuple(state)):
            raise TypeError(f"spock-trace: {label} must be a mapping, dataclass, or NamedTuple")
        return sanitize_state(state)

    if not (isinstance(state, Mapping) or _is_dataclass_instance(state) or _is_namedtuple(state)):
        raise TypeError(f"spock-trace: {label} must be a mapping, dataclass, or NamedTuple")
    try:
        normalized = _normalize_strict_value(state, set())
        if not isinstance(normalized, dict):
            raise ValueError("state must serialize to a JSON object")
        json.dumps(normalized, allow_nan=False)
    except (TypeError, ValueError) as err:
        raise ValueError(f"spock-trace: {label} is not valid JSON: {err}") from err
    return normalized


def _snapshot_args(args: Sequence[Any], label: str, *, sanitize: bool) -> list[Any]:
    if isinstance(args, (str, bytes, bytearray)) or not isinstance(args, Sequence):
        raise TypeError(f"spock-trace: {label} must be a sequence")
    if sanitize:
        cleaned = _sanitize_inner(list(args), set())
        return cleaned if isinstance(cleaned, list) else []
    try:
        normalized = _normalize_strict_value(list(args), set())
        json.dumps(normalized, allow_nan=False)
    except (TypeError, ValueError) as err:
        raise ValueError(f"spock-trace: {label} is not valid JSON: {err}") from err
    return normalized


class Trace:
    """Thread-safe trace recorder for a single execution run.

    Every observation is snapshot-encoded to JSON immediately at record time so
    later mutations to caller objects cannot corrupt recorded history.
    Accepts mappings, dataclasses, and NamedTuples for state observations.
    """

    def __init__(self, initial_state: Any = None, *, sanitize: bool = False) -> None:
        self._lock = threading.Lock()
        self._sanitize = sanitize
        self._encoded: list[str] = []
        if initial_state is not None:
            self.init(initial_state)

    def init(self, state: Any) -> Trace:
        """Record the initial observed state. Must be the first record."""
        snap = _snapshot_state(state, "init.state", sanitize=self._sanitize)
        encoded = json.dumps({"state": snap}, allow_nan=False, separators=(",", ":"))
        with self._lock:
            if self._encoded:
                raise RuntimeError("spock-trace: init() must be called before any step or observe")
            self._encoded.append(encoded)
        return self

    def step(
        self,
        action: str,
        state: Any = None,
        args: Sequence[Any] | None = None,
    ) -> Trace:
        """Record a named action step and observed post-state."""
        if not isinstance(action, str) or not action:
            raise ValueError(f"spock-trace: action must be a non-empty string, got {action!r}")
        record: dict[str, Any] = {
            "action": action,
            "state": _snapshot_state(state, f"step({action}).state", sanitize=self._sanitize),
        }
        if args is not None:
            record["args"] = _snapshot_args(args, f"step({action}).args", sanitize=self._sanitize)
        encoded = json.dumps(record, allow_nan=False, separators=(",", ":"))
        with self._lock:
            self._encoded.append(encoded)
        return self

    def observe(self, state: Any) -> Trace:
        """Record an unlabeled state observation."""
        snap = _snapshot_state(state, "observe.state", sanitize=self._sanitize)
        encoded = json.dumps({"state": snap}, allow_nan=False, separators=(",", ":"))
        with self._lock:
            self._encoded.append(encoded)
        return self

    def lines(self) -> tuple[dict[str, Any], ...]:
        """Return an immutable snapshot of recorded trace lines."""
        with self._lock:
            raw = list(self._encoded)
        return tuple(json.loads(line) for line in raw)

    def __len__(self) -> int:
        with self._lock:
            return len(self._encoded)

    def to_ndjson(self) -> str:
        """Serialize the trace to newline-delimited JSON."""
        with self._lock:
            if not self._encoded:
                return ""
            return "\n".join(self._encoded) + "\n"
