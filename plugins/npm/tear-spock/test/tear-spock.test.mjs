import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { gen, property, PropertyFailureError } from "@anomaly/tear/pbt";
import { host, isLocalTest, isTest } from "@anomaly/tear/mbt";
import {
  assertConforms,
  assertConformsSync,
  checkTrace,
  checkTraceSync,
  createDriveHandler,
  createSpockTrace,
  findSpockBinary,
  hostToDriveDriver,
  runDrive,
  runHostDrive,
  SpockConformanceError,
  stripActionPrefix,
  toNdjson,
  withSpock,
} from "../dist/index.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const PKG_DIR = resolve(HERE, "..");
const SPEC = join(HERE, "fixtures", "stock_ledger.spock");
const TEAR_FIXTURE = join(HERE, "fixtures", "warehouse.tear.ts");
const TEAR_BIN = join(PKG_DIR, "node_modules", ".bin", "tear");

function requireSpockBin() {
  const bin = findSpockBinary({ rootDir: PKG_DIR });
  assert.ok(bin, "SPOCK_BIN or `spock` on PATH must be available for tear-spock tests");
  return bin;
}

test("createSpockTrace validates strict JSON faithfulness", () => {
  const rec = createSpockTrace()
    .init({ free: 2, held: 0 })
    .step({ free: 1, held: 1 }, "reserve", []);
  assert.equal(rec.length, 2);
  assert.equal(
    rec.toNdjson(),
    '{"state":{"free":2,"held":0}}\n{"action":"reserve","args":[],"state":{"free":1,"held":1}}\n',
  );

  // Later mutation of caller object must not alter recorded snapshot.
  const state = { free: 2, held: 0 };
  const snapRec = createSpockTrace().init(state);
  state.free = 999;
  assert.deepEqual(snapRec.lines()[0]?.state, { free: 2, held: 0 });

  assert.throws(() => toNdjson([{ state: { free: undefined } }]), TypeError);
  assert.throws(() => toNdjson([{ state: { free: Number.NaN } }]), RangeError);
  assert.throws(() => toNdjson([{ state: { free: Number.POSITIVE_INFINITY } }]), RangeError);
  assert.throws(() => toNdjson([{ state: { free: 1n } }]), TypeError);
  assert.throws(() => toNdjson([{ state: { m: new Map() } }]), TypeError);
  assert.throws(() => toNdjson([{ state: { toJSON: () => ({}) } }]), TypeError);

  const cyc = {};
  cyc.self = cyc;
  assert.throws(() => toNdjson([{ state: cyc }]), TypeError);
});

test("checkTrace and assertConforms verify matching, diverging, and invariant traces", async () => {
  const spockBin = requireSpockBin();

  const healthy = createSpockTrace()
    .init({ free: 2, held: 0 })
    .step({ free: 1, held: 1 }, "reserve", [])
    .step({ free: 2, held: 0 }, "cancel", []);

  const ok = await assertConforms(healthy, { spec: SPEC, model: "conserved", spockBin });
  assert.equal(ok.outcome.kind, "matches");
  assert.equal(ok.matched, 3);

  const okSync = assertConformsSync(healthy, { spec: SPEC, model: "conserved", spockBin });
  assert.equal(okSync.outcome.kind, "matches");

  // Diverging trace: cancel drops the returned unit.
  const buggy = createSpockTrace()
    .init({ free: 2, held: 0 })
    .step({ free: 1, held: 1 }, "reserve", [])
    .step({ free: 1, held: 0 }, "cancel", []);

  await assert.rejects(
    () => assertConforms(buggy, { spec: SPEC, model: "conserved", spockBin }),
    (err) => {
      assert.ok(err instanceof SpockConformanceError);
      assert.equal(err.exitCode, 14);
      assert.equal(err.report.outcome.kind, "diverges");
      assert.equal(err.report.outcome.line, 3);
      assert.match(err.message, /2\/3 state\(s\) matched/);
      assert.match(err.message, /why:/);
      assert.match(err.message, /free: spec expects 2, observed 1/);
      assert.match(err.message, /trace:/);
      assert.ok(err.failure, "conformance failure must attach Tear failure payload");
      assert.equal(err.failure.name, "spock.diverges");
      return true;
    },
  );

  // Coverage gate options + --no-daemon support.
  const partial = createSpockTrace()
    .init({ free: 2, held: 0 })
    .step({ free: 1, held: 1 }, "reserve", []);
  await assert.rejects(
    () =>
      assertConforms(partial, {
        spec: SPEC,
        model: "conserved",
        spockBin,
        requireAllActions: true,
        daemon: false,
      }),
    (err) => {
      assert.ok(err instanceof SpockConformanceError);
      assert.equal(err.exitCode, 16);
      assert.equal(err.report.outcome.kind, "coverage");
      assert.match(err.message, /coverage errors:/);
      assert.match(err.message, /State::cancel/);
      return true;
    },
  );

  // `expect = invariant(...)` on `lost_unit` must NEVER waive a trace invariant violation.
  const lostUnitRes = checkTraceSync(buggy, { spec: SPEC, model: "lost_unit", spockBin });
  assert.equal(lostUnitRes.exitCode, 12);
  assert.equal(lostUnitRes.report.outcome.kind, "invariant");
  assert.equal(lostUnitRes.report.outcome.name, "State::conservation");

  // Missing binary / nonexistent spec report as setup defect (no Tear assertion payload).
  const missingSpec = await checkTrace(healthy, {
    spec: join(HERE, "fixtures", "does-not-exist.spock"),
    spockBin,
  });
  assert.equal(missingSpec.report.outcome.kind, "error");
  const setupErr = new SpockConformanceError(
    missingSpec.report,
    missingSpec.exitCode,
    missingSpec.ndjson,
  );
  assert.equal(setupErr.failure, undefined);
});

test("@anomaly/tear/pbt shrinks random command sequences against spock trace", () => {
  const spockBin = requireSpockBin();
  const opGen = gen.oneOf(gen.constant("reserve"), gen.constant("cancel"));
  const seqGen = gen.array(opGen, { minLength: 1, maxLength: 8 });

  const runWarehouse = (ops, dropCredit) => {
    let free = 2;
    let held = 0;
    const rec = createSpockTrace().init({ free, held });
    for (const op of ops) {
      if (op === "reserve" && free > 0) {
        free -= 1;
        held += 1;
        rec.step({ free, held }, "reserve", []);
      } else if (op === "cancel" && held > 0) {
        held -= 1;
        if (!dropCredit) free += 1;
        rec.step({ free, held }, "cancel", []);
      }
    }
    assertConformsSync(rec, { spec: SPEC, model: "conserved", spockBin });
  };

  const failureDir = mkdtempSync(join(tmpdir(), "tear-spock-pbt-"));
  try {
    const healthyReport = property(seqGen, (ops) => runWarehouse(ops, false)).check({
      maxRuns: 25,
      seed: 42,
      failureDir,
    });
    assert.equal(healthyReport.status, "passed");

    assert.throws(
      () =>
        property(seqGen, (ops) => runWarehouse(ops, true)).check({
          maxRuns: 40,
          seed: 42,
          failureDir,
        }),
      (err) => {
        assert.ok(err instanceof PropertyFailureError);
        // Tear's shrinker minimizes the failing sequence down to ["reserve", "cancel"]!
        assert.deepEqual(err.minimalArgs, [["reserve", "cancel"]]);
        assert.ok(typeof err.token === "string" && err.token.startsWith("tpbt1_"));
        return true;
      },
    );
  } finally {
    rmSync(failureDir, { recursive: true, force: true });
  }
});

test(
  "withSpock integrates end-to-end with real `@anomaly/tear` CLI (healthy, planted bug + shrink, exact replay)",
  { timeout: 30_000 },
  () => {
  const spockBin = requireSpockBin();
  const env = { ...process.env, SPOCK_BIN: spockBin };

  // 1. Healthy run passes cleanly.
  const healthyOut = execFileSync(
    TEAR_BIN,
    ["test", TEAR_FIXTURE, "--runs", "12", "--seed", "7"],
    { cwd: PKG_DIR, env, encoding: "utf8" },
  );
  assert.match(healthyOut, /ok|pass|12/i);

  // 2. Planted bug fails, shrinks, reports Spock divergence, and emits a replay token.
  let failedOut = "";
  let exitCode = 0;
  try {
    execFileSync(
      TEAR_BIN,
      ["test", TEAR_FIXTURE, "--plant-bug", "--runs", "20", "--seed", "7"],
      { cwd: PKG_DIR, env, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    );
  } catch (err) {
    exitCode = err.status ?? 1;
    failedOut = `${err.stdout ?? ""}\n${err.stderr ?? ""}`;
  }
  assert.notEqual(exitCode, 0, "planted bug must fail `tear test`");
  assert.match(failedOut, /assert:spock\.diverges/);
  assert.match(failedOut, /spock trace diverged at line \d+/i);
  const tokenMatch = failedOut.match(/tpbt1_[A-Za-z0-9_-]+/);
  assert.ok(tokenMatch, `expected a tpbt1_ replay token in tear output:\n${failedOut}`);

  // 3. Replaying the exact token reproduces the same Spock divergence deterministically.
  let replayOut = "";
  let replayExit = 0;
  try {
    execFileSync(
      TEAR_BIN,
      ["test", TEAR_FIXTURE, "--plant-bug", "--replay", tokenMatch[0]],
      { cwd: PKG_DIR, env, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    );
  } catch (err) {
    replayExit = err.status ?? 1;
    replayOut = `${err.stdout ?? ""}\n${err.stderr ?? ""}`;
  }
  assert.notEqual(replayExit, 0, "replay must reproduce the failure");
  assert.match(replayOut, /assert:spock\.diverges/);
  assert.match(replayOut, /spock trace diverged at line \d+/i);
});

test("withSpock supports concurrent rounds and process-host defaultAct without touching w.state", async () => {
  const spockBin = requireSpockBin();
  const sent = [];

  const wrapped = withSpock(
    {
      kind: "tear-test",
      id: "process-host-default-act",
      maxSteps: 2,
      concurrency: 2,
      hosts: { ledger: {} },
      choices: () => [],
    },
    {
      spec: SPEC,
      model: "conserved",
      spockBin,
      observe: (w) => w.snapshots.ledger,
      action: (a) => a.ledger,
    },
  );
  assert.equal(isTest(wrapped), true);
  assert.equal(isLocalTest(wrapped), false);

  const makeWorld = (step, snap) => ({
    state: Object.freeze({}),
    step,
    seed: 1n,
    nowNs: 0n,
    snapshots: { ledger: snap },
    hosts: { ledger: { send: (a) => sent.push(a) } },
    services: {},
    env: {
      hold() {},
      release() {},
      advance() {},
      cut() {},
      restart() {},
      evict() {},
    },
  });

  // Boot (step 0)
  await wrapped.check(makeWorld(0, { free: 2, held: 0 }));

  // Step 1: single action routed through defaultAct -> sends to w.hosts.ledger
  await wrapped.act(makeWorld(1, { free: 2, held: 0 }), { ledger: "reserve" });
  assert.deepEqual(sent, ["reserve"]);
  await wrapped.check(makeWorld(1, { free: 1, held: 1 }));

  // Step 2: two concurrent actions in the same tick -> unlabeled state observation still matches!
  await wrapped.act(makeWorld(2, { free: 1, held: 1 }), { ledger: "reserve" });
  await wrapped.act(makeWorld(2, { free: 1, held: 1 }), { ledger: "cancel" });
  // After reserve + cancel, net state is { free: 1, held: 1 } (2 steps = hidden step or 0 steps? Wait:
  // with 1 step { free: 2, held: 0 }, spock trace matches cleanly with unlabeled action!)
  await wrapped.check(makeWorld(2, { free: 2, held: 0 }));
});

test("drive helpers (runDrive + runHostDrive) serve mode = drive JSON stdio protocol", async () => {
  assert.equal(stripActionPrefix("State::reserve"), "reserve");
  assert.equal(stripActionPrefix("cancel"), "cancel");

  let closedCount = 0;
  const ledgerHost = host({
    open: (ctx) => ({
      free: 2,
      held: 0,
      dropCredit: ctx.bug === "drop-credit",
    }),
    act: (app, action) => {
      if (action === "reserve") {
        if (app.free <= 0) throw new Error("no free stock");
        app.free -= 1;
        app.held += 1;
      } else if (action === "cancel") {
        if (app.held <= 0) throw new Error("no held stock");
        app.held -= 1;
        if (!app.dropCredit) app.free += 1;
      } else {
        throw new Error(`unknown action: ${String(action)}`);
      }
      return { free: app.free, held: app.held };
    },
    observe: (app) => ({ free: app.free, held: app.held }),
    close: () => {
      closedCount += 1;
    },
  });

  // 1. Direct createDriveHandler unit check with hostToDriveDriver
  const driver = hostToDriveDriver(ledgerHost, { bug: "drop-credit" });
  const handler = createDriveHandler(driver);
  assert.deepEqual(
    await handler(JSON.stringify({ op: "reset", run: 0, seed: 42, faults: {} })),
    { state: { free: 2, held: 0 } },
  );
  assert.deepEqual(
    await handler(JSON.stringify({ op: "step", action: "State::reserve", args: [] })),
    { state: { free: 1, held: 1 } },
  );
  assert.deepEqual(
    await handler(JSON.stringify({ op: "step", action: "State::cancel", args: [] })),
    { state: { free: 1, held: 0 } },
  );
  assert.equal(await handler(JSON.stringify({ op: "quit" })), null);
  assert.equal(closedCount, 1);

  // 2. Full stream loop via runHostDrive (healthy host + error handling)
  const input = new PassThrough();
  const output = new PassThrough();
  const chunks = [];
  output.on("data", (c) => chunks.push(c.toString("utf8")));

  const done = runHostDrive(ledgerHost, { input, output });
  input.write(`${JSON.stringify({ op: "reset", run: 0, seed: 1, faults: { drop: 5 } })}\n`);
  input.write(`${JSON.stringify({ op: "step", action: "State::cancel", args: [] })}\n`);
  input.write(`${JSON.stringify({ op: "step", action: "State::reserve", args: [] })}\n`);
  input.write(`${JSON.stringify({ op: "step", action: "State::cancel", args: [] })}\n`);
  input.write(`${JSON.stringify({ op: "quit" })}\n`);
  input.end();
  await done;

  assert.equal(closedCount, 2);
  const responses = chunks
    .join("")
    .trim()
    .split("\n")
    .map((l) => JSON.parse(l));
  assert.deepEqual(responses, [
    { state: { free: 2, held: 0 } },
    { error: "no held stock" },
    { state: { free: 1, held: 1 } },
    { state: { free: 2, held: 0 } },
  ]);

  // 3. Plain runDrive with custom driver
  const in2 = new PassThrough();
  const out2 = new PassThrough();
  const chunks2 = [];
  out2.on("data", (c) => chunks2.push(c.toString("utf8")));
  const done2 = runDrive(
    {
      reset: () => ({ free: 2, held: 0 }),
      step: (action) => ({ free: action === "reserve" ? 1 : 2, held: action === "reserve" ? 1 : 0 }),
    },
    { input: in2, output: out2 },
  );
  in2.write(`${JSON.stringify({ op: "reset", run: 0, seed: 0 })}\n`);
  in2.write(`${JSON.stringify({ op: "step", action: "State::reserve", args: [] })}\n`);
  in2.write(`${JSON.stringify({ op: "quit" })}\n`);
  in2.end();
  await done2;
  assert.deepEqual(
    chunks2
      .join("")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l)),
    [{ state: { free: 2, held: 0 } }, { state: { free: 1, held: 1 } }],
  );
});

/** A stand-in `spock` that answers any trace with `outcome` and exits `status`. */
function answering(dir, outcome, status) {
  const bin = join(dir, `spock-${status}-${outcome.cause ?? "none"}`);
  const report = JSON.stringify({ version: 1, outcome });
  writeFileSync(bin, `#!/bin/sh\ncat >/dev/null\necho '${report}'\nexit ${status}\n`, { mode: 0o755 });
  return bin;
}

test("exit 20 goes with an error of cause budget, and only with it", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "tear-spock-budget-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const error = { kind: "error", message: "stopped", line: null, location: null };
  const budget = { ...error, cause: "budget" };
  const check = async (outcome, status) => {
    const options = { spec: SPEC, spockBin: answering(dir, outcome, status) };
    const { report } = await checkTrace("{}\n", options);
    assert.deepEqual(checkTraceSync("{}\n", options).report, report);
    return report.outcome;
  };

  assert.deepEqual(await check(budget, 20), budget);
  assert.deepEqual(await check(error, 150), error);
  assert.match((await check(error, 20)).message, /exit code 20 disagreed/);
  assert.match((await check(budget, 150)).message, /exit code 150 disagreed/);
});
