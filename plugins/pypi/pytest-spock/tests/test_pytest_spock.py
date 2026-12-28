from __future__ import annotations

import io
import json
import logging
import uuid
from pathlib import Path

import pytest

from pytest_spock import (
    CoverageTracker,
    SpockConformanceError,
    SpockProtocolError,
    Trace,
    assert_conforms,
    check_trace,
    drive_object,
    emit_init,
    emit_step,
)

pytest_plugins = ["pytester"]

SPEC = Path(__file__).resolve().parents[1] / "examples" / "stock_ledger" / "spec" / "stock_ledger.spock"


class Warehouse:
    """Zero Spock dependency: uses only stdlib logging when provided."""

    def __init__(
        self,
        initial_free: int,
        *,
        logger: logging.Logger | None = None,
        drop_credit: bool = False,
    ) -> None:
        self.free = initial_free
        self.held = 0
        self.drop_credit = drop_credit
        self._logger = logger
        if self._logger is not None:
            self._logger.info("init", extra=self.snapshot())

    def snapshot(self) -> dict[str, int]:
        return {"free": self.free, "held": self.held}

    def reserve(self) -> None:
        self.free -= 1
        self.held += 1
        if self._logger is not None:
            self._logger.info("reserve", extra=self.snapshot())

    def cancel(self) -> None:
        self.held -= 1
        if not self.drop_credit:
            self.free += 1
        if self._logger is not None:
            self._logger.info("cancel", extra=self.snapshot())


@pytest.mark.spock(SPEC, model="conserved")
def test_marker_with_spock_logger(spock) -> None:
    w = Warehouse(2, logger=spock.logger())
    w.reserve()
    w.cancel()


@pytest.mark.spock(SPEC, model="conserved", partial=True)
def test_marker_partial_opt_out(spock) -> None:
    w = Warehouse(2, logger=spock.logger())
    w.reserve()


@pytest.mark.spock(SPEC, model="conserved", fields=False, init={"free": 2, "held": 0})
def test_marker_action_only_mode(spock) -> None:
    spock.step("reserve")
    spock.step("cancel")


@pytest.mark.spock(SPEC, model="conserved")
def test_marker_zero_fixture_via_context_emit() -> None:
    emit_init({"free": 2, "held": 0})
    emit_step("reserve", {"free": 1, "held": 1})
    emit_step("cancel", {"free": 2, "held": 0})


def test_imperative_spock_expect(spock) -> None:
    rec = spock.expect(SPEC, model="conserved")
    w = Warehouse(2, logger=rec.logger())
    w.reserve()
    w.cancel()


def test_named_logger_marker_cleanup(spock) -> None:
    name = f"pytest_spock.named.{uuid.uuid4().hex}"
    log = logging.getLogger(name)
    log.setLevel(logging.WARNING)
    log.propagate = False

    rec = spock.expect(SPEC, model="conserved", loggers=[name])
    assert log.level == logging.DEBUG
    w = Warehouse(2, logger=log)
    w.reserve()
    w.cancel()
    rec.close()
    assert log.level == logging.WARNING
    assert len(log.handlers) == 0


def test_healthy_run_via_legacy_spock_trace_fixture(spock_trace) -> None:
    w = Warehouse(2)
    trace = spock_trace.trace(w.snapshot())
    w.reserve()
    trace.step("reserve", w.snapshot(), [])
    w.cancel()
    trace.step("cancel", w.snapshot(), [])

    report = spock_trace.assert_conforms(
        trace,
        SPEC,
        model="conserved",
    )
    assert report.matches
    assert report.matched == 3
    assert report.states == 3
    spock_trace.coverage.assert_coverage(
        require_all_actions=True,
        require_all_fields=True,
        max_stutters=0,
    )


def test_dropped_credit_diverges_and_lost_unit_invariant() -> None:
    w = Warehouse(2, drop_credit=True)
    trace = Trace(w.snapshot())
    w.reserve()
    trace.step("reserve", w.snapshot(), [])
    w.cancel()
    trace.step("cancel", w.snapshot(), [])

    div = check_trace(trace, SPEC, model="conserved")
    assert div.exit_code == 14
    assert div.kind == "diverges"
    assert div.line == 3
    assert "why:" in div.summary()
    assert "trace:" in div.summary()

    inv = check_trace(trace, SPEC, model="lost_unit")
    assert inv.exit_code == 12
    assert inv.kind == "invariant"
    assert inv.line == 3
    assert "<-- invariant violated" in inv.summary()


def test_coverage_gate_failure_and_tracker() -> None:
    w = Warehouse(2)
    trace = Trace(w.snapshot())
    w.reserve()
    trace.step("reserve", w.snapshot(), [])

    with pytest.raises(SpockConformanceError) as exc:
        assert_conforms(trace, SPEC, model="conserved")
    assert exc.value.report.exit_code == 16
    assert "hint:" in str(exc.value)

    tracker = CoverageTracker()
    matched = assert_conforms(trace, SPEC, model="conserved", partial=True, coverage=tracker)
    assert matched.matches
    res = tracker.check(require_all_actions=True)
    assert not res.ok
    assert any("cancel" in a for a in res.missing_actions)


def test_missing_binary_raises_protocol_error() -> None:
    trace = Trace({"free": 2, "held": 0})
    with pytest.raises(SpockProtocolError):
        check_trace(trace, SPEC, model="conserved", spock_bin="/nonexistent/spock-binary")
    with pytest.raises(SpockProtocolError):
        assert_conforms(trace, SPEC.parent / "missing.spock", model="conserved")


def test_reexported_drive_object_helper() -> None:
    out = io.StringIO()
    rc = drive_object(
        lambda: Warehouse(2),
        stdin=io.StringIO(
            '{"op":"reset","run":0,"seed":0,"faults":{}}\n'
            '{"op":"step","action":"State::reserve","args":[]}\n'
            '{"op":"step","action":"State::cancel","args":[]}\n'
            '{"op":"quit"}\n'
        ),
        stdout=out,
    )
    assert rc == 0
    assert [json.loads(line) for line in out.getvalue().splitlines()] == [
        {"state": {"free": 2, "held": 0}},
        {"state": {"free": 1, "held": 1}},
        {"state": {"free": 2, "held": 0}},
    ]


def test_pytester_spock_daemon_option(pytester: pytest.Pytester) -> None:
    spec_copy = pytester.path / "stock_ledger.spock"
    spec_copy.write_text(SPEC.read_text(encoding="utf-8"), encoding="utf-8")

    pytester.makepyfile(
        """
        import pytest

        @pytest.mark.spock("stock_ledger.spock", model="conserved")
        def test_pass_with_daemon(spock):
            spock.init({"free": 2, "held": 0})
            spock.step("reserve", {"free": 1, "held": 1})
            spock.step("cancel", {"free": 2, "held": 0})
        """
    )

    result = pytester.runpytest("--spock-daemon", "-v")
    result.assert_outcomes(passed=1, failed=0, errors=0)


def test_pytester_reports_failed_not_error_and_skips_on_test_failure(pytester: pytest.Pytester) -> None:
    spec_copy = pytester.path / "stock_ledger.spock"
    spec_copy.write_text(SPEC.read_text(encoding="utf-8"), encoding="utf-8")

    pytester.makepyfile(
        """
        import pytest

        @pytest.mark.spock("stock_ledger.spock", model="conserved")
        def test_pass(spock):
            spock.init({"free": 2, "held": 0})
            spock.step("reserve", {"free": 1, "held": 1})
            spock.step("cancel", {"free": 2, "held": 0})

        @pytest.mark.spock("stock_ledger.spock", model="conserved")
        def test_diverge(spock):
            spock.init({"free": 2, "held": 0})
            spock.step("reserve", {"free": 1, "held": 1})
            spock.step("cancel", {"free": 1, "held": 0})

        @pytest.mark.spock("stock_ledger.spock", model="lost_unit")
        def test_invariant(spock):
            spock.init({"free": 2, "held": 0})
            spock.step("reserve", {"free": 1, "held": 1})
            spock.step("cancel", {"free": 1, "held": 0})

        @pytest.mark.spock("stock_ledger.spock", model="conserved")
        def test_strict_coverage(spock):
            spock.init({"free": 2, "held": 0})
            spock.step("reserve", {"free": 1, "held": 1})

        @pytest.mark.spock("stock_ledger.spock", model="conserved")
        def test_normal_assertion_not_masked(spock):
            spock.init({"free": 2, "held": 0})
            assert 1 == 2, "original_pytest_failure"
        """
    )

    result = pytester.runpytest("--strict-markers", "-v")
    result.assert_outcomes(passed=1, failed=4, errors=0)
    out = result.stdout.str()
    assert "why:" in out
    assert "spec expects 2, observed 1" in out
    assert "<-- invariant violated" in out
    assert "hint: pass partial=True or fields=False" in out
    assert "original_pytest_failure" in out
    assert "cannot check an empty trace" not in out
