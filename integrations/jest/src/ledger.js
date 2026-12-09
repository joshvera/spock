"use strict";

// A real warehouse. reserve moves one free unit to held. cancel releases the
// hold and credits `credit()` units back to free. Tests record `read()` after
// each call. They do not invent the post-state from the model.

class StockLedger {
  #free;
  #held;

  constructor(stock) {
    if (!Number.isSafeInteger(stock) || stock < 0) {
      throw new TypeError("stock must be a non-negative safe integer");
    }
    this.#free = stock;
    this.#held = 0;
  }

  reserve() {
    if (this.#free < 1) throw new Error("no free units");
    this.#free -= 1;
    this.#held += 1;
  }

  cancel() {
    if (this.#held < 1) throw new Error("nothing held");
    this.#held -= 1;
    this.#free += this.credit();
  }

  // Units returned to free when a hold is cancelled. The repaired path returns one.
  credit() {
    return 1;
  }

  read() {
    return { free: this.#free, held: this.#held };
  }
}

// Injected fault: cancel drops the reserved unit instead of crediting it.
class DropCreditLedger extends StockLedger {
  credit() {
    return 0;
  }
}

// The repair, as its own implementation: cancel credits the unit again.
class RepairedLedger extends DropCreditLedger {
  credit() {
    return 1;
  }
}

module.exports = { StockLedger, DropCreditLedger, RepairedLedger };
