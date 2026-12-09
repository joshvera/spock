"""Intentional failure: dropped-credit cancel must not be graded as a match."""

from spock_trace import TraceChecker
from test_stock_ledger import observe_reserve_cancel
from warehouse import DroppedCreditWarehouse


def test_intentional_dropped_credit_is_not_a_match(spock_trace: TraceChecker) -> None:
    attempt = spock_trace.attempt()
    observe_reserve_cancel(DroppedCreditWarehouse(stock=2), attempt)
    spock_trace.assert_matches(attempt)
