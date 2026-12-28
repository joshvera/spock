"""Pytest plugin entry point (`pytest11`) providing `@pytest.mark.spock` and `spock`."""

from __future__ import annotations

import logging
import os
from collections.abc import Generator, Mapping, Sequence
from pathlib import Path
from typing import Any

import pytest
from spock_trace import (
    CoverageTracker,
    LogMapper,
    Recorder,
    Trace,
    TraceReport,
    assert_conforms,
    check_trace,
)


def _resolve_spec_path(spec: str | Path, item_path: Path | None) -> Path:
    raw = Path(spec).expanduser()
    if raw.is_absolute() or raw.exists():
        return raw.resolve()
    if item_path is not None:
        candidate = (item_path.parent / raw).resolve()
        if candidate.exists():
            return candidate
    return raw


def _configured_spock_bin(config: pytest.Config) -> str | None:
    cli = config.getoption("--spock-bin", default=None)
    if cli:
        return str(cli)
    ini = config.getini("spock_bin")
    if ini:
        return str(ini)
    return os.environ.get("SPOCK_BIN")


def _configured_spock_daemon(config: pytest.Config) -> bool | None:
    if config.getoption("--spock-daemon", default=False):
        return True
    if config.getoption("--no-spock-daemon", default=False):
        return False
    ini = str(config.getini("spock_daemon") or "").strip().lower()
    if ini in ("1", "true", "yes", "on"):
        return True
    if ini in ("0", "false", "no", "off"):
        return False
    return None


def _configured_spock_socket(config: pytest.Config) -> str | None:
    cli = config.getoption("--spock-socket", default=None)
    if cli:
        return str(cli)
    ini = config.getini("spock_socket")
    if ini:
        return str(ini)
    return None


def _register_recorder(item: pytest.Item, rec: Recorder) -> None:
    recorders: list[Recorder] | None = getattr(item, "_spock_recorders", None)
    if recorders is None:
        recorders = []
        item._spock_recorders = recorders  # type: ignore[attr-defined]
    recorders.append(rec)


class SpockFixture:
    """Test-facing helper exposed by the `spock` (and `spock_trace`) pytest fixture
    when `@pytest.mark.spock` is not applied to the test.
    """

    def __init__(
        self,
        request: pytest.FixtureRequest,
        spock_bin: str | None,
        coverage: CoverageTracker,
        *,
        daemon: bool | None = None,
        socket: str | Path | None = None,
    ) -> None:
        self._request = request
        self.spock_bin = spock_bin
        self.coverage = coverage
        self.daemon = daemon
        self.socket = socket

    def expect(
        self,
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
        timeout: float = 30.0,
        loggers: str | Sequence[str] | None = None,
        log_level: int = logging.DEBUG,
        log_mapper: LogMapper | None = None,
        track_coverage: bool = True,
        sanitize: bool = True,
        daemon: bool | None = None,
        socket: str | Path | None = None,
    ) -> Recorder:
        """Start a trace Recorder that automatically verifies when the test passes.

        Strict coverage defaults (`require_all_actions=True`, `require_all_fields=True`,
        `max_stutters=0`) are enabled automatically. Pass `partial=True` or
        `fields=False` to relax them.
        """
        resolved = _resolve_spec_path(spec, getattr(self._request.node, "path", None))
        rec = Recorder(
            resolved,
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
            spock_bin=self.spock_bin,
            timeout=timeout,
            coverage=self.coverage if track_coverage else None,
            loggers=loggers,
            log_level=log_level,
            log_mapper=log_mapper,
            sanitize=sanitize,
            daemon=self.daemon if daemon is None else daemon,
            socket=self.socket if socket is None else socket,
        )
        rec.start()
        _register_recorder(self._request.node, rec)
        return rec

    def trace(self, initial_state: Any = None, *, sanitize: bool = False) -> Trace:
        return Trace(initial_state, sanitize=sanitize)

    def check(
        self,
        trace: Trace | str,
        spec: str | Path,
        *,
        model: str | None = None,
        root: str | Path | None = None,
        max_states: int | None = None,
        timeout: float = 30.0,
        require_all_actions: bool = False,
        require_actions: Sequence[str] = (),
        require_all_fields: bool = False,
        require_fields: Sequence[str] = (),
        max_stutters: int | None = None,
        track_coverage: bool = True,
        daemon: bool | None = None,
        socket: str | Path | None = None,
    ) -> TraceReport:
        resolved = _resolve_spec_path(spec, getattr(self._request.node, "path", None))
        return check_trace(
            trace,
            resolved,
            model=model,
            root=root,
            spock_bin=self.spock_bin,
            max_states=max_states,
            timeout=timeout,
            require_all_actions=require_all_actions,
            require_actions=require_actions,
            require_all_fields=require_all_fields,
            require_fields=require_fields,
            max_stutters=max_stutters,
            coverage=self.coverage if track_coverage else None,
            daemon=self.daemon if daemon is None else daemon,
            socket=self.socket if socket is None else socket,
        )

    def assert_conforms(
        self,
        trace: Trace | str,
        spec: str | Path,
        *,
        model: str | None = None,
        root: str | Path | None = None,
        max_states: int | None = None,
        timeout: float = 30.0,
        partial: bool = False,
        fields: bool = True,
        actions: bool = True,
        require_all_actions: bool | None = None,
        require_actions: Sequence[str] = (),
        require_all_fields: bool | None = None,
        require_fields: Sequence[str] = (),
        max_stutters: int | None = None,
        track_coverage: bool = True,
        daemon: bool | None = None,
        socket: str | Path | None = None,
    ) -> TraceReport:
        __tracebackhide__ = True
        resolved = _resolve_spec_path(spec, getattr(self._request.node, "path", None))
        return assert_conforms(
            trace,
            resolved,
            model=model,
            root=root,
            spock_bin=self.spock_bin,
            max_states=max_states,
            timeout=timeout,
            partial=partial,
            fields=fields,
            actions=actions,
            require_all_actions=require_all_actions,
            require_actions=require_actions,
            require_all_fields=require_all_fields,
            require_fields=require_fields,
            max_stutters=max_stutters,
            coverage=self.coverage if track_coverage else None,
            daemon=self.daemon if daemon is None else daemon,
            socket=self.socket if socket is None else socket,
        )


# Backwards-compatible alias
SpockTraceHelper = SpockFixture


def pytest_addoption(parser: pytest.Parser) -> None:
    group = parser.getgroup("spock")
    group.addoption(
        "--spock-bin",
        action="store",
        default=None,
        help="Path to the `spock` executable (defaults to SPOCK_BIN or PATH).",
    )
    group.addoption(
        "--spock-daemon",
        action="store_true",
        default=False,
        help="Submit `spock trace` checks to `spockd` (--daemon) for warm JIT reuse.",
    )
    group.addoption(
        "--no-spock-daemon",
        action="store_true",
        default=False,
        help="Force local `spock trace` execution (--no-daemon).",
    )
    group.addoption(
        "--spock-socket",
        action="store",
        default=None,
        help="Override the `spockd` Unix domain socket path (--socket).",
    )
    parser.addini(
        "spock_bin",
        help="Default path to the `spock` executable.",
        default="",
    )
    parser.addini(
        "spock_daemon",
        help="Default `spockd` opt-in ('true'/'false').",
        default="",
    )
    parser.addini(
        "spock_socket",
        help="Default `spockd` Unix domain socket path.",
        default="",
    )


def pytest_configure(config: pytest.Config) -> None:
    config.addinivalue_line(
        "markers",
        "spock(spec, *, model=None, init=None, partial=False, fields=True, "
        "loggers=None, log_mapper=None, ...): record and verify trace conformance against a Spock model.",
    )


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_call(item: pytest.Item) -> Generator[None, None, None]:
    __tracebackhide__ = True
    outcome = yield
    recorders: list[Recorder] = list(getattr(item, "_spock_recorders", ()))
    if not recorders:
        return
    for rec in recorders:
        rec.close()
    if outcome.excinfo is not None:
        return
    try:
        for rec in recorders:
            if rec.spec is not None and not getattr(rec, "_spock_verified", False):
                rec._spock_verified = True  # type: ignore[attr-defined]
                rec.assert_conforms()
    except BaseException as err:
        outcome.force_exception(err)


def _recorder_from_marker(
    marker: pytest.Mark,
    request: pytest.FixtureRequest,
    spock_bin: str | None,
    coverage: CoverageTracker,
    *,
    daemon: bool | None = None,
    socket: str | Path | None = None,
) -> Recorder:
    kwargs: dict[str, Any] = dict(marker.kwargs)
    args = marker.args

    if len(args) >= 1:
        spec = args[0]
    elif "spec" in kwargs:
        spec = kwargs.pop("spec")
    else:
        raise pytest.UsageError("@pytest.mark.spock requires a spec path as its first argument or spec=...")

    if len(args) >= 2 and "model" not in kwargs:
        kwargs["model"] = args[1]
    if len(args) > 2:
        raise pytest.UsageError("@pytest.mark.spock accepts at most 2 positional arguments (spec, model)")

    track_coverage = bool(kwargs.pop("track_coverage", True))
    resolved = _resolve_spec_path(spec, getattr(request.node, "path", None))

    return Recorder(
        resolved,
        spock_bin=kwargs.pop("spock_bin", spock_bin),
        coverage=coverage if track_coverage else None,
        daemon=kwargs.pop("daemon", daemon),
        socket=kwargs.pop("socket", socket),
        **kwargs,
    )


@pytest.fixture(scope="session")
def spock_coverage() -> CoverageTracker:
    return CoverageTracker()


@pytest.fixture(autouse=True)
def _spock_marker_recorder(
    request: pytest.FixtureRequest,
    pytestconfig: pytest.Config,
    spock_coverage: CoverageTracker,
) -> Generator[Recorder | None, None, None]:
    marker = request.node.get_closest_marker("spock")
    if marker is None:
        yield None
        return

    rec = _recorder_from_marker(
        marker,
        request,
        _configured_spock_bin(pytestconfig),
        spock_coverage,
        daemon=_configured_spock_daemon(pytestconfig),
        socket=_configured_spock_socket(pytestconfig),
    )
    rec.start()
    _register_recorder(request.node, rec)
    try:
        yield rec
    finally:
        rec.close()


@pytest.fixture
def spock(
    request: pytest.FixtureRequest,
    pytestconfig: pytest.Config,
    _spock_marker_recorder: Recorder | None,
    spock_coverage: CoverageTracker,
) -> Generator[Recorder | SpockFixture, None, None]:
    if _spock_marker_recorder is not None:
        yield _spock_marker_recorder
        return

    helper = SpockFixture(
        request=request,
        spock_bin=_configured_spock_bin(pytestconfig),
        coverage=spock_coverage,
        daemon=_configured_spock_daemon(pytestconfig),
        socket=_configured_spock_socket(pytestconfig),
    )
    try:
        yield helper
    finally:
        for rec in getattr(request.node, "_spock_recorders", ()):
            rec.close()


@pytest.fixture
def spock_trace(
    request: pytest.FixtureRequest,
    pytestconfig: pytest.Config,
    spock_coverage: CoverageTracker,
) -> Generator[SpockFixture, None, None]:
    helper = SpockFixture(
        request=request,
        spock_bin=_configured_spock_bin(pytestconfig),
        coverage=spock_coverage,
        daemon=_configured_spock_daemon(pytestconfig),
        socket=_configured_spock_socket(pytestconfig),
    )
    try:
        yield helper
    finally:
        for rec in getattr(request.node, "_spock_recorders", ()):
            rec.close()
