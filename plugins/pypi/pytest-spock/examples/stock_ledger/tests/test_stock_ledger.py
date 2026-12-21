"""Passing pytest-spock examples against spec/stock_ledger.spock."""

from __future__ import annotations

from dataclasses import dataclass

import pytest

from stock_ledger import StockLedger

SPEC = "spec/stock_ledger.spock"


@pytest.mark.spock(SPEC, model="conserved")
def test_ledger_conforms_via_spock_logger(spock) -> None:
    """Zero Spock import in prod code; strict coverage enforced automatically."""
    ledger = StockLedger(2, logger=spock.logger())
    ledger.reserve()
    ledger.cancel()


@pytest.mark.spock(SPEC, model="conserved", loggers=["stock_ledger"])
def test_ledger_conforms_via_named_logger() -> None:
    """Zero fixture parameter needed when capturing a named stdlib logger."""
    ledger = StockLedger(2)
    ledger.reserve()
    ledger.cancel()


@pytest.mark.spock(SPEC, model="conserved", partial=True)
def test_ledger_partial_opt_out(spock) -> None:
    """Opt out of strict coverage when intentionally exercising a single action."""
    ledger = StockLedger(2, logger=spock.logger())
    ledger.reserve()


@pytest.mark.spock(SPEC, model="conserved", fields=False, init={"free": 2, "held": 0})
def test_ledger_action_only_mode(spock) -> None:
    """Action-only mode (fields=False) verifies action ordering without state fields."""
    spock.step("reserve")
    spock.step("cancel")


def test_ledger_conforms_via_dataclasses(spock) -> None:
    """Explicit recorder with typed Python dataclasses."""

    @dataclass
    class Snap:
        free: int
        held: int

    rec = spock.expect(SPEC, model="conserved")
    rec.init(Snap(free=2, held=0))
    rec.step("reserve", Snap(free=1, held=1))
    rec.step("cancel", Snap(free=2, held=0))
