"use strict";

const { createTrace } = require("./trace");

// Drive one reserve then one cancel, recording the implementation's read()
// after each mutation. A fresh recorder is allocated for this attempt.
function observeReserveCancel(ledger) {
  const trace = createTrace(ledger.read());
  ledger.reserve();
  trace.step("reserve", [], ledger.read());
  ledger.cancel();
  trace.step("cancel", [], ledger.read());
  return trace;
}

module.exports = { observeReserveCancel };
