"use strict";

const diagnosticsChannel = require("node:diagnostics_channel");
const { EventEmitter } = require("node:events");

const LEDGER_CHANNEL = "jest_stock_ledger:transitions";
const channel = diagnosticsChannel.channel(LEDGER_CHANNEL);

/**
 * Production StockLedger with ZERO Spock dependency — it only publishes to
 * Node's built-in diagnostics_channel and emits standard EventEmitter events.
 */
class StockLedger extends EventEmitter {
  constructor(initialFree) {
    super();
    this.free = initialFree;
    this.held = 0;
    const state = this.snapshot();
    channel.publish({ event: "init", ...state });
    this.emit("init", state);
  }

  snapshot() {
    return { free: this.free, held: this.held };
  }

  reserve() {
    if (this.free <= 0) throw new Error("no free stock");
    this.free -= 1;
    this.held += 1;
    const state = this.snapshot();
    channel.publish({ action: "reserve", ...state });
    this.emit("reserve", state);
  }

  cancel() {
    if (this.held <= 0) throw new Error("no held stock");
    this.held -= 1;
    this.free += 1;
    const state = this.snapshot();
    channel.publish({ action: "cancel", ...state });
    this.emit("cancel", state);
  }

  /** Intentionally buggy cancel that drops a unit (forgets to restore free). */
  cancelBuggy() {
    if (this.held <= 0) throw new Error("no held stock");
    this.held -= 1;
    const state = this.snapshot();
    channel.publish({ action: "cancel", ...state });
    this.emit("cancel", state);
  }
}

module.exports = { LEDGER_CHANNEL, StockLedger };
