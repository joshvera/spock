import { resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { expectConforms } from "spock-trace";
import { LEDGER_CHANNEL, StockLedger } from "./ledger.mjs";

const __dirname = fileURLToPath(new URL(".", import.meta.url));
const SPEC = resolve(__dirname, "spec/stock_ledger.spock");
const enabled = Boolean(process.env["SPOCK_FAILING_EXAMPLES"]);

describe("intentionally failing Spock examples", { skip: !enabled }, () => {
  test("1. divergence: buggy cancel drops a unit against model conserved", async () => {
    await expectConforms(SPEC, "conserved", { channel: LEDGER_CHANNEL }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancelBuggy();
    });
  });

  test("2. invariant violation: State::conservation violated on model lost_unit", async () => {
    await expectConforms(SPEC, "lost_unit", { channel: LEDGER_CHANNEL }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancelBuggy();
    });
  });

  test("3. strict coverage failure: partial scenario without { partial: true }", async () => {
    await expectConforms(SPEC, "conserved", { channel: LEDGER_CHANNEL }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
    });
  });
});
