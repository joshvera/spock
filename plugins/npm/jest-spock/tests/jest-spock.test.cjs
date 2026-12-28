"use strict";

const diagnosticsChannel = require("node:diagnostics_channel");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const {
  createTrace,
  createRecorder,
  createCoverageTracker,
  createDriveDispatcher,
  checkTrace,
  assertConforms,
  expectConforms,
  runDrive,
  spockTest,
  SpockConformanceError,
  SpockProtocolError,
} = require("../dist/cjs/index.js");

const SPEC = path.resolve(__dirname, "../examples/stock_ledger/spec/stock_ledger.spock");

class Warehouse extends EventEmitter {
  constructor(initialFree, { dropCredit = false, channelName = null } = {}) {
    super();
    this.free = initialFree;
    this.held = 0;
    this.dropCredit = dropCredit;
    this.channel = channelName ? diagnosticsChannel.channel(channelName) : null;
    if (this.channel) {
      this.channel.publish({ event: "init", free: this.free, held: this.held });
    }
  }

  snapshot() {
    return { free: this.free, held: this.held };
  }

  reserve() {
    if (this.free <= 0) throw new Error("no free stock");
    this.free -= 1;
    this.held += 1;
    this.emit("reserve", this.snapshot());
    if (this.channel) this.channel.publish({ action: "reserve", ...this.snapshot() });
  }

  cancel() {
    if (this.held <= 0) throw new Error("no held stock");
    this.held -= 1;
    if (!this.dropCredit) this.free += 1;
    this.emit("cancel", this.snapshot());
    if (this.channel) this.channel.publish({ action: "cancel", ...this.snapshot() });
  }
}

describe("jest-spock", () => {
  const coverage = createCoverageTracker();

  afterAll(() => {
    coverage.assertCoverage({
      requireAllActions: true,
      requireAllFields: true,
      maxStutters: 0,
    });
  });

  test("healthy run conforms via toConformTo matcher (strict by default)", async () => {
    const w = new Warehouse(2);
    const trace = createTrace(w.snapshot());
    w.reserve();
    trace.step("reserve", w.snapshot(), []);
    w.cancel();
    trace.step("cancel", w.snapshot(), []);

    await expect(trace).toConformTo(SPEC, {
      model: "conserved",
      coverage,
    });
  });

  test("Recorder works directly with toConformTo and EventEmitter", async () => {
    const w = new Warehouse(2);
    const rec = createRecorder({ init: w.snapshot() });
    rec.observeEmitter(w, ["reserve", "cancel"]);
    w.reserve();
    w.cancel();
    rec.close();

    await expect(rec).toConformTo(SPEC, { model: "conserved" });
    expect(w.listenerCount("reserve")).toBe(0);
  });

  spockTest(
    "spockTest captures diagnostics_channel with zero Spock code in prod",
    SPEC,
    { model: "conserved", channel: "jest:stock_ledger:spockTest" },
    () => {
      const w = new Warehouse(2, { channelName: "jest:stock_ledger:spockTest" });
      w.reserve();
      w.cancel();
    },
  );

  spockTest(
    "spockTest supports partial opt-out and action-only fields:false",
    SPEC,
    { model: "conserved", partial: true, fields: false },
    (rec) => {
      rec.init();
      rec.step("reserve");
    },
  );

  test("dropped-credit bug diverges at line 3 (exit 14) with rich diagnostics", async () => {
    const w = new Warehouse(2, { dropCredit: true });
    const trace = createTrace(w.snapshot());
    w.reserve();
    trace.step("reserve", w.snapshot(), []);
    w.cancel();
    trace.step("cancel", w.snapshot(), []);

    await expect(trace).not.toConformTo(SPEC, { model: "conserved" });

    const { report, exitCode } = await checkTrace(trace, SPEC, { model: "conserved" });
    expect(exitCode).toBe(14);
    expect(report.outcome.kind).toBe("diverges");
    expect(report.outcome.line).toBe(3);
    expect(report.matched).toBe(2);
    expect(report.states).toBe(3);

    await expect(assertConforms(trace, SPEC, { model: "conserved" })).rejects.toThrow(
      /why:[\s\S]*free: spec expects 2, observed 1[\s\S]*trace:/,
    );
  });

  test("lost_unit expect does not turn an invariant violation into a match", async () => {
    const w = new Warehouse(2, { dropCredit: true });
    const trace = createTrace(w.snapshot());
    w.reserve();
    trace.step("reserve", w.snapshot(), []);
    w.cancel();
    trace.step("cancel", w.snapshot(), []);

    const { report, exitCode } = await checkTrace(trace, SPEC, { model: "lost_unit" });
    expect(exitCode).toBe(12);
    expect(report.outcome.kind).toBe("invariant");
    expect(report.outcome.line).toBe(3);

    await expect(assertConforms(trace, SPEC, { model: "lost_unit" })).rejects.toThrow(
      /trace violates invariant State::conservation[\s\S]*<-- invariant violated/,
    );
  });

  test("strict coverage defaults fail on partial trace (exit 16) unless partial: true", async () => {
    const w = new Warehouse(2);
    const trace = createTrace(w.snapshot());
    w.reserve();
    trace.step("reserve", w.snapshot(), []);

    const { report, exitCode } = await checkTrace(trace, SPEC, { model: "conserved" });
    expect(exitCode).toBe(16);
    expect(report.outcome.kind).toBe("coverage");
    expect(report.outcome.errors.length).toBeGreaterThan(0);

    await expect(expectConforms(SPEC, "conserved", (rec) => {
      rec.init({ free: 2, held: 0 });
      rec.step("reserve", { free: 1, held: 1 });
    })).rejects.toThrow(/coverage errors:[\s\S]*hint: pass/);

    await expect(trace).toConformTo(SPEC, { model: "conserved", partial: true });
  });

  test("snapshots state before later mutation and rejects invalid JSON values", () => {
    const state = { free: 2, held: 0 };
    const trace = createTrace(state);
    state.free = 999;
    expect(trace.lines()[0].state.free).toBe(2);

    expect(() => createTrace({ free: undefined })).toThrow(TypeError);
    expect(() => createTrace({ free: Number.NaN })).toThrow(RangeError);
    expect(() => createTrace({ free: Infinity })).toThrow(RangeError);
  });

  test("missing binary throws SpockProtocolError, not a conformance verdict", async () => {
    const trace = createTrace({ free: 2, held: 0 });
    await expect(
      checkTrace(trace, SPEC, {
        model: "conserved",
        spockBin: "/nonexistent/spock-binary-does-not-exist",
      }),
    ).rejects.toBeInstanceOf(SpockProtocolError);
  });

  test("missing spec file rejects even under .not.toConformTo() (exit 150)", async () => {
    const trace = createTrace({ free: 2, held: 0 });
    await expect(
      expect(trace).not.toConformTo("/nonexistent/spec.spock", { model: "conserved" }),
    ).rejects.toBeInstanceOf(SpockConformanceError);
  });

  test("coverage tracker rejects empty suite and drive helpers are re-exported", async () => {
    const empty = createCoverageTracker();
    expect(() => empty.assertCoverage({ requireAllActions: true })).toThrow(
      /no conforming traces recorded|zero conforming traces/i,
    );
    expect(typeof runDrive).toBe("function");
    let state = { free: 2, held: 0 };
    const dispatch = createDriveDispatcher({
      reset: () => {
        state = { free: 2, held: 0 };
        return state;
      },
      actions: {
        reserve: () => {
          state = { free: state.free - 1, held: state.held + 1 };
          return state;
        },
      },
    });
    expect(await dispatch(JSON.stringify({ op: "reset", run: 0, seed: 0 }))).toEqual({
      quit: false,
      response: { state: { free: 2, held: 0 } },
    });
    expect(
      await dispatch(JSON.stringify({ op: "step", action: "State::reserve", args: [] })),
    ).toEqual({
      quit: false,
      response: { state: { free: 1, held: 1 } },
    });
  });

  test("DST SDK helpers are re-exported from jest-spock and jest-spock/dst", async () => {
    const dst = require("../dist/cjs/dst.js");
    const root = require("../dist/cjs/index.js");

    expect(dst.DstCtl).toBe(root.DstCtl);
    expect(dst.DstRng).toBe(root.DstRng);
    expect(dst.DstEmitter).toBe(root.DstEmitter);
    expect(dst.createSpy).toBe(root.createSpy);
    expect(dst.createBarrier).toBe(root.createBarrier);

    const rng = new dst.DstRng(42);
    expect(rng.nextU64()).toBe(new dst.DstRng(42).nextU64());

    const spy = dst.createSpy((x) => x * 2);
    spy.sequence([dst.Spy.returnValue(99), dst.Spy.callThrough()]);
    expect(spy(3)).toBe(99);
    expect(spy(3)).toBe(6);
    expect(spy.callCount).toBe(2);

    const barrier = dst.createBarrier();
    const order = [];
    const p1 = barrier.wait("first").then(() => order.push(1));
    const p2 = barrier.wait("second").then(() => order.push(2));
    await dst.flushMicrotasks();
    barrier.release("second");
    await dst.flushMicrotasks();
    barrier.release("first");
    await Promise.all([p1, p2]);
    expect(order).toEqual([2, 1]);
  });
});
