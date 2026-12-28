import assert from "node:assert/strict";
import diagnosticsChannel from "node:diagnostics_channel";
import { EventEmitter } from "node:events";
import { mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { PassThrough } from "node:stream";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  DstEmitter,
  SpockConformanceError,
  SpockProtocolError,
  assertConforms,
  checkTrace,
  createCoverageTracker,
  createDriveDispatcher,
  createRecorder,
  createTrace,
  expectConforms,
  f64,
  formatReportSummary,
  runDrive,
  sanitizeState,
  toNdjson,
} from "../dist/esm/index.js";

const __dirname = fileURLToPath(new URL(".", import.meta.url));
const SPEC = resolve(__dirname, "../examples/stock_ledger/spec/stock_ledger.spock");

// Production class instrumented ONLY with Node stdlib diagnostics_channel (zero Spock dep).
class ChannelLedger {
  constructor(initialFree, channelName, { dropCredit = false } = {}) {
    this.free = initialFree;
    this.held = 0;
    this.dropCredit = dropCredit;
    this.ch = diagnosticsChannel.channel(channelName);
    this.ch.publish({
      event: "init",
      free: this.free,
      held: this.held,
      rawBuffer: Buffer.from("ignored"),
      fn: () => {},
    });
  }

  reserve() {
    this.free -= 1;
    this.held += 1;
    this.ch.publish({ action: "reserve", free: this.free, held: this.held });
  }

  cancel() {
    this.held -= 1;
    if (!this.dropCredit) this.free += 1;
    this.ch.publish({ action: "cancel", free: this.free, held: this.held });
  }
}

// Production class using standard Node EventEmitter (zero Spock dep).
class EmitterLedger extends EventEmitter {
  constructor(initialFree, { dropCredit = false } = {}) {
    super();
    this.free = initialFree;
    this.held = 0;
    this.dropCredit = dropCredit;
  }

  reserve() {
    this.free -= 1;
    this.held += 1;
    this.emit("reserve", { free: this.free, held: this.held, meta: () => {} });
  }

  cancel() {
    this.held -= 1;
    if (!this.dropCredit) this.free += 1;
    this.emit("cancel", { free: this.free, held: this.held });
  }
}

describe("spock-trace", () => {
  test("diagnostics_channel zero-annotation capture passes with strict defaults", async () => {
    const coverage = createCoverageTracker();
    const report = await expectConforms(
      SPEC,
      "conserved",
      { channel: "test:stock_ledger:basic", coverage },
      () => {
        const ledger = new ChannelLedger(2, "test:stock_ledger:basic");
        ledger.reserve();
        ledger.cancel();
      },
    );

    assert.equal(report.outcome.kind, "matches");
    assert.equal(report.states, 3);
    assert.equal(diagnosticsChannel.channel("test:stock_ledger:basic").hasSubscribers, false);
    coverage.assertCoverage({ requireAllActions: true, requireAllFields: true, maxStutters: 0 });
  });

  test("AsyncLocalStorage isolates concurrent diagnostics_channel tests without cross-talk", async () => {
    const channel = "test:stock_ledger:concurrent";

    const goodRun = expectConforms(SPEC, "conserved", { channel }, async () => {
      const ledger = new ChannelLedger(2, channel);
      await Promise.resolve();
      ledger.reserve();
      await Promise.resolve();
      ledger.cancel();
    });

    const buggyRun = expectConforms(SPEC, "conserved", { channel }, async () => {
      const ledger = new ChannelLedger(2, channel, { dropCredit: true });
      await Promise.resolve();
      ledger.reserve();
      await Promise.resolve();
      ledger.cancel();
    });

    const [goodRes, buggyRes] = await Promise.allSettled([goodRun, buggyRun]);
    assert.equal(goodRes.status, "fulfilled");
    assert.equal(buggyRes.status, "rejected");
    assert.ok(buggyRes.reason instanceof SpockConformanceError);
    assert.equal(buggyRes.reason.exitCode, 14);
    assert.equal(diagnosticsChannel.channel(channel).hasSubscribers, false);
  });

  test("diagnostics_channel map form and rec.subscribeChannels auto-unsubscribe", async () => {
    const ch1 = "test:stock_ledger:map:reserve";
    const ch2 = "test:stock_ledger:map:cancel";
    await expectConforms(
      SPEC,
      "conserved",
      {
        init: { free: 2, held: 0 },
        channels: {
          [ch1]: (msg) => ({ action: "reserve", state: msg }),
          [ch2]: (msg) => ({ action: "cancel", state: msg }),
        },
      },
      () => {
        diagnosticsChannel.channel(ch1).publish({ free: 1, held: 1 });
        diagnosticsChannel.channel(ch2).publish({ free: 2, held: 0 });
      },
    );
    assert.equal(diagnosticsChannel.channel(ch1).hasSubscribers, false);
    assert.equal(diagnosticsChannel.channel(ch2).hasSubscribers, false);
  });

  test("EventEmitter + init pre-seed + auto-unsubscribe on close", async () => {
    const ledger = new EmitterLedger(2);
    await expectConforms(
      SPEC,
      "conserved",
      { init: { free: 2, held: 0 } },
      (rec) => {
        rec.observeEmitter(ledger, ["reserve", "cancel"]);
        ledger.reserve();
        ledger.cancel();
      },
    );
    assert.equal(ledger.listenerCount("reserve"), 0);
    assert.equal(ledger.listenerCount("cancel"), 0);
  });

  test("EventTarget and ObservableV2-style sources work with observeEmitter", async () => {
    const target = new EventTarget();
    await expectConforms(SPEC, "conserved", { init: { free: 2, held: 0 } }, (rec) => {
      rec.observeEmitter(target, {
        reserve: (ev) => ({ action: "reserve", state: ev.detail }),
        cancel: (ev) => ({ action: "cancel", state: ev.detail }),
      });
      target.dispatchEvent(new CustomEvent("reserve", { detail: { free: 1, held: 1 } }));
      target.dispatchEvent(new CustomEvent("cancel", { detail: { free: 2, held: 0 } }));
    });

    // ObservableV2-style object (like Yjs Doc/UndoManager) only has .on/.off
    const listeners = new Map();
    const observable = {
      on(ev, fn) {
        listeners.set(ev, fn);
      },
      off(ev) {
        listeners.delete(ev);
      },
    };
    await expectConforms(SPEC, "conserved", { init: { free: 2, held: 0 } }, (rec) => {
      rec.observeEmitter(observable, ["reserve", "cancel"]);
      listeners.get("reserve")({ free: 1, held: 1 });
      listeners.get("cancel")({ free: 2, held: 0 });
    });
    assert.equal(listeners.size, 0);
  });

  test("structured logger supports Pino, slog, single-object, and child bindings", async () => {
    await expectConforms(SPEC, "conserved", (rec) => {
      const log = rec.logger();
      // Pino style: fields first, message second
      log.info({ free: 2, held: 0, extraFn: () => {} }, "init");
      // slog/console style: message first, fields second
      log.info("reserve", { free: 1, held: 1 });
      // single object + child bindings
      const child = log.child({ held: 0 });
      child.debug({ action: "cancel", free: 2 });
    });
  });

  test("console capture and structural OTel SpanProcessor", async () => {
    await expectConforms(SPEC, "conserved", (rec) => {
      rec.captureConsole({ passthrough: false });
      console.info({ event: "init", free: 2, held: 0 });
      console.log("reserve", { free: 1, held: 1 });
      console.debug(JSON.stringify({ action: "cancel", free: 2, held: 0 }));
    });

    await expectConforms(SPEC, "conserved", (rec) => {
      const proc = rec.otelSpanProcessor();
      proc.onEnd({ name: "init", attributes: { "state.free": 2, "state.held": 0 } });
      proc.onEnd({ name: "reserve", attributes: { "state.free": 1, "state.held": 1 } });
      proc.onEnd({
        name: "cancel",
        attributes: {
          "spock.action": "cancel",
          "spock.state.free": 2,
          "spock.state.held": 0,
        },
      });
    });
  });

  test("strict coverage defaults reject partial traces and provide actionable hint", async () => {
    await assert.rejects(
      () =>
        expectConforms(SPEC, "conserved", (rec) => {
          rec.init({ free: 2, held: 0 });
          rec.step("reserve", { free: 1, held: 1 });
        }),
      (err) => {
        assert.ok(err instanceof SpockConformanceError);
        assert.equal(err.exitCode, 16);
        assert.equal(err.report.outcome.kind, "coverage");
        assert.match(err.message, /coverage errors:/);
        assert.match(err.message, /missing.*State::cancel/);
        assert.match(err.message, /hint: pass `\{ partial: true \}` or `\{ fields: false \}`/);
        return true;
      },
    );

    // Easy opt-out via partial: true
    const partialReport = await expectConforms(SPEC, "conserved", { partial: true }, (rec) => {
      rec.init({ free: 2, held: 0 });
      rec.step("reserve", { free: 1, held: 1 });
    });
    assert.equal(partialReport.outcome.kind, "matches");
  });

  test("action-only mode (fields: false) skips field requirements and emits empty states", async () => {
    const report = await expectConforms(SPEC, "conserved", { fields: false }, (rec) => {
      rec.init();
      rec.step("reserve");
      rec.step("cancel");
    });
    assert.equal(report.outcome.kind, "matches");
    assert.equal(report.states, 3);
  });

  test("divergence and invariant diagnostics include multi-line why: and trace: blocks", async () => {
    await assert.rejects(
      () =>
        expectConforms(SPEC, "conserved", (rec) => {
          rec.init({ free: 2, held: 0 });
          rec.step("reserve", { free: 1, held: 1 });
          rec.step("cancel", { free: 1, held: 0 });
        }),
      (err) => {
        assert.ok(err instanceof SpockConformanceError);
        assert.equal(err.exitCode, 14);
        assert.match(err.message, /trace diverges from/);
        assert.match(err.message, /why:/);
        assert.match(err.message, /free: spec expects 2, observed 1/);
        assert.match(err.message, /trace:/);
        assert.match(err.message, /3  x diverges here/);
        return true;
      },
    );

    await assert.rejects(
      () =>
        expectConforms(SPEC, "lost_unit", (rec) => {
          rec.init({ free: 2, held: 0 });
          rec.step("reserve", { free: 1, held: 1 });
          rec.step("cancel", { free: 1, held: 0 });
        }),
      (err) => {
        assert.ok(err instanceof SpockConformanceError);
        assert.equal(err.exitCode, 12);
        assert.equal(err.report.outcome.kind, "invariant");
        assert.match(err.message, /trace violates invariant State::conservation/);
        assert.match(err.message, /<-- invariant violated/);
        return true;
      },
    );
  });

  test("callback exceptions are preserved and cleanups still run without running Spock", async () => {
    let cleaned = false;
    await assert.rejects(
      () =>
        expectConforms(SPEC, "conserved", (rec) => {
          rec.onCleanup(() => {
            cleaned = true;
          });
          throw new Error("ordinary unit assertion failed");
        }),
      /ordinary unit assertion failed/,
    );
    assert.equal(cleaned, true);
  });

  test("sanitizeState drops non-JSON runtime values safely including cycles", () => {
    const cyclic = { a: 1 };
    cyclic.self = cyclic;
    class FakeSocket {
      fd = 42;
    }
    const clean = sanitizeState({
      ok: "yes",
      count: 3,
      big: 42n,
      undef: undefined,
      nan: Number.NaN,
      inf: Infinity,
      fn: () => {},
      buf: Buffer.from("abc"),
      sock: new FakeSocket(),
      cyclic,
      nested: { keep: true, drop: Symbol("x") },
    });
    assert.deepEqual(clean, {
      ok: "yes",
      count: 3,
      big: 42,
      nan: "NaN",
      inf: "Infinity",
      cyclic: { a: 1 },
      nested: { keep: true },
    });
  });

  test("observeEmitter never turns NaN, Infinity, or large numbers into wildcards (issue #65)", () => {
    const rec = createRecorder();
    const emitter = new EventEmitter();
    rec.observeEmitter(emitter, ["init", "step"]);
    emitter.emit("init", { x: 1.0 });
    emitter.emit("step", { x: Number.NaN });
    emitter.emit("step", { x: Infinity });
    emitter.emit("step", { x: -Infinity });

    const lines = rec.trace.lines();
    assert.deepEqual(lines.map((l) => l.state), [
      { x: 1 },
      { x: "NaN" },
      { x: "Infinity" },
      { x: "-Infinity" },
    ]);

    assert.throws(() => {
      emitter.emit("step", { x: 1e20 });
    }, RangeError);
  });

  test("f64 preserves explicit float observations through each snapshot (#91)", () => {
    for (const x of [2 ** 53, -(2 ** 53), Number.MAX_VALUE, -Number.MAX_VALUE, -0, 0.5]) {
      const trace = createTrace({ value: f64(x) }).step("tick", {}, [f64(x)]);
      const payload = toNdjson(trace.lines());
      assert.equal(trace.toNdjson(), payload);
      const [init, step] = payload.trim().split("\n").map((line) => JSON.parse(line));
      assert.ok(Object.is(init.state.value, x));
      assert.ok(Object.is(step.args[0], x));
    }
    // Retain fractional syntax so the CLI also rejects a float used for an Int.
    assert.equal(createTrace({ x: f64(2 ** 53) }).toNdjson(), '{"state":{"x":9007199254740992.0}}\n');
    for (const x of [Infinity, -Infinity, NaN]) assert.throws(() => f64(x), RangeError);
    assert.throws(() => createTrace({ x: f64(2 ** 53), count: 2 ** 53 }), RangeError);
  });

  test("recorders keep explicit f64 annotations through event sanitization (#91)", () => {
    const rec = createRecorder({ init: { value: f64(Number.MAX_VALUE) } });
    const emitter = new EventEmitter();
    rec.observeEmitter(emitter, ["step"]);
    emitter.emit("step", { value: f64(2 ** 53) });
    const states = rec.trace.toNdjson().trim().split("\n").map((line) => JSON.parse(line).state);
    assert.deepEqual(states, [{ value: Number.MAX_VALUE }, { value: 2 ** 53 }]);
    assert.throws(() => rec.observe({ value: 2 ** 53 }), RangeError);
    rec.close();
  });

  test("createTrace validates strictly and snapshots immutably", () => {
    const state = { free: 2, held: 0 };
    const trace = createTrace(state);
    state.free = 999;
    assert.equal(trace.lines()[0].state.free, 2);

    assert.throws(() => createTrace({ free: undefined }), TypeError);
    assert.throws(() => createTrace({ free: Number.NaN }), RangeError);
    assert.throws(() => createTrace({ free: Infinity }), RangeError);
  });

  test("missing binary and empty trace throw SpockProtocolError", async () => {
    await assert.rejects(
      () => checkTrace(createTrace(), SPEC, { model: "conserved" }),
      SpockProtocolError,
    );
    await assert.rejects(
      () =>
        assertConforms(createTrace({ free: 2, held: 0 }), SPEC, {
          model: "conserved",
          spockBin: "/nonexistent/spock-binary-does-not-exist",
        }),
      SpockProtocolError,
    );

    const rec = createRecorder({ init: { free: 2, held: 0 } });
    rec.step("reserve", { free: 1, held: 1 });
    rec.step("cancel", { free: 2, held: 0 });
    const { report } = await checkTrace(rec, SPEC, { model: "conserved" });
    assert.match(formatReportSummary(report), /trace conforms to/);
  });

  test("0-trace CoverageTracker does not vacuously pass requireAllActions / requireAllFields", () => {
    const empty = createCoverageTracker();
    const res = empty.check({ requireAllActions: true, requireAllFields: true });
    assert.equal(res.ok, false);
    assert.match(res.message, /no conforming traces recorded/);
    assert.throws(() => empty.assertCoverage({ requireAllActions: true }), /no conforming traces/);
    assert.throws(() => empty.assertCoverage({ requireAllFields: true }), /no conforming traces/);
  });

  test("daemon opt-in flag (`daemon: false` / `daemon: true`) works with spock trace", async () => {
    const localReport = await expectConforms(SPEC, "conserved", { daemon: false }, (rec) => {
      rec.init({ free: 2, held: 0 });
      rec.step("reserve", { free: 1, held: 1 });
      rec.step("cancel", { free: 2, held: 0 });
    });
    assert.equal(localReport.outcome.kind, "matches");

    const daemonReport = await expectConforms(SPEC, "conserved", { daemon: true }, (rec) => {
      rec.init({ free: 2, held: 0 });
      rec.step("reserve", { free: 1, held: 1 });
      rec.step("cancel", { free: 2, held: 0 });
    });
    assert.equal(daemonReport.outcome.kind, "matches");
  });

  test("runDrive & createDriveDispatcher handle mode = drive JSON stdio protocol", async () => {
    let free = 2;
    let held = 0;
    let lastReset = null;
    let quitCalled = false;

    const input = new PassThrough();
    const output = new PassThrough();
    const outChunks = [];
    output.on("data", (chunk) => outChunks.push(chunk));

    const loop = runDrive(
      {
        reset(ctx) {
          lastReset = ctx;
          free = 2;
          held = 0;
          return { free, held };
        },
        actions: {
          reserve: async (delta = 1) => {
            await Promise.resolve();
            if (free < delta) throw new Error("insufficient stock");
            free -= delta;
            held += delta;
            return { free, held };
          },
          "State::cancel": () => {
            if (held <= 0) throw new Error("no held stock");
            held -= 1;
            free += 1;
            return { free, held };
          },
        },
        onQuit() {
          quitCalled = true;
        },
      },
      { input, output, exitOnQuit: false },
    );

    input.write('{"op":"reset","run":3,"seed":42,"faults":{"drop":10}}\n');
    input.write('{"op":"step","action":"State::reserve","args":[1]}\n');
    input.write('{"op":"step","action":"State::cancel","args":[]}\n');
    input.write('{"op":"step","action":"State::cancel","args":[]}\n');
    input.write('{"op":"step","action":"State::unknown","args":[]}\n');
    input.write("not-json\n");
    input.write('{"op":"quit"}\n');
    input.end();

    await loop;

    assert.deepEqual(lastReset, { run: 3, seed: 42, faults: { drop: 10 } });
    assert.equal(quitCalled, true);

    const lines = Buffer.concat(outChunks)
      .toString("utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l));

    assert.deepEqual(lines, [
      { state: { free: 2, held: 0 } },
      { state: { free: 1, held: 1 } },
      { state: { free: 2, held: 0 } },
      { error: "no held stock" },
      { error: "unknown action: State::unknown" },
      { error: lines[5].error },
    ]);
    assert.match(lines[5].error, /invalid JSON/);

    const dispatch = createDriveDispatcher({
      reset: () => ({ x: 0 }),
      step: (action, args) => ({ action, args }),
    });
    const fallback = await dispatch('{"op":"step","action":"State::inc","args":[2]}');
    assert.deepEqual(fallback, { response: { state: { action: "inc", args: [2] } }, quit: false });
  });

  test("trace serialization preserves signed zeros", () => {
    const state = { neg: -0, pos: 0 };
    const trace = createTrace(state);
    const decoded = JSON.parse(trace.toNdjson());

    assert.ok(Object.is(decoded.state.neg, -0));
    assert.ok(Object.is(decoded.state.pos, 0));

    const lines = [];
    const emit = new DstEmitter((line) => lines.push(line));
    emit.init(state);
    emit.step("step", [-0], state);

    const init = JSON.parse(lines[0]);
    const step = JSON.parse(lines[1]);
    assert.ok(Object.is(init.state.neg, -0));
    assert.ok(Object.is(init.state.pos, 0));
    assert.ok(Object.is(step.state.neg, -0));
    assert.ok(Object.is(step.args[0], -0));
  });

  test("runDrive preserves signed zero in its JSON response", async () => {
    const input = new PassThrough();
    const output = new PassThrough();
    const chunks = [];
    output.on("data", (chunk) => chunks.push(chunk));

    const loop = runDrive(
      { reset: () => ({ x: -0 }) },
      { input, output, exitOnQuit: false },
    );

    input.end('{"op":"reset"}\n{"op":"quit"}\n');
    await loop;

    const response = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    assert.ok(Object.is(response.state.x, -0));
  });
});

test("a run past maxStates is a checker report, not a protocol error", async () => {
  const dir = await mkdtemp(join(tmpdir(), "spock-budget-"));
  const spec = join(dir, "ticking.spock");
  await writeFile(spec, "struct State { h: Int }\nimpl State {\n    action init() -> State { State { h: 0 } }\n    action tick(self) -> State { require self.h < 3; State { h: self.h + 1 } }\n    action next(self) -> State { self.tick() }\n}\nmodel m { init = State::init; next = State::next; deadlock = false; hidden = [State::tick]; }\n");
  const { report, exitCode } = await checkTrace("{}\n{}\n", spec, { maxStates: 1 });
  assert.equal(exitCode, 20);
  assert.equal(report.outcome.kind, "error");
  assert.equal(report.outcome.cause, "budget");
});

test("a divergence reads with or without the count of states before it", async () => {
  const dir = await mkdtemp(join(tmpdir(), "spock-wire-"));
  for (const outcome of [
    { kind: "diverges", line: 2, misses: [] },
    { kind: "diverges", line: 2, misses: [], states: 4 },
  ]) {
    const spockBin = join(dir, `spock-${outcome.states ?? "older"}`);
    const report = JSON.stringify({ version: 1, model: "m", outcome });
    await writeFile(spockBin, `#!/bin/sh\ncat >/dev/null\necho '${report}'\nexit 14\n`, { mode: 0o755 });
    const { report: read } = await checkTrace("{}\n", SPEC, { spockBin });
    assert.deepEqual(read.outcome, outcome);
  }
});
