import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { EMPTY, Subject, share } from "rxjs";
import { observe } from "./observe.mjs";

const local = (path) => fileURLToPath(new URL(path, import.meta.url));
const require = createRequire(import.meta.url);
assert.equal(require.resolve("rxjs/package.json"), local("./node_modules/rxjs/package.json"));
assert.equal(require("rxjs/package.json").version, "7.8.2");

function replay(file, options) {
  const steps = JSON.parse(readFileSync(local(file), "utf8"));
  const rows = observe(steps, options);
  assert.deepEqual(rows.slice(1).map(({ action, args }) => ({ action, args })), steps);
  assert.deepEqual(rows.map(r => r.state.handle), ["NotJoined", "Open", "Closed"]);
  for (const row of rows) {
    assert.deepEqual(Object.keys(row.state).sort(),
      ["gate_observed", "handle", "leave_calls", "notices", "source_connected"]);
  }

  const { SPOCK_BIN: _ignored, ...env } = process.env;
  const spec = local("../reset_cause.spock");
  const run = spawnSync(process.execPath, [local("./node_modules/spock-cli/bin/spock"),
    "trace", spec, "-", "--model", "one_reader", "--json", "--max-states", "8",
    "--require-all-actions", "--require-all-fields", "--max-stutters", "0"], {
    env, encoding: "utf8", timeout: 5000, maxBuffer: 256 * 1024,
    input: rows.map(r => JSON.stringify(r)).join("\n") + "\n",
  });
  if (run.error) throw run.error;
  assert.equal(run.signal, null);
  const report = JSON.parse(run.stdout);
  assert.deepEqual([report.version, report.spec, report.model, report.states],
    [1, spec, "one_reader", rows.length]);
  return { status: run.status, report, last: rows.at(-1).state };
}

test("7.8.2: completion notifies the reader but also starts the last-unsubscribe notifier", () => {
  const { status, report, last } = replay("source_end.json");
  assert.deepEqual(last, { handle: "Closed", notices: ["Completed"], source_connected: false,
    leave_calls: 1, gate_observed: true });
  assert.deepEqual([status, report.outcome.kind, report.outcome.line, report.matched],
    [14, "diverges", 3, 2]);
  const [miss] = report.outcome.misses;
  assert.deepEqual(miss.why.differences, [
    { path: "leave_calls", seen: 1, spec: 0 },
    { path: "gate_observed", seen: true, spec: false },
  ]);
});

test("neighbor: the last reader leaves, so subscribing to the notifier is correct", () => {
  const { status, report, last } = replay("reader_leaves.json");
  assert.deepEqual(last, { handle: "Closed", notices: [], source_connected: true,
    leave_calls: 1, gate_observed: true });
  assert.deepEqual([status, report.outcome.kind, report.matched], [0, "matches", 3]);
});

test("configuration control: retaining completion does not start the notifier", () => {
  const { status, report, last } = replay("source_end.json", { resetOnComplete: false });
  assert.deepEqual(last, { handle: "Closed", notices: ["Completed"], source_connected: false,
    leave_calls: 0, gate_observed: false });
  assert.deepEqual([status, report.outcome.kind, report.matched], [0, "matches", 3]);
});

test("direct public API: even a built-in empty source starts the notifier on completion", () => {
  const gate = new Subject();
  let calls = 0;
  let completions = 0;
  try {
    const sub = EMPTY.pipe(share({ resetOnRefCountZero: () => { calls++; return gate; } }))
      .subscribe({ complete: () => { completions++; } });
    assert.deepEqual([sub.closed, completions, calls, gate.observed], [true, 1, 1, true]);
  } finally {
    gate.next();
    gate.complete();
  }
});
