"use strict";

const path = require("node:path");

function traceOptions(model = "conserved") {
  return {
    spec: path.join(__dirname, "..", "fixtures", "stock_ledger.spock"),
    model,
    executable: process.env.SPOCK_BIN || "spock",
    cacheDir: process.env.SPOCK_CACHE_DIR,
    timeoutMs: 2_000,
  };
}

module.exports = { traceOptions };
