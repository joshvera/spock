"""A small warehouse. Tests read it after each call; they do not predict the model."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Stock:
    """Units the warehouse currently reports. A snapshot, not a model step."""

    free: int
    held: int

    def as_state(self) -> dict[str, int]:
        return {"free": self.free, "held": self.held}


class Warehouse:
    """Reserve moves one free unit to held. Cancel returns it.

    `stock` is this warehouse's own bound. The conserved fixture uses 2, so the
    tests construct that same bound. Post-states come from `read()`, not from
    the spec.
    """

    def __init__(self, stock: int = 2) -> None:
        if isinstance(stock, bool) or not isinstance(stock, int):
            raise TypeError("stock must be an int")
        if stock < 0:
            raise ValueError("stock must be nonnegative")
        self._stock = stock
        self._free = stock
        self._held = 0

    def read(self) -> Stock:
        return Stock(self._free, self._held)

    def reserve(self) -> None:
        if self._free <= 0:
            raise RuntimeError("reserve requires a free unit")
        self._free -= 1
        self._held += 1

    def cancel(self) -> None:
        if self._held <= 0:
            raise RuntimeError("cancel requires a held unit")
        self._held -= 1
        self._credit()

    def repaired(self) -> "Warehouse":
        """A new warehouse with the same bound whose cancel credits free stock."""

        return Warehouse(self._stock)

    def _credit(self) -> None:
        self._free += 1


class DroppedCreditWarehouse(Warehouse):
    """Cancel releases the hold and drops the credit. The bug is in this class."""

    def _credit(self) -> None:
        return
