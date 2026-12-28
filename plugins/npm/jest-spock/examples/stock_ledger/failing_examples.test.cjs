"use strict";

const path = require("node:path");
const { spockTest } = require("jest-spock");
const { LEDGER_CHANNEL, StockLedger } = require("./ledger.cjs");

const SPEC = path.resolve(__dirname, "spec/stock_ledger.spock");
const describeFailing = process.env.SPOCK_FAILING_EXAMPLES ? describe : describe.skip;

describeFailing("intentionally failing Spock examples (jest-spock)", () => {
  spockTest(
    "1. divergence: buggy cancel drops a unit against model conserved",
    SPEC,
    { model: "conserved", channel: LEDGER_CHANNEL },
    () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancelBuggy();
    },
  );

  spockTest(
    "2. invariant violation: State::conservation violated on model lost_unit",
    SPEC,
    { model: "lost_unit", channel: LEDGER_CHANNEL },
    () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancelBuggy();
    },
  );

  spockTest(
    "3. strict coverage failure: partial scenario without { partial: true }",
    SPEC,
    { model: "conserved", channel: LEDGER_CHANNEL },
    () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
    },
  );
});
