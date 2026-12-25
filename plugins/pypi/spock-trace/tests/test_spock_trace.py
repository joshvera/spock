from __future__ import annotations

import asyncio
import datetime
import io
import json
import logging
import threading
import uuid
from dataclasses import dataclass
from enum import Enum, IntEnum
from pathlib import Path
from typing import NamedTuple

import pytest

import spock_trace
from spock_trace import (
    CoverageTracker,
    DriveContext,
    SpockConformanceError,
    SpockProtocolError,
    Trace,
    TraceEvent,
    assert_conforms,
    check_trace,
    drive_object,
    drive_stdio,
    emit_init,
    emit_step,
    expect,
    sanitize_state,
)
from spock_trace.runner import _build_command

SPEC = Path(__file__).resolve().parent / "fixtures" / "stock_ledger.spock"


@dataclass
class Snap:
    free: int
    held: int


class SnapTuple(NamedTuple):
    free: int
    held: int


class LedgerWithLogging:
    """Zero Spock imports: uses only stdlib logging."""

    def __init__(self, free: int, logger: logging.Logger, *, drop_credit: bool = False) -> None:
        self.free = free
        self.held = 0
        self.logger = logger
        self.drop_credit = drop_credit
        self.logger.info("init", extra={"free": self.free, "held": self.held, "lock": threading.Lock()})

    def reserve(self) -> None:
        self.free -= 1
        self.held += 1
        self.logger.info("reserve", extra={"free": self.free, "held": self.held})

    def cancel(self) -> None:
        self.held -= 1
        if not self.drop_credit:
            self.free += 1
        self.logger.info("cancel", extra={"free": self.free, "held": self.held})


def test_expect_with_stdlib_logging_and_strict_defaults() -> None:
    with expect(SPEC, model="conserved") as rec:
        ledger = LedgerWithLogging(2, rec.logger())
        ledger.reserve()
        ledger.cancel()


def test_strict_defaults_fail_on_partial_and_show_hint() -> None:
    with pytest.raises(SpockConformanceError) as exc:
        with expect(SPEC, model="conserved") as rec:
            ledger = LedgerWithLogging(2, rec.logger())
            ledger.reserve()

    msg = str(exc.value)
    assert exc.value.report.exit_code == 16
    assert exc.value.report.kind == "coverage"
    assert "coverage errors:" in msg
    assert "State::cancel" in msg
    assert "hint: pass partial=True or fields=False" in msg


def test_partial_opt_out_and_fields_false_and_init_preseed() -> None:
    # partial=True allows missing actions
    with expect(SPEC, model="conserved", partial=True) as rec:
        ledger = LedgerWithLogging(2, rec.logger())
        ledger.reserve()

    # fields=False (action-only mode) + init pre-seed
    with expect(SPEC, model="conserved", fields=False, init={"free": 2, "held": 0}) as rec:
        rec.step("reserve", {"ignored": "field"})
        rec.step("cancel")
        assert rec.trace.lines()[0] == {"state": {}}
        assert rec.trace.lines()[1] == {"action": "reserve", "state": {}}


def test_divergence_rich_diagnostics() -> None:
    with pytest.raises(SpockConformanceError) as exc:
        with expect(SPEC, model="conserved") as rec:
            ledger = LedgerWithLogging(2, rec.logger(), drop_credit=True)
            ledger.reserve()
            ledger.cancel()

    msg = str(exc.value)
    assert exc.value.report.exit_code == 14
    assert exc.value.report.kind == "diverges"
    assert exc.value.report.line == 3
    assert "why:" in msg
    assert "spec expects 2, observed 1" in msg
    assert "trace:" in msg
    assert "3  x cancel" in msg
    assert "<-- diverges here" in msg


def test_invariant_violation_rich_diagnostics() -> None:
    with pytest.raises(SpockConformanceError) as exc:
        with expect(SPEC, model="lost_unit") as rec:
            ledger = LedgerWithLogging(2, rec.logger(), drop_credit=True)
            ledger.reserve()
            ledger.cancel()

    msg = str(exc.value)
    assert exc.value.report.exit_code == 12
    assert exc.value.report.kind == "invariant"
    assert exc.value.report.line == 3
    assert "State::conservation" in msg
    assert "trace:" in msg
    assert "<-- invariant violated" in msg


def test_attach_named_logger_restores_level_and_mapper() -> None:
    log_name = f"spock_trace.test_prose.{uuid.uuid4().hex}"
    logger = logging.getLogger(log_name)
    logger.setLevel(logging.WARNING)
    logger.propagate = False

    def map_prose(record: logging.LogRecord):
        msg = record.getMessage()
        if msg.startswith("started "):
            return ("init", {"free": 2, "held": 0})
        if msg == "reserved one unit":
            return ("step", "reserve", {"free": 1, "held": 1})
        if msg == "canceled one unit":
            return TraceEvent(kind="step", action="cancel", state={"free": 2, "held": 0})
        return None

    with expect(SPEC, model="conserved", loggers=[log_name], log_mapper=map_prose):
        assert logger.level == logging.DEBUG
        logger.debug("unrelated debug noise")
        logger.debug("started warehouse")
        logger.debug("reserved one unit")
        logger.debug("canceled one unit")

    assert logger.level == logging.WARNING
    assert len(logger.handlers) == 0


def test_exception_inside_expect_skips_spock_check() -> None:
    with pytest.raises(RuntimeError, match="boom"):
        with expect(SPEC, model="conserved") as rec:
            rec.init({"free": 2, "held": 0})
            raise RuntimeError("boom")


def test_dataclasses_namedtuples_and_immutability() -> None:
    t = Trace(Snap(2, 0))
    t.step("reserve", SnapTuple(1, 1), [])
    t.step("cancel", {"free": 2, "held": 0}, [])
    report = assert_conforms(t, SPEC, model="conserved")
    assert report.matches

    mutable = {"free": 2, "held": 0}
    t2 = Trace(mutable)
    mutable["free"] = 999
    assert t2.lines()[0]["state"]["free"] == 2

    with pytest.raises(ValueError):
        Trace({"free": float("nan")})
    with pytest.raises(ValueError):
        Trace({"free": float("inf")})
    with pytest.raises(ValueError):
        Trace({"bad": threading.Lock()})


def test_sanitize_state_drops_non_json_and_handles_cycles() -> None:
    class Mode(Enum):
        READY = "ready"

    class Level(IntEnum):
        HIGH = 3

    @dataclass
    class ComplexState:
        mode: Mode
        level: Level
        lock: object
        when: datetime.date
        path: Path

    cyclic: dict[str, object] = {"ok": 1}
    cyclic["self"] = cyclic

    cleaned = sanitize_state(
        {
            "snap": ComplexState(Mode.READY, Level.HIGH, threading.Lock(), datetime.date(2026, 1, 2), Path("/tmp/a")),
            "nan": float("nan"),
            "fn": lambda x: x,
            "exc": RuntimeError("x"),
            "cyclic": cyclic,
            "uid": uuid.UUID("12345678-1234-5678-1234-567812345678"),
            "tags": ["a", threading.Lock(), "b"],
        }
    )
    assert cleaned["snap"] == {"mode": "ready", "level": 3, "when": "2026-01-02", "path": "/tmp/a"}
    assert "nan" not in cleaned
    assert "fn" not in cleaned
    assert "exc" not in cleaned
    assert cleaned["cyclic"] == {"ok": 1}
    assert cleaned["uid"] == "12345678-1234-5678-1234-567812345678"
    assert cleaned["tags"] == ["a", "b"]


def test_async_contextvars_isolation_and_callbacks() -> None:
    async def run_one(bad: bool) -> None:
        async with expect(SPEC, model="conserved") as rec:
            cb = rec.async_callback(lambda name, st: ("step", name, st))
            emit_init({"free": 2, "held": 0})
            await asyncio.sleep(0)
            await cb("reserve", {"free": 1, "held": 1})
            await asyncio.sleep(0)
            if bad:
                emit_step("cancel", {"free": 1, "held": 0})
            else:
                emit_step("cancel", {"free": 2, "held": 0})

    async def main() -> None:
        results = await asyncio.gather(run_one(False), run_one(True), return_exceptions=True)
        assert results[0] is None
        assert isinstance(results[1], SpockConformanceError)
        assert results[1].report.line == 3

    asyncio.run(main())


def test_thread_safe_trace_and_coverage_tracker() -> None:
    tracker = CoverageTracker()

    def worker() -> None:
        t = Trace({"free": 2, "held": 0})
        t.step("reserve", {"free": 1, "held": 1}, [])
        t.step("cancel", {"free": 2, "held": 0}, [])
        assert_conforms(t, SPEC, model="conserved", coverage=tracker)

    threads = [threading.Thread(target=worker) for _ in range(4)]
    for th in threads:
        th.start()
    for th in threads:
        th.join()

    assert tracker.traces == 4
    res = tracker.check(require_all_actions=True, require_all_fields=True, max_stutters=0)
    assert res.ok


def test_missing_binary_and_empty_trace_raise_protocol_error() -> None:
    with pytest.raises(SpockProtocolError):
        check_trace(Trace({"free": 2, "held": 0}), SPEC, model="conserved", spock_bin="/nonexistent/spock")
    with pytest.raises(SpockProtocolError):
        check_trace(Trace(), SPEC, model="conserved")


def test_missing_spec_exit_150_raises_protocol_error_not_conformance_error() -> None:
    t = Trace({"free": 2, "held": 0})
    t.step("reserve", {"free": 1, "held": 1}, [])
    t.step("cancel", {"free": 2, "held": 0}, [])

    with pytest.raises(SpockProtocolError) as exc:
        assert_conforms(t, SPEC.parent / "does_not_exist.spock", model="conserved")
    assert exc.value.exit_code == 150
    assert not isinstance(exc.value, SpockConformanceError)


def test_coverage_tracker_zero_traces_does_not_vacuously_pass() -> None:
    tracker = CoverageTracker()
    res = tracker.check(require_all_actions=True, require_all_fields=True)
    assert not res.ok
    assert "no traces recorded" in res.message
    with pytest.raises(AssertionError, match="no traces recorded"):
        tracker.assert_coverage(require_all_actions=True)


def test_daemon_flags_and_spockd_opt_in() -> None:
    cmd_on = _build_command(Path("spock"), SPEC, model="conserved", daemon=True, socket="/tmp/spockd.sock")
    assert "--daemon" in cmd_on
    assert "--no-daemon" not in cmd_on
    assert cmd_on[cmd_on.index("--socket") + 1] == "/tmp/spockd.sock"

    cmd_off = _build_command(Path("spock"), SPEC, model="conserved", daemon=False)
    assert "--no-daemon" in cmd_off
    assert "--daemon" not in cmd_off

    t = Trace({"free": 2, "held": 0})
    t.step("reserve", {"free": 1, "held": 1}, [])
    t.step("cancel", {"free": 2, "held": 0}, [])
    report = assert_conforms(t, SPEC, model="conserved", daemon=True)
    assert report.matches


def test_drive_stdio_and_drive_object() -> None:
    seen_ctx: list[DriveContext] = []

    class MiniLedger:
        def __init__(self, ctx: DriveContext) -> None:
            seen_ctx.append(ctx)
            self.free = 2
            self.held = 0

        def snapshot(self) -> Snap:
            return Snap(self.free, self.held)

        def reserve(self, amount: int = 1) -> None:
            if self.free < amount:
                raise ValueError("insufficient free stock")
            self.free -= amount
            self.held += amount

        def cancel(self) -> None:
            if self.held <= 0:
                raise ValueError("nothing held")
            self.free += 1
            self.held -= 1

    requests = "\n".join(
        [
            json.dumps({"op": "step", "action": "State::reserve", "args": []}),
            json.dumps({"op": "reset", "run": 3, "seed": 42, "faults": {"drop": 10}}),
            json.dumps({"op": "step", "action": "State::reserve", "args": [1]}),
            json.dumps({"op": "step", "action": "State::reserve", "args": [2]}),
            json.dumps({"op": "step", "action": "State::cancel", "args": []}),
            json.dumps({"op": "bogus"}),
            json.dumps({"op": "quit"}),
        ]
    ) + "\n"
    out = io.StringIO()
    rc = drive_object(MiniLedger, stdin=io.StringIO(requests), stdout=out)
    assert rc == 0
    assert seen_ctx == [DriveContext(run=3, seed=42, faults={"drop": 10})]

    responses = [json.loads(line) for line in out.getvalue().splitlines()]
    assert "error" in responses[0]  # step before reset
    assert responses[1] == {"state": {"free": 2, "held": 0}}
    assert responses[2] == {"state": {"free": 1, "held": 1}}
    assert "insufficient free stock" in responses[3]["error"]
    assert responses[4] == {"state": {"free": 2, "held": 0}}
    assert "unknown op" in responses[5]["error"]

    # Functional drive_stdio with 0-arg reset and explicit step handler
    state = {"n": 0}
    out2 = io.StringIO()
    rc2 = drive_stdio(
        reset=lambda: state.update({"n": 0}) or dict(state),
        step=lambda act, args: state.update({"n": state["n"] + (args[0] if args else 1)}) or dict(state),
        stdin=io.StringIO(
            '{"op":"reset","run":0,"seed":0}\n'
            '{"op":"step","action":"State::inc","args":[5]}\n'
            '{"op":"quit"}\n'
        ),
        stdout=out2,
    )
    assert rc2 == 0
    assert [json.loads(line) for line in out2.getvalue().splitlines()] == [
        {"state": {"n": 0}},
        {"state": {"n": 5}},
    ]


def test_a_run_past_max_states_is_a_checker_report_not_a_protocol_error(tmp_path: Path) -> None:
    spec = tmp_path / "ticking.spock"
    spec.write_text("struct State { h: Int }\nimpl State {\n    action init() -> State { State { h: 0 } }\n    action tick(self) -> State { require self.h < 3; State { h: self.h + 1 } }\n    action next(self) -> State { self.tick() }\n}\nmodel m { init = State::init; next = State::next; deadlock = false; hidden = [State::tick]; }\n")
    report = check_trace("{}\n{}\n", spec, max_states=1)
    assert (report.exit_code, report.outcome["kind"], report.outcome["cause"]) == (20, "error", "budget")
