"use strict";

const { expect, test } = require("@jest/globals");
const { DropCreditLedger, RepairedLedger, StockLedger } = require("../src/ledger");
const { observeReserveCancel } = require("../src/observe");
const { assertConforms, checkTrace, createTrace } = require("../src/trace");
const { traceOptions } = require("./options");

const conserved = traceOptions("conserved");

function barrier(parties) {
  let arrived = 0;
  let open;
  const opened = new Promise((resolve) => {
    open = resolve;
  });
  return {
    async arrive() {
      arrived += 1;
      if (arrived === parties) open();
      await opened;
    },
  };
}

test("healthy reserve/cancel matches, dropped credit diverges, repair matches again", async () => {
  const healthy = new StockLedger(2);
  const healthyTrace = observeReserveCancel(healthy);
  const matched = await assertConforms(healthyTrace, conserved);
  expect(matched.outcome).toBe("matches");
  expect(matched.status).toBe(0);
  expect(healthy.read()).toEqual({ free: 2, held: 0 });

  const faulty = new DropCreditLedger(2);
  const faultyTrace = observeReserveCancel(faulty);
  expect(faulty.read()).toEqual({ free: 1, held: 0 });
  const diverged = await checkTrace(faultyTrace, conserved);
  expect(diverged.status).toBe(14);
  expect(diverged.outcome).toBe("diverges");
  expect(diverged.line).toBe(3);

  const repaired = new RepairedLedger(2);
  const repairedTrace = observeReserveCancel(repaired);
  const again = await assertConforms(repairedTrace, conserved);
  expect(again.outcome).toBe("matches");
  expect(repaired.read()).toEqual({ free: 2, held: 0 });
});

test("a finite match is not an all-runs or liveness proof", async () => {
  const result = await assertConforms(observeReserveCancel(new StockLedger(2)), conserved);
  expect(result.scope).toBe("finite-trace");
  expect(result.provesAllRuns).toBe(false);
  expect(result.provesLiveness).toBe(false);
});

test("expect does not turn a dropped-credit observation into a pass", async () => {
  const observed = observeReserveCancel(new DropCreditLedger(2));
  const result = await checkTrace(observed, traceOptions("lost_unit"));
  expect(result.status).toBe(12);
  expect(result.outcome).toBe("invariant");
  expect(result.name).toBe("State::conservation");
  expect(result.status).not.toBe(0);
});

test("sequential attempts do not share recorders", async () => {
  const broken = await checkTrace(observeReserveCancel(new DropCreditLedger(2)), conserved);
  const sound = await checkTrace(observeReserveCancel(new StockLedger(2)), conserved);
  expect(broken.status).toBe(14);
  expect(sound.status).toBe(0);
  expect(sound.outcome).toBe("matches");

  const sealed = observeReserveCancel(new StockLedger(2));
  await checkTrace(sealed, conserved);
  expect(() => sealed.step("cancel", [], { free: 9, held: 9 })).toThrow(/sealed/);

  const next = await assertConforms(observeReserveCancel(new RepairedLedger(2)), conserved);
  expect(next.outcome).toBe("matches");
});

test("concurrent attempts do not share recorders", async () => {
  const gate = barrier(2);

  async function attempt(ledger) {
    const trace = createTrace(ledger.read());
    ledger.reserve();
    trace.step("reserve", [], ledger.read());
    await gate.arrive();
    ledger.cancel();
    trace.step("cancel", [], ledger.read());
    return checkTrace(trace, conserved);
  }

  const [healthy, faulty] = await Promise.all([
    attempt(new StockLedger(2)),
    attempt(new DropCreditLedger(2)),
  ]);
  expect(healthy.status).toBe(0);
  expect(healthy.outcome).toBe("matches");
  expect(faulty.status).toBe(14);
  expect(faulty.outcome).toBe("diverges");
  expect(faulty.line).toBe(3);
});

test("a recorded snapshot is the implementation's, copied at the step", () => {
  const ledger = new DropCreditLedger(2);
  const trace = createTrace(ledger.read());
  ledger.reserve();
  const seen = ledger.read();
  trace.step("reserve", [], seen);
  seen.free = 99;
  ledger.cancel();
  trace.step("cancel", [], ledger.read());
  const lines = trace.seal().trim().split("\n").map((line) => JSON.parse(line));
  expect(lines[1].state).toEqual({ free: 1, held: 1 });
  expect(lines[2].state).toEqual({ free: 1, held: 0 });
  expect(lines[2]).toEqual({ action: "cancel", args: [], state: { free: 1, held: 0 } });
});

test("missing binary is infrastructure failure, not evidence of divergence", async () => {
  await expect(checkTrace(observeReserveCancel(new DropCreditLedger(2)), {
    ...conserved,
    executable: require("node:path").join(__dirname, "missing-spock-binary"),
  })).rejects.toMatchObject({ code: "ENOENT" });
});

test("missing spec is a checker error, not evidence of divergence", async () => {
  const result = await checkTrace(observeReserveCancel(new DropCreditLedger(2)), {
    ...conserved,
    spec: require("node:path").join(__dirname, "missing-spec.spock"),
  });
  expect(result.status).toBe(150);
  expect(result.outcome).toBe("error");
});

test("recording rejects values JSON would silently omit or round", () => {
  expect(() => createTrace({ free: undefined })).toThrow();
  expect(() => createTrace({ free: NaN })).toThrow();
  expect(() => createTrace({ free: Number.MAX_SAFE_INTEGER + 1 })).toThrow();
  expect(() => createTrace({ free: [, 1] })).toThrow(/dense/);
  expect(() => createTrace({ get free() { throw new Error("getter invoked"); } })).toThrow(/data properties/);
  const cyclic = {};
  cyclic.self = cyclic;
  expect(() => createTrace(cyclic)).toThrow(/cycle/);
});
