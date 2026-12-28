"""Stdio JSON driver helpers for `spock test` (`mode = drive`) and `spock trace drive`."""

from __future__ import annotations

import dataclasses
import inspect
import json
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, TextIO

from .trace import _is_dataclass_instance, _is_namedtuple, _snapshot_state


@dataclass(frozen=True)
class DriveContext:
    """Per-run metadata supplied by `spock test` / `spock trace drive` on `reset`."""

    run: int = 0
    seed: int = 0
    faults: Mapping[str, Any] = dataclasses.field(default_factory=dict)


ResetFn = Callable[..., Any]
StepFn = Callable[[str, list[Any]], Any]
StateExtractor = Callable[[Any], Any]


def strip_action_prefix(action: str) -> str:
    """Strip any `State::` / module qualifier from a Spock action name."""
    return action.rsplit("::", 1)[-1]


def _accepts_argument(fn: Callable[..., Any]) -> bool:
    try:
        sig = inspect.signature(fn)
    except (TypeError, ValueError):
        return True
    for param in sig.parameters.values():
        if param.kind in (
            inspect.Parameter.POSITIONAL_ONLY,
            inspect.Parameter.POSITIONAL_OR_KEYWORD,
            inspect.Parameter.VAR_POSITIONAL,
        ):
            return True
    return False


def _call_reset(fn: ResetFn, ctx: DriveContext) -> Any:
    if _accepts_argument(fn):
        return fn(ctx)
    return fn()


def _extract_object_state(obj: Any, state: StateExtractor | None) -> Any:
    if state is not None:
        return state(obj)
    snap_fn = getattr(obj, "snapshot", None)
    if callable(snap_fn):
        return snap_fn()
    if isinstance(obj, Mapping) or _is_dataclass_instance(obj) or _is_namedtuple(obj):
        return obj
    raise TypeError(
        f"spock-trace drive: cannot extract state from {type(obj).__name__}; "
        "define a .snapshot() method or pass state=..."
    )


def drive_stdio(
    reset: ResetFn,
    step: StepFn,
    *,
    stdin: TextIO | None = None,
    stdout: TextIO | None = None,
    sanitize: bool = True,
    strip_prefix: bool = True,
) -> int:
    """Run the `spock test` (`mode = drive`) line-delimited JSON stdio loop.

    Protocol (one JSON object per line):
      -> {"op":"reset","run":0,"seed":0,"faults":{}}   <- {"state":{...}}
      -> {"op":"step","action":"State::foo","args":[]} <- {"state":{...}}
      -> {"op":"quit"}                                  (exits 0)

    Exceptions raised by `reset` or `step` are caught and returned as
    `{"error": "..."}` so the persistent worker stays alive across runs and
    shrinking probes.
    """
    in_stream = sys.stdin if stdin is None else stdin
    out_stream = sys.stdout if stdout is None else stdout
    has_reset = False

    def _write(payload: Mapping[str, Any]) -> None:
        out_stream.write(json.dumps(payload, allow_nan=False, separators=(",", ":")) + "\n")
        out_stream.flush()

    for raw in in_stream:
        line = raw.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as exc:
            _write({"error": f"invalid JSON request: {exc}"})
            continue
        if not isinstance(req, Mapping):
            _write({"error": "request must be a JSON object"})
            continue

        op = req.get("op")
        if op == "quit":
            return 0
        if op == "reset":
            raw_faults = req.get("faults")
            faults: Mapping[str, Any] = dict(raw_faults) if isinstance(raw_faults, Mapping) else {}
            ctx = DriveContext(
                run=int(req.get("run", 0)),
                seed=int(req.get("seed", 0)),
                faults=faults,
            )
            try:
                raw_state = _call_reset(reset, ctx)
                snap = _snapshot_state(raw_state, "drive.reset", sanitize=sanitize)
                has_reset = True
            except Exception as exc:
                _write({"error": str(exc)})
                continue
            _write({"state": snap})
        elif op == "step":
            if not has_reset:
                _write({"error": "step received before reset"})
                continue
            raw_action = req.get("action")
            if not isinstance(raw_action, str) or not raw_action:
                _write({"error": f"invalid action: {raw_action!r}"})
                continue
            action = strip_action_prefix(raw_action) if strip_prefix else raw_action
            raw_args = req.get("args", [])
            if not isinstance(raw_args, Sequence) or isinstance(raw_args, (str, bytes, bytearray)):
                _write({"error": f"args must be a list, got {type(raw_args).__name__}"})
                continue
            args = list(raw_args)
            try:
                raw_state = step(action, args)
                snap = _snapshot_state(raw_state, f"drive.step({action})", sanitize=sanitize)
            except Exception as exc:
                _write({"error": str(exc)})
                continue
            _write({"state": snap})
        else:
            _write({"error": f"unknown op: {op!r}"})

    return 0


def drive_object(
    factory: Callable[..., Any],
    *,
    state: StateExtractor | None = None,
    actions: Mapping[str, Callable[..., Any]] | None = None,
    stdin: TextIO | None = None,
    stdout: TextIO | None = None,
    sanitize: bool = True,
    strip_prefix: bool = True,
) -> int:
    """Drive a stateful Python object class over the `mode = drive` JSON stdio protocol.

    On each `reset`, calls `factory(ctx)` (or `factory()` if it takes no arguments)
    to construct a fresh system instance, then returns `state(instance)` (defaulting
    to `instance.snapshot()`).

    On each `step`, dispatches `action` (with `State::` stripped by default) via
    `actions[action](instance, *args)` if provided, otherwise `getattr(instance, action)(*args)`,
    and returns the post-step state snapshot.
    """
    current: list[Any] = [None]
    action_map = dict(actions) if actions is not None else None

    def _reset(ctx: DriveContext) -> Any:
        instance = _call_reset(factory, ctx)
        current[0] = instance
        return _extract_object_state(instance, state)

    def _step(action: str, args: list[Any]) -> Any:
        instance = current[0]
        if action_map is not None:
            handler = action_map.get(action)
            if handler is None:
                raise KeyError(f"unknown action: {action}")
            result = handler(instance, *args)
        else:
            if action.startswith("_"):
                raise ValueError(f"disallowed private action: {action}")
            method = getattr(instance, action, None)
            if not callable(method):
                raise AttributeError(f"unknown action {action!r} on {type(instance).__name__}")
            result = method(*args)
        if state is None and result is not None and (
            isinstance(result, Mapping) or _is_dataclass_instance(result) or _is_namedtuple(result)
        ):
            return result
        return _extract_object_state(instance, state)

    return drive_stdio(
        _reset,
        _step,
        stdin=stdin,
        stdout=stdout,
        sanitize=sanitize,
        strip_prefix=strip_prefix,
    )
