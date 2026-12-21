"use strict";

const path = require("node:path");
const { createRecorder, expectConforms, spockTest } = require("jest-spock");
const { LEDGER_CHANNEL, StockLedger } = require("./ledger.cjs");

const SPEC = path.resolve(__dirname, "spec/stock_ledger.spock");

describe("stock_ledger (jest-spock)", () => {
  spockTest(
    "conforms via node:diagnostics_channel (strict coverage defaults)",
    SPEC,
    { model: "conserved", channel: LEDGER_CHANNEL },
    () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancel();
    },
  );

  test("conforms via EventEmitter + toConformTo matcher", async () => {
    const ledger = new StockLedger(2);
    const rec = createRecorder({ init: ledger.snapshot() });
    rec.observeEmitter(ledger, ["reserve", "cancel"]);
    ledger.reserve();
    ledger.cancel();
    rec.close();

    await expect(rec).toConformTo(SPEC, { model: "conserved" });
  });

  test("partial opt-out relaxes strict action coverage", async () => {
    await expectConforms(SPEC, "conserved", { channel: LEDGER_CHANNEL, partial: true }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
    });
  });

  spockTest(
    "action-only mode (fields: false) checks action transitions without state fields",
    SPEC,
    { model: "conserved", fields: false },
    (rec) => {
      rec.init();
      rec.step("reserve");
      rec.step("cancel");
    },
  );
});
