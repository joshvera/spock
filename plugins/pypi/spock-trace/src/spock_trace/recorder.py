"""Zero-annotation logging/callback bridges, async context scoping, and Recorder."""

from __future__ import annotations

import contextvars
import logging
import threading
import uuid
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .coverage import CoverageTracker
from .runner import TraceReport, assert_conforms, check_trace, resolve_strict_coverage
from .trace import Trace, sanitize_state

_ACTIVE_RECORDER: contextvars.ContextVar[Recorder | None] = contextvars.ContextVar(
    "spock_active_recorder", default=None
)

# Standard attributes present on every Python logging.LogRecord so we can extract
# only user-supplied `extra={...}` fields cleanly.
_STANDARD_LOG_ATTRS: frozenset[str] = frozenset(
    logging.LogRecord("x", logging.INFO, "", 0, "", (), None).__dict__.keys()
) | {"message", "asctime", "taskName"}


@dataclass(frozen=True)
class TraceEvent:
    """Normalized trace event returned by a log or callback mapper."""

    kind: str  # "init" | "step" | "observe"
    action: str | None = None
    state: Any = None
    args: Sequence[Any] | None = None


LogMapper = Callable[[logging.LogRecord], TraceEvent | tuple[Any, ...] | Mapping[str, Any] | None]
EventMapper = Callable[..., TraceEvent | tuple[Any, ...] | Mapping[str, Any] | None]


def current_recorder() -> Recorder | None:
    """Return the active context-scoped Recorder, or None outside a Spock block."""
    return _ACTIVE_RECORDER.get()


def emit_init(state: Any) -> None:
    """Emit an initial state observation to the active Recorder (no-op in prod)."""
    rec = _ACTIVE_RECORDER.get()
    if rec is not None:
        rec.init(state)


def emit_step(action: str, state: Any = None, args: Sequence[Any] | None = None) -> None:
    """Emit a named action step and post-state to the active Recorder (no-op in prod)."""
    rec = _ACTIVE_RECORDER.get()
    if rec is not None:
        rec.step(action, state, args)


def emit_observe(state: Any) -> None:
    """Emit an unlabeled state observation to the active Recorder (no-op in prod)."""
    rec = _ACTIVE_RECORDER.get()
    if rec is not None:
        rec.observe(state)


def _normalize_mapped_event(raw: Any) -> TraceEvent | None:
    if raw is None:
        return None
    if isinstance(raw, TraceEvent):
        return raw
    if isinstance(raw, tuple):
        if len(raw) == 0:
            return None
        kind = str(raw[0])
        if kind in ("init", "observe"):
            state = raw[1] if len(raw) > 1 else {}
            return TraceEvent(kind=kind, state=state)
        if kind == "step":
            if len(raw) < 2:
                raise ValueError("spock-trace: ('step', action, ...) tuple requires an action name")
            action = str(raw[1])
            state = raw[2] if len(raw) > 2 else {}
            args = raw[3] if len(raw) > 3 else None
            return TraceEvent(kind="step", action=action, state=state, args=args)
        raise ValueError(f"spock-trace: unknown event kind {kind!r}")
    if isinstance(raw, Mapping):
        kind = str(raw.get("kind", "step" if "action" in raw else "observe"))
        action = raw.get("action")
        return TraceEvent(
            kind=kind,
            action=str(action) if action is not None else None,
            state=raw.get("state", {}),
            args=raw.get("args"),
        )
    raise TypeError(f"spock-trace: unsupported mapper result type {type(raw).__name__}")


def _extract_log_extras(record: logging.LogRecord) -> dict[str, Any]:
    return {
        key: value
        for key, value in record.__dict__.items()
        if key not in _STANDARD_LOG_ATTRS and not key.startswith("_")
    }


class SpockLogHandler(logging.Handler):
    """Stdlib `logging.Handler` that feeds structured or mapped log records into a Recorder.

    By default, extracts user `extra={...}` fields, auto-sanitizes non-JSON
    objects (sockets, exceptions, framework objects), and maps:
    - `msg == "init"` (or `msg == "start"` on line 1) -> `rec.init(state)`
    - `msg == "observe"` or `msg == ""` -> `rec.observe(state)`
    - `msg == "step"` (reading `extra["action"]`) -> `rec.step(action, state, args)`
    - any other message -> `rec.step(msg, state, args)`

    Pass `mapper=fn` to translate human-prose log lines from existing libraries
    (e.g. Locust, Dramatiq, httpcore, Celery) into Spock events.
    """

    def __init__(
        self,
        recorder: Recorder,
        *,
        level: int = logging.DEBUG,
        mapper: LogMapper | None = None,
    ) -> None:
        super().__init__(level=level)
        self._recorder = recorder
        self._mapper = mapper

    def emit(self, record: logging.LogRecord) -> None:
        if self._recorder.closed:
            return
        try:
            if self._mapper is not None:
                event = _normalize_mapped_event(self._mapper(record))
                if event is not None:
                    self._recorder._record_event(event)
                return

            extras = _extract_log_extras(record)
            msg = record.getMessage()

            explicit_kind = extras.pop("spock_kind", None)
            explicit_action = extras.pop("spock_action", None)
            explicit_args = extras.pop("spock_args", None)
            explicit_state = extras.pop("spock_state", None)

            args = explicit_args if explicit_args is not None else extras.pop("args", None)
            if explicit_state is not None:
                state = sanitize_state(explicit_state)
            elif "state" in extras and isinstance(extras["state"], Mapping):
                state = sanitize_state(extras["state"])
            else:
                state_fields = {k: v for k, v in extras.items() if k != "action"}
                state = sanitize_state(state_fields)

            if explicit_kind == "init" or msg == "init":
                self._recorder.init(state)
            elif msg == "start" and len(self._recorder.trace) == 0:
                self._recorder.init(state)
            elif explicit_kind == "observe" or msg in ("observe", ""):
                self._recorder.observe(state)
            elif explicit_kind == "step" or msg == "step":
                action = explicit_action or extras.get("action")
                if action:
                    self._recorder.step(str(action), state, args)
                else:
                    self._recorder.observe(state)
            else:
                action = explicit_action or msg
                self._recorder.step(str(action), state, args)
        except Exception:
            self.handleError(record)


class Recorder:
    """Thread-safe and async-safe trace recorder with logging & callback bridges.

    Use directly, as a context manager (`with spock_trace.expect(...) as rec:`),
    as an async context manager (`async with spock_trace.expect(...) as rec:`),
    or via `@pytest.mark.spock` / the `spock` fixture in `pytest-spock`.
    """

    def __init__(
        self,
        spec: str | Path | None = None,
        *,
        model: str | None = None,
        init: Any = None,
        partial: bool = False,
        fields: bool = True,
        actions: bool = True,
        require_all_actions: bool | None = None,
        require_actions: Sequence[str] = (),
        require_all_fields: bool | None = None,
        require_fields: Sequence[str] = (),
        max_stutters: int | None = None,
        max_states: int | None = None,
        root: str | Path | None = None,
        spock_bin: str | Path | None = None,
        timeout: float = 30.0,
        coverage: CoverageTracker | None = None,
        loggers: str | Sequence[str] | None = None,
        log_level: int = logging.DEBUG,
        log_mapper: LogMapper | None = None,
        sanitize: bool = True,
        daemon: bool | None = None,
        socket: str | Path | None = None,
    ) -> None:
        self.spec = Path(spec) if spec is not None else None
        self.model = model
        self.partial = partial
        self.fields = fields
        self.actions = actions
        self.actions_only = not fields
        self.require_all_actions = require_all_actions
        self.require_actions = tuple(require_actions)
        self.require_all_fields = require_all_fields
        self.require_fields = tuple(require_fields)
        self.max_stutters = max_stutters
        self.max_states = max_states
        self.root = root
        self.spock_bin = spock_bin
        self.timeout = timeout
        self.coverage = coverage
        self.daemon = daemon
        self.socket = socket
        self._log_level = log_level
        self._log_mapper = log_mapper
        if isinstance(loggers, str):
            self._configured_loggers: tuple[str, ...] = (loggers,)
        elif loggers is not None:
            self._configured_loggers = tuple(loggers)
        else:
            self._configured_loggers = ()

        self.trace = Trace(sanitize=sanitize)
        self._lock = threading.Lock()
        self._closed = False
        self._ctx_token: contextvars.Token[Recorder | None] | None = None
        self._attached_loggers: list[tuple[logging.Logger, logging.Handler, int]] = []

        if init is not None:
            self.init(init)

    @property
    def closed(self) -> bool:
        with self._lock:
            return self._closed

    def start(self) -> Recorder:
        """Activate contextvars scoping and attach any configured named loggers."""
        if self._ctx_token is None:
            self._ctx_token = _ACTIVE_RECORDER.set(self)
        for logger_name in self._configured_loggers:
            self.attach_logger(logger_name, level=self._log_level, mapper=self._log_mapper)
        return self

    def close(self) -> None:
        """Stop recording, detach attached loggers, and restore logger levels & context."""
        with self._lock:
            self._closed = True
            attached = list(self._attached_loggers)
            self._attached_loggers.clear()
        for logger_obj, handler, prev_level in reversed(attached):
            logger_obj.removeHandler(handler)
            logger_obj.setLevel(prev_level)
        if self._ctx_token is not None:
            _ACTIVE_RECORDER.reset(self._ctx_token)
            self._ctx_token = None

    def init(self, state: Any) -> Recorder:
        """Record the initial state observation (empty `{}` in action-only mode)."""
        if self.closed:
            return self
        payload = {} if (self.actions_only or state is None) else state
        self.trace.init(payload)
        return self

    def step(
        self,
        action: str,
        state: Any = None,
        args: Sequence[Any] | None = None,
    ) -> Recorder:
        """Record a named action and post-state (empty `{}` in action-only mode)."""
        if self.closed:
            return self
        payload = {} if (self.actions_only or state is None) else state
        self.trace.step(action, payload, args)
        return self

    def observe(self, state: Any) -> Recorder:
        """Record an unlabeled state observation."""
        if self.closed:
            return self
        payload = {} if (self.actions_only or state is None) else state
        self.trace.observe(payload)
        return self

    def _record_event(self, event: TraceEvent) -> None:
        if event.kind == "init":
            self.init(event.state)
        elif event.kind == "observe":
            self.observe(event.state)
        elif event.kind == "step":
            if not event.action:
                self.observe(event.state)
            else:
                self.step(event.action, event.state, event.args)
        else:
            raise ValueError(f"spock-trace: unknown TraceEvent kind {event.kind!r}")

    def handler(
        self,
        *,
        level: int | None = None,
        mapper: LogMapper | None = None,
    ) -> SpockLogHandler:
        """Return a `logging.Handler` backed by this Recorder."""
        return SpockLogHandler(
            self,
            level=self._log_level if level is None else level,
            mapper=self._log_mapper if mapper is None else mapper,
        )

    def logger(
        self,
        name: str | None = None,
        *,
        level: int | None = None,
        mapper: LogMapper | None = None,
        propagate: bool = False,
    ) -> logging.Logger:
        """Return an isolated `logging.Logger` wired to this Recorder (parallel-test safe)."""
        eff_level = self._log_level if level is None else level
        logger_name = name or f"spock_trace.rec.{uuid.uuid4().hex}"
        log = logging.Logger(logger_name, level=eff_level)
        log.propagate = propagate
        log.addHandler(self.handler(level=eff_level, mapper=mapper))
        return log

    def attach_logger(
        self,
        logger_or_name: str | logging.Logger,
        *,
        level: int | None = None,
        mapper: LogMapper | None = None,
    ) -> SpockLogHandler:
        """Attach a handler to a named logger and automatically restore it on `close()`."""
        eff_level = self._log_level if level is None else level
        log = logging.getLogger(logger_or_name) if isinstance(logger_or_name, str) else logger_or_name
        prev_level = log.level
        handler = self.handler(level=eff_level, mapper=mapper)
        if log.level == logging.NOTSET or log.level > eff_level:
            log.setLevel(eff_level)
        log.addHandler(handler)
        with self._lock:
            self._attached_loggers.append((log, handler, prev_level))
        return handler

    def callback(self, mapper: EventMapper) -> Callable[..., None]:
        """Wrap `mapper(*args, **kwargs)` into a synchronous event callback.

        Ideal for hook APIs such as `httpcore` sync `extensions={"trace": ...}`,
        Locust `environment.events`, or Celery signals.
        """

        def _cb(*args: Any, **kwargs: Any) -> None:
            if self.closed:
                return
            event = _normalize_mapped_event(mapper(*args, **kwargs))
            if event is not None:
                self._record_event(event)

        return _cb

    def async_callback(self, mapper: EventMapper) -> Callable[..., Awaitable[None]]:
        """Wrap `mapper(*args, **kwargs)` into an async event callback.

        Ideal for async hook APIs such as `httpcore.AsyncConnectionPool`
        `extensions={"trace": ...}`.
        """

        async def _acb(*args: Any, **kwargs: Any) -> None:
            if self.closed:
                return
            event = _normalize_mapped_event(mapper(*args, **kwargs))
            if event is not None:
                self._record_event(event)

        return _acb

    def check(self, spec: str | Path | None = None, *, model: str | None = None) -> TraceReport:
        """Run `spock trace` on the recorded trace with effective coverage options."""
        target_spec = spec if spec is not None else self.spec
        if target_spec is None:
            raise ValueError("spock-trace: spec path is required to check trace")
        eff_actions, eff_fields, eff_stutters = resolve_strict_coverage(
            partial=self.partial,
            fields=self.fields,
            actions=self.actions,
            require_all_actions=self.require_all_actions,
            require_all_fields=self.require_all_fields,
            max_stutters=self.max_stutters,
        )
        return check_trace(
            self.trace,
            target_spec,
            model=self.model if model is None else model,
            root=self.root,
            spock_bin=self.spock_bin,
            max_states=self.max_states,
            timeout=self.timeout,
            require_all_actions=eff_actions,
            require_actions=self.require_actions,
            require_all_fields=eff_fields,
            require_fields=self.require_fields,
            max_stutters=eff_stutters,
            coverage=self.coverage,
            daemon=self.daemon,
            socket=self.socket,
        )

    def assert_conforms(
        self,
        spec: str | Path | None = None,
        *,
        model: str | None = None,
    ) -> TraceReport:
        """Assert that the recorded trace conforms to the Spock model."""
        __tracebackhide__ = True
        target_spec = spec if spec is not None else self.spec
        if target_spec is None:
            raise ValueError("spock-trace: spec path is required to check trace")
        return assert_conforms(
            self.trace,
            target_spec,
            model=self.model if model is None else model,
            root=self.root,
            spock_bin=self.spock_bin,
            max_states=self.max_states,
            timeout=self.timeout,
            partial=self.partial,
            fields=self.fields,
            actions=self.actions,
            require_all_actions=self.require_all_actions,
            require_actions=self.require_actions,
            require_all_fields=self.require_all_fields,
            require_fields=self.require_fields,
            max_stutters=self.max_stutters,
            coverage=self.coverage,
            daemon=self.daemon,
            socket=self.socket,
        )

    def __enter__(self) -> Recorder:
        return self.start()

    def __exit__(self, exc_type: Any, exc_val: Any, exc_tb: Any) -> None:
        __tracebackhide__ = True
        self.close()
        if exc_type is None and self.spec is not None:
            self.assert_conforms()

    async def __aenter__(self) -> Recorder:
        return self.start()

    async def __aexit__(self, exc_type: Any, exc_val: Any, exc_tb: Any) -> None:
        __tracebackhide__ = True
        self.close()
        if exc_type is None and self.spec is not None:
            self.assert_conforms()


def expect(
    spec: str | Path,
    *,
    model: str | None = None,
    init: Any = None,
    partial: bool = False,
    fields: bool = True,
    actions: bool = True,
    require_all_actions: bool | None = None,
    require_actions: Sequence[str] = (),
    require_all_fields: bool | None = None,
    require_fields: Sequence[str] = (),
    max_stutters: int | None = None,
    max_states: int | None = None,
    root: str | Path | None = None,
    spock_bin: str | Path | None = None,
    timeout: float = 30.0,
    coverage: CoverageTracker | None = None,
    loggers: str | Sequence[str] | None = None,
    log_level: int = logging.DEBUG,
    log_mapper: LogMapper | None = None,
    sanitize: bool = True,
    daemon: bool | None = None,
    socket: str | Path | None = None,
) -> Recorder:
    """Create a Recorder context manager that verifies conformance on exit.

    Strict coverage defaults (`require_all_actions=True`, `require_all_fields=True`,
    `max_stutters=0`) are enabled by default. Pass `partial=True` or
    `fields=False` to relax them.
    """
    return Recorder(
        spec,
        model=model,
        init=init,
        partial=partial,
        fields=fields,
        actions=actions,
        require_all_actions=require_all_actions,
        require_actions=require_actions,
        require_all_fields=require_all_fields,
        require_fields=require_fields,
        max_stutters=max_stutters,
        max_states=max_states,
        root=root,
        spock_bin=spock_bin,
        timeout=timeout,
        coverage=coverage,
        loggers=loggers,
        log_level=log_level,
        log_mapper=log_mapper,
        sanitize=sanitize,
        daemon=daemon,
        socket=socket,
    )
