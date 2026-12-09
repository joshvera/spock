"""Observed reserve/cancel runs, checked with `spock trace` against `conserved`."""

import threading
import subprocess

import pytest

from spock_trace import (
    Attempt, AttemptClosed, FiniteMatch, RejectedTrace, TraceChecker,
    TraceAssertionError, TraceProtocolError, _verdict,
)
from warehouse import DroppedCreditWarehouse, Warehouse


def observe_reserve_cancel(warehouse: Warehouse, attempt: Attempt) -> None:
    """Append post-states read from `warehouse` after each call."""

    attempt.initial(warehouse.read().as_state())
    warehouse.reserve()
    attempt.step("reserve", warehouse.read().as_state())
    warehouse.cancel()
    attempt.step("cancel", warehouse.read().as_state())


def check_reserve_cancel(checker: TraceChecker, warehouse: Warehouse, model: str | None = None):
    attempt = checker.attempt()
    observe_reserve_cancel(warehouse, attempt)
    return checker.check(attempt, model=model)


def test_healthy_reserve_cancel_matches(spock_trace: TraceChecker) -> None:
    attempt = spock_trace.attempt()
    observe_reserve_cancel(Warehouse(stock=2), attempt)
    verdict = spock_trace.assert_matches(attempt)
    assert isinstance(verdict, FiniteMatch)
    assert verdict.model == "conserved"
    assert verdict.states == 3
    assert verdict.matched == 3


def test_dropped_credit_cancel_rejected(spock_trace: TraceChecker) -> None:
    """The injected cancel drops the credit. The CLI must reject it, not pass it."""

    verdict = check_reserve_cancel(spock_trace, DroppedCreditWarehouse(stock=2))
    assert isinstance(verdict, RejectedTrace), verdict
    assert verdict.exit_code == 14
    assert verdict.outcome_kind == "diverges"
    assert verdict.line == 3
    assert verdict.model == "conserved"


def test_repaired_reserve_cancel_matches(spock_trace: TraceChecker) -> None:
    """After the dropped credit is rejected, the repaired cancel matches again."""

    broken = DroppedCreditWarehouse(stock=2)
    rejected = check_reserve_cancel(spock_trace, broken)
    assert isinstance(rejected, RejectedTrace)
    assert rejected.exit_code in (12, 14)

    repaired = broken.repaired()
    assert type(repaired) is Warehouse
    assert repaired is not broken
    verdict = check_reserve_cancel(spock_trace, repaired)
    assert isinstance(verdict, FiniteMatch)
    assert verdict.model == "conserved"


def test_expect_does_not_accept_a_rejected_trace(spock_trace: TraceChecker) -> None:
    """`lost_unit` expects an invariant failure. That must not pass a bad observation."""

    verdict = check_reserve_cancel(spock_trace, DroppedCreditWarehouse(stock=2), model="lost_unit")
    assert isinstance(verdict, RejectedTrace)
    assert verdict.exit_code == 12
    assert verdict.outcome_kind == "invariant"
    assert verdict.property_name == "State::conservation"
    assert verdict.line == 3
    assert verdict.model == "lost_unit"


def test_assertion_reports_the_actual_cli_rejection(spock_trace: TraceChecker) -> None:
    attempt = spock_trace.attempt()
    observe_reserve_cancel(DroppedCreditWarehouse(stock=2), attempt)
    with pytest.raises(TraceAssertionError) as failure:
        spock_trace.assert_matches(attempt)
    assert failure.value.verdict.exit_code == 14
    assert failure.value.verdict.line == 3


def test_recording_snapshots_before_mutation(spock_trace: TraceChecker) -> None:
    attempt = spock_trace.attempt()
    warehouse = Warehouse(stock=2)
    state = warehouse.read().as_state()
    attempt.initial(state)
    warehouse.reserve()
    state.update(warehouse.read().as_state())
    attempt.step("reserve", state)
    warehouse.cancel()
    state.update(warehouse.read().as_state())
    attempt.step("cancel", state)
    assert isinstance(spock_trace.assert_matches(attempt), FiniteMatch)


def test_no_cache_exit_2_is_not_a_model_verdict(spock_trace: TraceChecker) -> None:
    completed = subprocess.run(
        [str(spock_trace.binary), "trace", str(spock_trace.spec), "-",
         "--model", "conserved", "--json", "--no-cache"],
        input=b"", capture_output=True, timeout=5,
        env=dict(spock_trace.env), cwd=spock_trace.cwd,
    )
    assert completed.returncode == 2
    assert completed.stdout == b""
    with pytest.raises(TraceProtocolError):
        _verdict(completed, "conserved")


def test_empty_attempt_is_not_a_match(spock_trace: TraceChecker) -> None:
    verdict = spock_trace.check(spock_trace.attempt())
    assert isinstance(verdict, RejectedTrace)
    assert verdict.exit_code == 150
    assert verdict.outcome_kind == "error"


def test_sealed_attempt_rejects_a_late_step(spock_trace: TraceChecker) -> None:
    warehouse = Warehouse(stock=2)
    attempt = spock_trace.attempt()
    observe_reserve_cancel(warehouse, attempt)
    verdict = spock_trace.check(attempt)
    sealed = attempt.ndjson()
    with pytest.raises(AttemptClosed):
        attempt.step("cancel", warehouse.read().as_state())
    assert attempt.ndjson() == sealed
    assert isinstance(verdict, FiniteMatch)


def test_sequential_attempts_do_not_share_recorders(spock_trace: TraceChecker) -> None:
    first = spock_trace.attempt()
    second = spock_trace.attempt()
    assert first is not second

    observe_reserve_cancel(Warehouse(stock=2), first)
    first_bytes = first.ndjson()
    assert second.records() == ()

    observe_reserve_cancel(DroppedCreditWarehouse(stock=2), second)
    assert first.ndjson() == first_bytes
    assert second.ndjson() != first_bytes

    healthy = spock_trace.check(first)
    dropped = spock_trace.check(second)
    assert isinstance(healthy, FiniteMatch)
    assert isinstance(dropped, RejectedTrace)
    assert dropped.exit_code in (12, 14)
    assert first.final_state() != second.final_state()


def test_concurrent_attempts_do_not_share_recorders(spock_trace: TraceChecker) -> None:
    barrier = threading.Barrier(2)
    found: dict[str, tuple[Attempt, object, dict[str, int]]] = {}
    errors: list[BaseException] = []
    lock = threading.Lock()

    def run(key: str, warehouse: Warehouse) -> None:
        try:
            attempt = spock_trace.attempt()
            barrier.wait(timeout=5)
            observe_reserve_cancel(warehouse, attempt)
            verdict = spock_trace.check(attempt)
            with lock:
                found[key] = (attempt, verdict, warehouse.read().as_state())
        except BaseException as exc:
            with lock:
                errors.append(exc)

    threads = [
        threading.Thread(target=run, args=("healthy", Warehouse(stock=2))),
        threading.Thread(target=run, args=("dropped", DroppedCreditWarehouse(stock=2))),
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    assert errors == []
    healthy_attempt, healthy, healthy_state = found["healthy"]
    dropped_attempt, dropped, dropped_state = found["dropped"]
    assert healthy_attempt is not dropped_attempt
    assert healthy_attempt.final_state() == healthy_state
    assert dropped_attempt.final_state() == dropped_state
    assert healthy_state != dropped_state
    assert isinstance(healthy, FiniteMatch)
    assert isinstance(dropped, RejectedTrace)
    assert dropped.exit_code in (12, 14)
