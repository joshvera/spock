import { resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { expectConforms } from "spock-trace";
import { LEDGER_CHANNEL, StockLedger } from "./ledger.mjs";

const __dirname = fileURLToPath(new URL(".", import.meta.url));
const SPEC = resolve(__dirname, "spec/stock_ledger.spock");

describe("stock_ledger (spock-trace)", () => {
  test("conforms via node:diagnostics_channel (strict coverage defaults)", async () => {
    await expectConforms(SPEC, "conserved", { channel: LEDGER_CHANNEL }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
      ledger.cancel();
    });
  });

  test("conforms via EventEmitter with init pre-seed", async () => {
    const ledger = new StockLedger(2);
    await expectConforms(SPEC, "conserved", { init: ledger.snapshot() }, (rec) => {
      rec.observeEmitter(ledger, ["reserve", "cancel"]);
      ledger.reserve();
      ledger.cancel();
    });
  });

  test("partial opt-out relaxes strict action coverage", async () => {
    await expectConforms(SPEC, "conserved", { channel: LEDGER_CHANNEL, partial: true }, () => {
      const ledger = new StockLedger(2);
      ledger.reserve();
    });
  });

  test("action-only mode (fields: false) checks action transitions without state fields", async () => {
    await expectConforms(SPEC, "conserved", { fields: false }, (rec) => {
      rec.init();
      rec.step("reserve");
      rec.step("cancel");
    });
  });
});
