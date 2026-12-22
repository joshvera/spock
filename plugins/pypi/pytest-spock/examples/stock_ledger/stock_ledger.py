"""Warehouse stock ledger using only Python stdlib `logging`.

Notice there is ZERO Spock import anywhere in production code.
"""

from __future__ import annotations

import logging


class StockLedger:
    def __init__(self, initial_free: int, logger: logging.Logger | None = None) -> None:
        self.free = initial_free
        self.held = 0
        self._logger = logger or logging.getLogger("stock_ledger")
        self._logger.info("init", extra={"free": self.free, "held": self.held})

    def reserve(self) -> None:
        if self.free <= 0:
            raise ValueError("no free units available")
        self.free -= 1
        self.held += 1
        self._logger.info("reserve", extra={"free": self.free, "held": self.held})

    def cancel(self) -> None:
        if self.held <= 0:
            raise ValueError("no held units to cancel")
        self.free += 1
        self.held -= 1
        self._logger.info("cancel", extra={"free": self.free, "held": self.held})

    def cancel_buggy(self) -> None:
        """Buggy cancel that forgets to return the unit to `free`."""
        if self.held <= 0:
            raise ValueError("no held units to cancel")
        self.held -= 1
        self._logger.info("cancel", extra={"free": self.free, "held": self.held})
