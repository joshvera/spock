"""Zero-dependency trace recorder, logging bridge, and `spock trace` verifier."""

from . import dst
from .coverage import CoverageResult, CoverageTracker
from .drive import DriveContext, drive_object, drive_stdio, strip_action_prefix
from .recorder import (
    EventMapper,
    LogMapper,
    Recorder,
    SpockLogHandler,
    TraceEvent,
    current_recorder,
    emit_init,
    emit_observe,
    emit_step,
    expect,
)
from .runner import (
    EXIT_FOR_KIND,
    SpockConformanceError,
    SpockProtocolError,
    TraceCoverage,
    TraceReport,
    assert_conforms,
    check_trace,
    find_spock_binary,
    resolve_strict_coverage,
)
from .trace import Trace, sanitize_state, sanitize_value

__all__ = [
    "CoverageResult",
    "CoverageTracker",
    "DriveContext",
    "EXIT_FOR_KIND",
    "EventMapper",
    "LogMapper",
    "Recorder",
    "SpockConformanceError",
    "SpockLogHandler",
    "SpockProtocolError",
    "Trace",
    "TraceCoverage",
    "TraceEvent",
    "TraceReport",
    "assert_conforms",
    "check_trace",
    "current_recorder",
    "drive_object",
    "drive_stdio",
    "dst",
    "emit_init",
    "emit_observe",
    "emit_step",
    "expect",
    "find_spock_binary",
    "resolve_strict_coverage",
    "sanitize_state",
    "sanitize_value",
    "strip_action_prefix",
]
