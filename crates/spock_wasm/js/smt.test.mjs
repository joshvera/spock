// The real wasm package, including the JS guard and the native solver's clockless paths.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { check, initSync, prove } from "../pkg/spock.js";

initSync({ module: readFileSync(new URL("../pkg/spock_wasm_bg.wasm", import.meta.url)) });

const counter = `
struct State { x: Int }
impl State {
  action init() -> State { State { x: 0 } }
  action inc(self) -> State { State { x: self.x + 1 } }
  fn safe(self) -> Bool { self.x >= 0 }
  fn bounded(self) -> Bool { self.x <= 1 }
}
model safe { init = State::init; next = State::inc; invariants = [State::safe]; }
model broken { init = State::init; next = State::inc; invariants = [State::bounded]; }
`;

test("prove distinguishes an inductive invariant from a failed step", () => {
  const proof = prove(counter, { path: "count.spock", model: "safe", text: true });
  assert.equal(proof.spec, "count.spock");
  assert.equal(proof.outcome.kind, "proved");
  assert.equal(proof.proved, proof.obligations);
  assert.ok(proof.proved > 0);
  assert.match(proof.text, /proved/);
  assert.deepEqual(proof.unchecked, ["deadlock"]);
  const failure = prove(counter, { model: "broken" });
  assert.equal(failure.outcome.kind, "failed");
  assert.equal(failure.failures[0].kind, "step_inductive");
});

test("symbolic depth counts transitions, including depth zero", () => {
  const options = { model: "broken", symbolic: true, text: true };
  for (const depth of [0, 1]) {
    const report = check(counter, { ...options, depth });
    assert.equal(report.outcome.kind, "ok");
    assert.equal(report.depth_checked, depth);
  }
  const report = check(counter, { ...options, depth: 2 });
  assert.equal(report.mode, "symbolic");
  assert.equal(report.outcome.kind, "invariant");
  assert.deepEqual(report.trace.map((step) => step.state.x), [0, 1, 2]);
  assert.match(report.text, /bounded/);
});

test("contradictory assumptions cannot yield a proof", () => {
  const source = `
    const N: Int;
    fn positive() -> Bool { N > 0 }
    fn negative() -> Bool { N < 0 }
    ${counter.replace("model safe {", "model safe { assumptions = [positive, negative];")}
  `;
  const result = prove(source, { model: "safe" });
  assert.equal(result.outcome.kind, "failed");
  assert.equal(result.failures[0].kind, "vacuity");
  const abstract = source.replace("assumptions = [positive, negative];", "assumptions = [positive];");
  const options = { model: "safe" };
  assert.equal(check(abstract, options).outcome.kind, "error");
  assert.equal(check(abstract, { ...options, symbolic: true, depth: 1 }).outcome.kind, "ok");
  assert.equal(prove(abstract, options).outcome.kind, "proved");
});

test("unsupported options and load errors do not silently weaken the request", () => {
  assert.throws(() => prove(counter, { solver: "z3" }), /unknown field/);
  assert.equal(prove("not a spec").outcome.kind, "error");
  const options = { model: "safe", depth: 1 };
  assert.equal(check(counter, options).outcome.kind, "error");
  assert.equal(check(counter, { ...options, symbolic: true, maxDistinct: 1 }).outcome.kind, "error");
  assert.equal(prove(counter, { model: "safe" }).outcome.kind, "proved");
});

test("a disabled initializer cannot prove a state predicate", () => {
  const source = counter.replace("State { x: 0 }", "require false; State { x: 0 }");
  const report = prove(source, { model: "safe", text: true });
  assert.equal(report.outcome.kind, "failed");
  assert.equal(report.failures[0].kind, "vacuity");
  assert.equal(report.failed, 1);
  assert.match(report.text, /init has no enabled branch/);
});

test("contract diagnostics survive the VM, bounded checker and native prover", () => {
  const source = `fn bump(n: Int) -> Int requires n >= 0 ensures result > n { n }
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { State { x: bump(self.x) } }
}
model m { init = State::init; next = State::next; deadlock = false; }`;
  const opts = { path: "contract.spock", model: "m" };
  for (const symbolic of [false, true]) {
    const report = check(source, symbolic ? { ...opts, symbolic, depth: 2 } : opts);
    assert.equal(report.outcome.kind, "contract");
    assert.equal(report.outcome.name, "bump");
    assert.equal(report.outcome.clause, "ensures");
    assert.equal(report.outcome.location.line, 1);
    assert.equal(report.trace[0].state.x, 0);
    if (!symbolic) {
      assert.deepEqual(report.outcome.args, [0]);
      assert.equal(report.outcome.result, 0);
    }
  }
  const report = prove(source, opts);
  assert.equal(report.outcome.kind, "failed");
  assert.ok(report.failures.some((failure) => failure.target === "ensures bump"));
});
