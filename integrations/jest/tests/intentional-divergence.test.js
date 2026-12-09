"use strict";

const { test } = require("@jest/globals");
const { DropCreditLedger } = require("../src/ledger");
const { observeReserveCancel } = require("../src/observe");
const { assertConforms } = require("../src/trace");
const { traceOptions } = require("./options");

// Intentionally red: the dropped-credit cancel is a real observation, and
// assertConforms must reject it. A missing binary or a protocol error must not
// be what makes this file red; scripts/show.js requires exit 14 / diverges.
test("dropped-credit cancel does not conform to conserved", async () => {
  const ledger = new DropCreditLedger(2);
  await assertConforms(observeReserveCancel(ledger), traceOptions("conserved"));
});
