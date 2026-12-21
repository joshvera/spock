import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { choice, host, test } from "@anomaly/tear/mbt";
import { withSpock } from "../../dist/index.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const SPEC = join(HERE, "stock_ledger.spock");

class Warehouse {
  free: number;
  held = 0;
  private readonly dropCredit: boolean;

  constructor(stock: number, dropCredit: boolean) {
    this.free = stock;
    this.dropCredit = dropCredit;
  }

  reserve(): void {
    if (this.free <= 0) throw new Error("no free stock");
    this.free -= 1;
    this.held += 1;
  }

  cancel(): void {
    if (this.held <= 0) throw new Error("no held stock");
    this.held -= 1;
    if (!this.dropCredit) {
      this.free += 1;
    }
  }
}

const ledger = host({
  open: (ctx) => new Warehouse(2, ctx.bug === "drop-credit"),
  act: (app, action: "reserve" | "cancel") => {
    if (action === "reserve") app.reserve();
    else app.cancel();
    return { free: app.free, held: app.held };
  },
  observe: (app) => ({ free: app.free, held: app.held }),
});

export default withSpock(
  test({
    id: "warehouse-stock-ledger",
    bug: "drop-credit",
    maxSteps: 10,
    hosts: { ledger },
    choices: (w) => {
      const snap = w.snapshots.ledger;
      return [
        ...(snap.free > 0 ? [choice("reserve" as const)] : []),
        ...(snap.held > 0 ? [choice("cancel" as const)] : []),
      ];
    },
    act: (w, action) => {
      w.hosts.ledger.send(action);
    },
  }),
  {
    spec: SPEC,
    model: "conserved",
    observe: (w) => w.snapshots.ledger,
    action: (a) => a,
  },
);
