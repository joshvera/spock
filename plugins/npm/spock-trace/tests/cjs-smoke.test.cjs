"use strict";

const assert = require("node:assert/strict");
const path = require("node:path");
const { describe, test } = require("node:test");
const { expectConforms } = require("../dist/cjs/index.js");
const { DstRng, DstEmitter, createSpy, createBarrier } = require("../dist/cjs/dst.js");

const SPEC = path.resolve(__dirname, "../examples/stock_ledger/spec/stock_ledger.spock");

describe("spock-trace (CJS)", () => {
  test("require('spock-trace') works in CommonJS", async () => {
    const report = await expectConforms(SPEC, "conserved", (rec) => {
      rec.init({ free: 2, held: 0 });
      rec.step("reserve", { free: 1, held: 1 });
      rec.step("cancel", { free: 2, held: 0 });
    });
    assert.equal(report.outcome.kind, "matches");
  });

  test("require('spock-trace/dst') works in CommonJS", async () => {
    const rng = new DstRng(7);
    assert.equal(rng.nextU64(), new DstRng(7).nextU64());
    const lines = [];
    new DstEmitter((l) => lines.push(l)).init({ ok: true });
    assert.equal(lines.length, 1);
    const spy = createSpy((x) => x + 1);
    assert.equal(spy(4), 5);
    const barrier = createBarrier();
    const p = barrier.wait("go");
    assert.equal(barrier.release("go"), 1);
    await p;
  });
});
