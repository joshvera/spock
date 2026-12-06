// Lines in the system's own terms (RFD0008 Slice 2): the host decodes each record into a value
// of the model's `log` line type, and a record it can't decode is kept, not skipped (RFD0014).
import { describe, expect, test } from "vitest";
import { captureConsole, createTrace } from "../dist/index.js";

describe("log lines", () => {
  test("a trace records a line of the system's log for the model's log action", () => {
    const trace = createTrace().line({ Admit: { delivery_id: "d1" } }).line("Reset", { x: 0 });
    expect(trace.toNdjson().trim().split("\n")).toEqual([
      '{"line":{"Admit":{"delivery_id":"d1"}}}',
      '{"line":"Reset","state":{"x":0}}',
    ]);
  });

  test("captureConsole keeps the records its mapper can't map, and skips unrelated ones", () => {
    const cap = captureConsole({
      mapper: (record) => {
        switch (record["event"]) {
          case "trusted.admit":
            return { line: { Admit: { delivery_id: record["deliveryId"] } } };
          case "orch.heartbeat":
            return null;
          default:
            throw new Error(`unmapped event ${String(record["event"])}`);
        }
      },
    });
    try {
      console.log({ event: "trusted.admit", deliveryId: "d1" });
      console.log({ event: "orch.heartbeat" });
      console.log({ event: "trusted.inbox.tkae", deliveryId: "d2" });
    } finally {
      cap.restore();
    }
    expect(cap.trace.lines()).toEqual([{ line: { Admit: { delivery_id: "d1" } } }]);
    expect(cap.unmapped.map((u) => (u.error as Error).message)).toEqual([
      "unmapped event trusted.inbox.tkae",
    ]);
  });

  test("a mapper splits a batch record into a line per item", () => {
    const cap = captureConsole({
      mapper: (record) =>
        record["event"] === "trusted.inbox.take"
          ? (record["ids"] as string[]).map((id) => ({ line: { Take: { delivery_id: id } } }))
          : null,
    });
    try {
      console.log({ event: "trusted.inbox.take", ids: ["d1", "d2"] });
    } finally {
      cap.restore();
    }
    expect(cap.trace.lines()).toEqual([
      { line: { Take: { delivery_id: "d1" } } },
      { line: { Take: { delivery_id: "d2" } } },
    ]);
  });
});
