// Measure linear memory written below wasm-ld's initial stack pointer.
// Build the JS package first, then run node js/stack.mjs from crates/spock_wasm.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { module } from "./common.mjs";
import { check, initSync } from "../pkg/spock.js";
import { SHAPES, deepest } from "./deep-shapes.mjs";

const { memory } = initSync({ module });
const stack = 8 * 1024 * 1024;
const bytes = () => new Uint8Array(memory.buffer, 0, stack);
// The wasm-ld stack comes before initialized data. Refuse other layouts.
assert.equal(new Uint8Array(memory.buffer).findIndex((b) => b !== 0), stack);
function probe(source) {
  const depths = [];
  for (const mark of [0xa5, 0x5a]) {
    bytes().fill(mark);
    const { outcome } = check(source);
    const first = bytes().findIndex((b) => b !== mark);
    assert.ok(first > 0);
    depths.push(stack - first);
    assert.ok(outcome.kind === "ok" ||
      (outcome.kind === "error" && /nested deeper/.test(outcome.message)));
  }
  return Math.max(...depths);
}
const shapes = [];
for (const [name, make] of Object.entries(SHAPES)) {
  const n = deepest(make);
  assert.equal(check(make(n)).outcome.kind, "ok");
  assert.match(check(make(n + 1)).outcome.message, /nested deeper/);
  shapes.push({ name, n, acceptedBytes: probe(make(n)), refusedBytes: probe(make(n + 1)) });
}
console.log(JSON.stringify({
  node: process.version, moduleSha256: createHash("sha256").update(module).digest("hex"),
  stackBytes: stack, shapes,
}, null, 2));
