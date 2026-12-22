"""Intentionally failing Spock examples demonstrating rich failure diagnostics.

Skipped by default so normal `pytest` runs stay green. Run with:

    SPOCK_FAILING_EXAMPLES=1 uv run pytest -v tests/test_failing_examples.py
"""

from __future__ import annotations

import os

import pytest

from stock_ledger import StockLedger

SPEC = "spec/stock_ledger.spock"

pytestmark = pytest.mark.skipif(
    not os.environ.get("SPOCK_FAILING_EXAMPLES"),
    reason="set SPOCK_FAILING_EXAMPLES=1 to run intentionally failing Spock examples",
)


@pytest.mark.spock(SPEC, model="conserved")
def test_failing_divergence(spock) -> None:
    """cancel_buggy() drops the credited unit -> diverges at line 3 with why: + trace:."""
    ledger = StockLedger(2, logger=spock.logger())
    ledger.reserve()
    ledger.cancel_buggy()


@pytest.mark.spock(SPEC, model="lost_unit")
def test_failing_invariant_violation(spock) -> None:
    """Same buggy run checked against lost_unit -> violates State::conservation at line 3."""
    ledger = StockLedger(2, logger=spock.logger())
    ledger.reserve()
    ledger.cancel_buggy()


@pytest.mark.spock(SPEC, model="conserved")
def test_failing_coverage_gate(spock) -> None:
    """Strict default coverage catches missing State::cancel and prints opt-out hint."""
    ledger = StockLedger(2, logger=spock.logger())
    ledger.reserve()
