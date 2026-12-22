import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { LRUCache } from "lru-cache";

export function observe(steps) {
  const dispose = [], after = [];
  const record = list => (value, key, reason) => {
    // Keep identifying information and multiplicity, not just a count.
    assert.ok(reason === "evict" || reason === "set", reason);
    list.push({ key, value, reason: reason === "evict" ? "Evict" : "Overwrite" });
  };
  const cache = new LRUCache({ max: 2, maxSize: 3, dispose: record(dispose), disposeAfter: record(after) });

  function state(reply) {
    const entries = Array.from(cache, ([key, value]) => {
      const info = cache.info(key);
      assert.equal(info.value, value);
      return { key, value, weight: info.size };
    });
    return { entries, count: cache.size, total: cache.calculatedSize, reply,
      dispose: [...dispose], after: [...after] };
  }

  assert.ok(Array.isArray(steps) && steps.length >= 1 && steps.length <= 3);
  const events = [{ state: state("Initial") }];
  for (const step of steps) {
    assert.deepEqual(Object.keys(step).sort(), ["action", "args"]);
    assert.equal(step.action, "State::put");
    assert.ok(Array.isArray(step.args) && step.args.length === 4);
    const [key, value, size, noDisposeOnSet] = step.args;
    assert.ok(["Resident", "Peer"].includes(key) && [1, 2].includes(value) && [1, 2].includes(size));
    assert.equal(typeof noDisposeOnSet, "boolean");
    dispose.length = after.length = 0;
    const result = cache.set(key, value, { size, noDisposeOnSet });
    assert.equal(result, cache);
    events.push({ ...step, state: state("ReturnedCache") });
  }
  return events;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [, , file, ...extra] = process.argv;
  if (!file || extra.length) throw new Error("usage: node observe.mjs CASE.json");
  const steps = JSON.parse(readFileSync(file, "utf8"));
  for (const row of observe(steps)) console.log(JSON.stringify(row));
}
