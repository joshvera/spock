import { resolve } from "node:path";
import { PassThrough, Readable } from "node:stream";
import type { IncomingMessage, ServerResponse } from "node:http";
import { beforeAll, describe, expect, test } from "vitest";
import { createSpockHandler, spockServiceBinding } from "../dist/cloudflare/binding.js";
import {
  createSpockTailHandler,
  createTraceSink,
  emitSpock,
} from "../dist/cloudflare/emitter.js";
import {
  autoVerifyConsole,
  captureConsole,
  checkTrace,
  createCoverageTracker,
  createDriveDispatcher,
  createOtelSpanProcessor,
  createTrace,
  defaultRecordMapper,
  formatConformanceFailure,
  fromWorkersTail,
  registerSpockMatchers,
  registerSpockTransport,
  type TraceReport,
} from "../dist/index.js";
import {
  findSpockBinary,
  runDrive,
  runSpockCheck,
  runSpockProve,
  setupNodeSpock,
  spock,
} from "../dist/node/index.js";

const PKG_ROOT = resolve(import.meta.dirname, "..");
const SPOCK_BIN = findSpockBinary({ rootDir: PKG_ROOT }) ?? "";
const COUNTER_SPEC = "tests/fixtures/counter.spock";
const TCOMMIT_SPEC = "tests/fixtures/tcommit.spock";

beforeAll(() => {
  setupNodeSpock({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });
});

describe("vitest-spock (Node transport)", () => {
  test("finds the spock binary", () => {
    expect(SPOCK_BIN).not.toBe("");
    expect(findSpockBinary({ spockBin: SPOCK_BIN, rootDir: PKG_ROOT })).toBe(SPOCK_BIN);
  });

  test("resolves binaries by path and never executes a candidate", async () => {
    const { chmodSync, existsSync, mkdtempSync, writeFileSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const dir = mkdtempSync(resolve(tmpdir(), "vitest-spock-bin-"));
    const ran = resolve(dir, "ran");
    const candidate = resolve(dir, "spock");
    writeFileSync(candidate, `#!/bin/sh\ntouch ${ran}\n`);
    chmodSync(candidate, 0o755);
    expect(findSpockBinary({ spockBin: candidate, rootDir: dir })).toBe(candidate);
    expect(existsSync(ran)).toBe(false);
    expect(findSpockBinary({ spockBin: resolve(dir, "missing"), rootDir: dir })).toBeNull();
  });

  test("matches a conforming trace created with createTrace() (with and without args)", async () => {
    const trace = createTrace({ x: 0, done: [] });
    trace.step("incr", ["a"], { x: 1, done: ["a"] });
    trace.step("incr", { x: 2 });
    await expect(trace).toConformTo(COUNTER_SPEC, { model: "two" });
  });

  test("supports raw TraceLine[] and NDJSON strings", async () => {
    await expect([{ state: { x: 0 } }, { action: "incr", state: { x: 1 } }]).toConformTo(
      COUNTER_SPEC,
      { model: "two" },
    );
    await expect('{"state":{"x":0}}\n{"action":"incr","args":["b"],"state":{"x":1}}\n').toConformTo(
      COUNTER_SPEC,
      { model: "two" },
    );
  });

  test("rejects a diverging trace with rich failure details and supports .not.toConformTo", async () => {
    const bad = createTrace({ x: 0 }).step("incr", ["a"], { x: 5 });
    await expect(bad).not.toConformTo(COUNTER_SPEC, { model: "two" });

    const report = await checkTrace(bad, COUNTER_SPEC, { model: "two" });
    expect(report.outcome.kind).toBe("diverges");
    const formatted = formatConformanceFailure(report, bad.lines(), false);
    expect(formatted).toContain("diverged");
    expect(formatted).toContain("line 2");
    expect(formatted).toContain("observed 5 != spec 1");
  });

  test("runSpockCheck and runSpockProve return structured JSON reports", async () => {
    const checked = await runSpockCheck(COUNTER_SPEC, {
      model: "two",
      rootDir: PKG_ROOT,
      spockBin: SPOCK_BIN,
    });
    expect(checked.status).toBe(0);
    expect(checked.report?.outcome.kind).toBe("ok");

    const proved = await runSpockProve(COUNTER_SPEC, {
      model: "two",
      rootDir: PKG_ROOT,
      spockBin: SPOCK_BIN,
    });
    expect(proved.status).toBe(0);
    expect(proved.report?.outcome.kind).toBe("proved");
  });

  test(".not.toConformTo rejects instead of vacuously passing on exit-150 / spec errors", async () => {
    const trace = createTrace({ x: 0 }).step("incr", ["a"], { x: 1 });
    await expect(
      expect(trace).not.toConformTo("tests/fixtures/does-not-exist.spock", { model: "two" }),
    ).rejects.toThrow(/spock trace failed/);
  });

  test("0-trace CoverageTracker does not vacuously pass requireAllActions / requireAllFields", () => {
    const empty = createCoverageTracker();
    const res = empty.check({ requireAllActions: true, requireAllFields: true });
    expect(res.ok).toBe(false);
    expect(res.message).toMatch(/no conforming traces recorded/);
    expect(() => empty.assertCoverage({ requireAllActions: true })).toThrow(/no conforming traces/);
    expect(() => empty.assertCoverage({ requireAllFields: true })).toThrow(/no conforming traces/);
  });

  test("daemon opt-in flag works in checkTrace/toConformTo and spock() plugin config", async () => {
    const trace = createTrace({ x: 0, done: [] }).step("incr", ["a"], { x: 1, done: ["a"] });
    await expect(trace).toConformTo(COUNTER_SPEC, { model: "two", daemon: false });
    await expect(trace).toConformTo(COUNTER_SPEC, { model: "two", daemon: true });

    const cfg = spock({ rootDir: PKG_ROOT, daemon: true, socket: "/tmp/spockd.sock" }).config() as {
      test: { env: Record<string, string> };
    };
    expect(cfg.test.env["VITEST_SPOCK_DAEMON"]).toBe("1");
    expect(cfg.test.env["VITEST_SPOCK_SOCKET"]).toBe("/tmp/spockd.sock");
  });

  test("runDrive and createDriveDispatcher speak mode = drive JSON stdio protocol", async () => {
    let x = 0;
    let lastReset: unknown = null;
    let quitCalled = false;

    const input = new PassThrough();
    const output = new PassThrough();
    const outChunks: Buffer[] = [];
    output.on("data", (chunk: Buffer) => outChunks.push(chunk));

    const done = runDrive(
      {
        reset(ctx) {
          lastReset = ctx;
          x = 0;
          return { x };
        },
        actions: {
          incr: async (delta = 1) => {
            await Promise.resolve();
            if (x >= 2) throw new Error("at limit");
            x += Number(delta);
            return { x };
          },
        },
        onQuit() {
          quitCalled = true;
        },
      },
      { input, output, exitOnQuit: false },
    );

    input.write('{"op":"reset","run":1,"seed":7,"faults":{"drop":5}}\n');
    input.write('{"op":"step","action":"State::incr","args":[1]}\n');
    input.write('{"op":"step","action":"State::incr","args":[1]}\n');
    input.write('{"op":"step","action":"State::incr","args":[1]}\n');
    input.write('{"op":"step","action":"State::nope","args":[]}\n');
    input.write('{"op":"quit"}\n');
    input.end();

    await done;

    expect(lastReset).toEqual({ run: 1, seed: 7, faults: { drop: 5 } });
    expect(quitCalled).toBe(true);

    const responses = Buffer.concat(outChunks)
      .toString("utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as unknown);
    expect(responses).toEqual([
      { state: { x: 0 } },
      { state: { x: 1 } },
      { state: { x: 2 } },
      { error: "at limit" },
      { error: "unknown action: State::nope" },
    ]);

    const dispatch = createDriveDispatcher({
      reset: () => ({ ok: true }),
      step: (action, args) => ({ action, args }),
    });
    expect(await dispatch('{"op":"step","action":"State::ping","args":["a"]}')).toEqual({
      response: { state: { action: "ping", args: ["a"] } },
      quit: false,
    });
  });
});

describe("vitest-spock/cloudflare (service binding & emitter)", () => {
  test("spockServiceBinding returns a Miniflare node handler that validates traces", async () => {
    const bindings = spockServiceBinding({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });
    const entry = bindings["SPOCK_TRACE"];
    expect(entry?.node).toBeTypeOf("function");

    const req = Readable.from([
      JSON.stringify({
        spec: COUNTER_SPEC,
        model: "two",
        lines: [{ state: { x: 0 } }, { action: "incr", args: ["a"], state: { x: 1 } }],
      }),
    ]) as unknown as IncomingMessage;
    req.method = "POST";
    req.url = "/trace";

    let statusCode = 0;
    let responseBody = "";
    const res = {
      writeHead(status: number) {
        statusCode = status;
        return res;
      },
      end(chunk?: string) {
        if (chunk) responseBody += chunk;
        return res;
      },
    } as unknown as ServerResponse;

    await entry!.node(req, res);
    expect(statusCode).toBe(200);
    const parsed = JSON.parse(responseBody) as TraceReport;
    expect(parsed.outcome.kind).toBe("matches");
    expect(parsed.matched).toBe(2);
  });

  test("createSpockHandler handles /health, /trace, and live /emit + /session/check", async () => {
    const handler = createSpockHandler({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });

    const fetcher = {
      fetch(input: string, init?: { method?: string; headers?: Record<string, string>; body?: string }) {
        return handler({
          url: input,
          method: init?.method ?? "GET",
          async text() {
            return init?.body ?? "";
          },
        });
      },
    };

    // 1. Health check
    const healthRes = await fetcher.fetch("https://spock.internal/health");
    expect(healthRes.status).toBe(200);
    expect(JSON.parse(await healthRes.text())).toEqual({ ok: true, binary: SPOCK_BIN });

    // 2. Direct /trace validation
    const traceRes = await fetcher.fetch("https://spock.internal/trace", {
      method: "POST",
      body: JSON.stringify({
        spec: COUNTER_SPEC,
        model: "two",
        lines: [{ state: { x: 0 } }, { action: "incr", args: ["a"], state: { x: 1 } }],
      }),
    });
    expect(traceRes.status).toBe(200);
    const traceReport = JSON.parse(await traceRes.text()) as TraceReport;
    expect(traceReport.outcome.kind).toBe("matches");
    expect(traceReport.matched).toBe(2);

    // 3. Live DO/Worker emission + host session check
    await fetcher.fetch("https://spock.internal/session/start", {
      method: "POST",
      body: JSON.stringify({ session: "do-counter" }),
    });
    const fakeEnv = { SPOCK_TRACE: fetcher };
    const sink = createTraceSink(fakeEnv, "do-counter");
    expect(sink.enabled).toBe(true);
    await sink.init({ x: 0 });
    await sink.step("incr", ["a"], { x: 1 });
    await emitSpock(fakeEnv, "do-counter", { action: "incr", args: ["b"], state: { x: 2 } });

    const checkRes = await fetcher.fetch("https://spock.internal/session/check", {
      method: "POST",
      body: JSON.stringify({
        session: "do-counter",
        spec: COUNTER_SPEC,
        model: "two",
        clear: true,
      }),
    });
    const sessionReport = JSON.parse(await checkRes.text()) as TraceReport;
    expect(sessionReport.outcome.kind).toBe("matches");
    expect(sessionReport.matched).toBe(3);

    // 4. Production no-op when SPOCK_TRACE is unbound
    const prodSink = createTraceSink({}, "prod-session");
    expect(prodSink.enabled).toBe(false);
    await prodSink.init({ x: 0 });
    await prodSink.step("incr", ["a"], { x: 1 });
    await emitSpock(undefined, "prod-session", { action: "incr" });

    // 5. Transport swap works via globalThis symbol
    registerSpockTransport({
      name: "cloudflare-mock",
      async checkTrace(req) {
        const res = await fetcher.fetch("https://spock.internal/trace", {
          method: "POST",
          body: JSON.stringify(req),
        });
        return JSON.parse(await res.text()) as TraceReport;
      },
    });
    registerSpockMatchers();
    await expect(createTrace({ x: 0 }).step("incr", ["a"], { x: 1 })).toConformTo(COUNTER_SPEC, {
      model: "two",
    });
  });

  test("coverage gates enforce required actions, observed fields, maxStutters, and suite aggregation", async () => {
    setupNodeSpock({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });
    const tcommit = TCOMMIT_SPEC;

    // Trivial stutter trace conforms, but fails action/field/stutter gates
    const trivial = createTrace({ x: 0 }).saw({ x: 0 });
    await expect(trivial).toConformTo(COUNTER_SPEC, { model: "two" });
    await expect(
      expect(trivial).toConformTo(COUNTER_SPEC, {
        model: "two",
        requireActions: ["incr"],
        requireFields: ["x", "done"],
        maxStutters: 0,
      }),
    ).rejects.toThrow(/missing required actions: incr[\s\S]*never observed required state fields: done[\s\S]*stutters 1/);

    // Complete trace passes single-trace gates (including path field key `rm_state[r1]`)
    const tracker = createCoverageTracker();
    const tPrepare = createTrace({ rm_state: { r1: "Working", r2: "Working", r3: "Working" } }).step(
      "prepare",
      ["r1"],
      { "rm_state[r1]": "Prepared" },
    );
    await expect(tPrepare).toConformTo(tcommit, {
      model: "three_rms",
      requireActions: ["prepare"],
      requireFields: ["rm_state"],
      maxStutters: 0,
      coverage: tracker,
    });
    expect(tracker.check({ requireActions: ["prepare", "decide"] }).ok).toBe(false);

    const tAbort = createTrace({ rm_state: { r1: "Working", r2: "Working", r3: "Working" } }).step(
      "decide",
      ["r1"],
      { "rm_state[r1]": "Aborted" },
    );
    await expect(tAbort).toConformTo(tcommit, {
      model: "three_rms",
      coverage: tracker,
    });
    tracker.assertCoverage({
      requireAllActions: true,
      requireAllFields: true,
      requireActions: ["State::prepare", "decide"],
      requireFields: ["rm_state"],
      maxStutters: 0,
    });
    expect(tracker.snapshot().traces).toBe(2);
    expect(tracker.snapshot().leafActions).toEqual(["State::decide", "State::prepare"]);
    expect(tracker.snapshot().specFields).toEqual(["rm_state"]);
  });

  test("zero-instrumentation adapters: captureConsole, OTel SpanProcessor, and Workers Tail", async () => {
    setupNodeSpock({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });

    // 1. Existing console.log structured JSON (Workers Logs / Pino style) — no app changes!
    const cap = captureConsole();
    try {
      console.log("unrelated startup banner");
      console.log({ level: "info", event: "init", x: 0, done: [] });
      console.info(JSON.stringify({ action: "incr", arg: "a", x: 1 }));
      console.debug({ action: "incr", args: ["b"], x: 2 });
    } finally {
      cap.restore();
    }
    await expect(cap.trace).toConformTo(COUNTER_SPEC, {
      model: "two",
      requireAllActions: true,
      requireAllFields: true,
      maxStutters: 0,
    });

    // 2. Existing OpenTelemetry SpanProcessor (zero @opentelemetry/* dependency!)
    const otel = createOtelSpanProcessor();
    otel.onEnd({
      name: "init",
      attributes: { "state.x": 0, "state.done": [] },
    });
    otel.onEnd({
      name: "http.request",
      attributes: { "http.method": "POST" }, // unrelated span ignored cleanly
    });
    otel.onEnd({
      name: "incr",
      attributes: { "spock.arg": "a", "state.x": 1 },
    });
    await expect(otel.trace).toConformTo(COUNTER_SPEC, {
      model: "two",
      requireActions: ["incr"],
      requireFields: ["x", "done"],
    });

    // 3. Cloudflare Workers TailItem[] logs (wrangler tail / Tail Worker)
    const tailTrace = fromWorkersTail([
      {
        logs: [
          { level: "log", message: ["noise"] },
          { level: "log", message: [{ event: "init", x: 0, done: [] }] },
          { level: "info", message: ['{"action":"incr","args":["a"],"state":{"x":1}}'] },
        ],
      },
    ]);
    await expect(tailTrace).toConformTo(COUNTER_SPEC, {
      model: "two",
      requireActions: ["incr"],
      requireFields: ["x", "done"],
    });

    // 4. One-line Cloudflare Tail Worker bridge (`createSpockTailHandler`) streaming
    //    auxiliary Worker/DO console logs straight into the host SPOCK_TRACE bridge.
    const handler = createSpockHandler({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });
    const mockBinding = {
      fetch(url: string, init?: { method?: string; body?: string }) {
        return handler({
          url,
          method: init?.method ?? "POST",
          text: async () => init?.body ?? "{}",
        });
      },
    };
    const tailWorker = createSpockTailHandler({ session: "tail-bridge" });
    await tailWorker.tail(
      [
        {
          logs: [
            { level: "log", message: ["unrelated request log"] },
            { level: "log", message: [{ event: "init", x: 0, done: [] }] },
            { level: "info", message: [{ action: "incr", arg: "a", x: 1 }] },
          ],
        },
      ],
      { SPOCK_TRACE: mockBinding },
    );
    const checkRes = await mockBinding.fetch("https://spock.internal/session/check", {
      method: "POST",
      body: JSON.stringify({ session: "tail-bridge", spec: COUNTER_SPEC, model: "two", clear: true }),
    });
    expect(checkRes.status).toBe(200);
    const tailReport = JSON.parse(await checkRes.text()) as TraceReport;
    expect(tailReport.outcome.kind).toBe("matches");
    expect(tailReport.coverage?.missing_actions).toEqual([]);
    expect(tailReport.coverage?.missing_fields).toEqual([]);

    // 5. Vite/Vitest plugin config wires zero-boilerplate env vars cleanly.
    const cfg = spock({
      rootDir: PKG_ROOT,
      spec: COUNTER_SPEC,
      model: "two",
      captureConsole: true,
      requireActions: ["incr"],
      requireFields: ["x", "done"],
      maxStutters: 0,
    }).config() as { test: { env: Record<string, string>; setupFiles: string[] } };
    expect(cfg.test.env["VITEST_SPOCK_CAPTURE_CONSOLE"]).toBe("1");
    expect(cfg.test.env["VITEST_SPOCK_SPEC"]).toBe(COUNTER_SPEC);
    expect(cfg.test.env["VITEST_SPOCK_REQUIRE_ACTIONS"]).toBe("incr");
    expect(cfg.test.setupFiles).toContain("vitest-spock/node/setup");
  });
});

describe("autoVerifyConsole zero-boilerplate suite hook", () => {
  setupNodeSpock({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });
  autoVerifyConsole({
    spec: COUNTER_SPEC,
    model: "two",
    requireActions: ["incr"],
    requireFields: ["x", "done"],
    maxStutters: 0,
    requireAnyTrace: true,
    passthrough: false,
  });

  test("existing app code using only console.log gets verified automatically in afterEach", () => {
    console.log({ event: "init", x: 0, done: [] });
    console.info({ action: "incr", arg: "a", x: 1 });
  });
});

describe("P0-O: reject NaN, Infinity, and undefined instead of turning them into wildcards", () => {
  setupNodeSpock({ rootDir: PKG_ROOT, spockBin: SPOCK_BIN });

  test("toNdjson, toConformTo, captureConsole, and emitSpock reject NaN/Infinity/undefined", async () => {
    // NaN in state field
    const tNan = createTrace({ x: 0, done: [] }).step("incr", ["a"], { x: Number.NaN });
    expect(() => tNan.toNdjson()).toThrow(/trace line 2 \(state\.x\) is NaN/);
    await expect(expect(tNan).toConformTo(COUNTER_SPEC, { model: "two" })).rejects.toThrow(
      /state\.x.*NaN/,
    );

    // Infinity / -Infinity in state field
    const tInf = createTrace({ x: 0, done: [] }).step("incr", ["a"], { x: Number.POSITIVE_INFINITY });
    expect(() => tInf.toNdjson()).toThrow(/trace line 2 \(state\.x\) is Infinity/);

    // Explicit undefined in state field
    const tUndef = createTrace({ x: 0, done: [] }).step("incr", ["a"], { x: undefined });
    expect(() => tUndef.toNdjson()).toThrow(/trace line 2 \(state\.x\) is undefined/);

    // Undefined in nested array / args
    const tArr = createTrace({ x: 0, done: [] }).step("incr", [undefined], { x: 1 });
    expect(() => tArr.toNdjson()).toThrow(/trace line 2 \(args\[0\]\) is undefined/);

    // captureConsole preserves explicit undefined fields so they are caught, not dropped
    const cap = captureConsole();
    try {
      console.log({ event: "init", x: 0, done: [] });
      console.log({ action: "incr", arg: "a", x: undefined });
    } finally {
      cap.restore();
    }
    expect(() => cap.trace.toNdjson()).toThrow(/state\.x.*undefined/);

    // Live Cloudflare emitSpock rejects NaN before JSON.stringify
    const dummyBinding = {
      async fetch() {
        return { ok: true, status: 200, text: async () => "{}" };
      },
    };
    await expect(
      emitSpock({ SPOCK_TRACE: dummyBinding }, "s", { action: "incr", state: { x: Number.NaN } }),
    ).rejects.toThrow(/state\.x.*NaN/);
  });

  test("P2-AC & P3: reject class instances, Map/Set, toJSON, cycles; unwrap spock envelope & preserve numeric time", () => {
    class Box {
      #a: number;
      constructor(a: number) {
        this.#a = a;
      }
      get a() {
        return this.#a;
      }
    }
    const tClass = createTrace({ x: 0, p: new Box(3) });
    expect(() => tClass.toNdjson()).toThrow(/Box instance/);

    const tMap = createTrace({ m: new Map([["a", 1]]) });
    expect(() => tMap.toNdjson()).toThrow(/Map instance/);

    const tSet = createTrace({ s: new Set([1, 2]) });
    expect(() => tSet.toNdjson()).toThrow(/Set instance/);

    const tToJson = createTrace({
      p: {
        a: 1,
        toJSON() {
          return undefined;
        },
      },
    });
    expect(() => tToJson.toNdjson()).toThrow(/custom toJSON/);

    const cyc: Record<string, unknown> = { a: 1 };
    cyc["self"] = cyc;
    expect(() => createTrace({ c: cyc }).toNdjson()).toThrow(/circular reference/);

    // P3: defaultRecordMapper preserves numeric `time: 3` and unwraps `{ spock: { ... } }`
    const flat = defaultRecordMapper({ action: "State::tick", time: 3, x: 1 });
    expect(flat).toEqual({ action: "State::tick", state: { time: 3, x: 1 } });
    const nested = defaultRecordMapper({
      level: "info",
      spock: { action: "State::tick", state: { time: 3, x: 1 } },
    });
    expect(nested).toEqual({ action: "State::tick", state: { time: 3, x: 1 } });
  });
});
