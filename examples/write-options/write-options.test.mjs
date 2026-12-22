import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { LRUCache } from "lru-cache";
import { observe } from "./observe.mjs";

const here = path => fileURLToPath(new URL(path, import.meta.url));
const read = path => JSON.parse(readFileSync(here(path), "utf8"));
assert.equal(read("./node_modules/lru-cache/package.json").version, "11.2.2");
assert.equal(fileURLToPath(import.meta.resolve("lru-cache")), here("./node_modules/lru-cache/dist/esm/index.js"));

function replay(name, status, matched) {
  const steps = read(name + ".json");
  const rows = observe(steps);
  assert.deepEqual(rows.slice(1).map(({ action, args }) => ({ action, args })), steps);
  for (const { state } of rows) {
    assert.deepEqual(Object.keys(state).sort(), ["after", "count", "dispose", "entries", "reply", "total"]);
  }
  const spec = here("../write_options.spock");
  const { SPOCK_BIN: _ignored, ...env } = process.env;
  const result = spawnSync(process.execPath, [here("./node_modules/spock-cli/bin/spock"),
    "trace", spec, "-", "--model", "two_keys", "--max-states", "8", "--max-stutters", "0",
    "--require-all-fields", "--require-all-actions", "--json"], {
    env, encoding: "utf8", timeout: 5000, maxBuffer: 256 * 1024,
    input: rows.map(row => JSON.stringify(row)).join("\n") + "\n",
  });
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stderr);
  const r = JSON.parse(result.stdout);
  assert.deepEqual([r.version, r.spec, r.model, r.states, r.matched], [1, spec, "two_keys", rows.length, matched]);
  assert.deepEqual([r.outcome.kind, r.outcome.line],
    status === 14 ? ["diverges", matched + 1] : ["matches", undefined]);
  return { args: steps.map(s => s.args), states: rows.map(s => s.state),
    differences: r.outcome.misses?.[0].why.differences };
}

const resident = (value, weight) => ({ key: "Resident", value, weight });
const peer = { key: "Peer", value: 1, weight: 2 };
const eviction = { key: "Resident", value: 1, reason: "Evict" };

test("vary only the value: the equal-value write keeps the obsolete charge and loses the resident", () => {
  const equal = replay("equal", 14, 2);
  const changed = replay("changed", 0, 4);
  assert.deepEqual(equal.args, [["Resident", 1, 2, false], ["Resident", 1, 1, false], ["Peer", 1, 2, false]]);
  assert.deepEqual(changed.args, [equal.args[0], ["Resident", 2, 1, false], equal.args[2]]);
  assert.deepEqual(equal.differences, [
    { path: "entries", seen: [resident(1, 2)], spec: [resident(1, 1)] },
    { path: "total", seen: 2, spec: 1 },
  ]);
  assert.deepEqual(equal.states[3].entries, [peer]);
  assert.deepEqual(equal.states[3].dispose, [eviction]);
  assert.deepEqual(changed.states[3].entries, [peer, resident(2, 1)]);
});

test("vary only overwrite suppression: an unrelated victim is gone in both cases", () => {
  const quiet = replay("quiet", 14, 2);
  const normal = replay("normal", 0, 3);
  assert.deepEqual(quiet.args, [["Resident", 1, 2, false], ["Peer", 1, 2, true]]);
  assert.deepEqual(normal.args, [quiet.args[0], ["Peer", 1, 2, false]]);
  assert.deepEqual(quiet.differences, [{ path: "after", seen: [], spec: [eviction] }]);
  assert.deepEqual(quiet.states[2], { ...normal.states[2], after: [] });
  assert.deepEqual(normal.states[2].dispose, [eviction]);
  assert.deepEqual(normal.states[2].after, [eviction]);
});

test("direct API, no checker: the second set returns the cache but leaves the old size", () => {
  const cache = new LRUCache({ maxSize: 3 });
  cache.set("Resident", 1, { size: 2 });
  assert.equal(cache.set("Resident", 1, { size: 1 }), cache);
  assert.deepEqual([cache.peek("Resident"), cache.info("Resident").size, cache.calculatedSize], [1, 2, 2]);
  cache.set("Peer", 1, { size: 2 });
  assert.equal(cache.has("Resident"), false);
});

test("direct API, no checker: an ordinary later set delivers the outstanding eviction", async () => {
  const after = [];
  const cache = new LRUCache({ maxSize: 3, disposeAfter: (...event) => after.push(event) });
  cache.set("Resident", 1, { size: 2 });
  cache.set("Peer", 1, { size: 2, noDisposeOnSet: true });
  assert.equal(cache.has("Resident"), false);
  assert.deepEqual(after, []);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(after, []);
  cache.set("Peer", 1, { size: 2 });
  assert.deepEqual(after, [[1, "Resident", "evict"]]);
});
