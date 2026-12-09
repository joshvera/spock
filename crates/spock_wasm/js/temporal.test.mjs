import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { check, initSync } from "../pkg/spock.js";
import { module } from "./common.mjs";

initSync({ module });

const source = (name) =>
  readFileSync(new URL(`../../../specs/${name}.spock`, import.meta.url), "utf8");

test("the VM checks branching, change bounds and past-time histories in wasm", () => {
  const recovery = source("recovery_choices");
  assert.equal(check(recovery, { model: "recoverable" }).outcome.kind, "ok");
  const missingExit = check(recovery, { model: "no_rollback" });
  assert.equal(missingExit.outcome.name, "State::both_exits");
  assert.equal(missingExit.trace_kind, "branching_prefix");
  const orders = source("shipping_history");
  assert.equal(check(orders, { model: "signed_orders" }).outcome.kind, "ok");
  const missingSignoff = check(orders, { model: "missing_signoff" });
  assert.equal(missingSignoff.outcome.kind, "property");
  assert.equal(missingSignoff.outcome.name, "State::signed_before_shipping");
  assert.equal(missingSignoff.trace.length, 3);
});

test("a fair target must admit a fair continuation after the shortest prefix", () => {
  const recovery = source("fair_recovery");
  const report = check(recovery, { model: "fair" });
  assert.equal(report.outcome.kind, "ok");
  assert.deepEqual(report.trace, []);
  assert.deepEqual(report.unchecked, []);
  assert.deepEqual(report.witnesses, [{
    kind: "fair_reachability", name: "State::fair_repair", trace: [
      { action: null, args: [], state: { phase: 0 } },
      { action: "State::move_to", args: [2], state: { phase: 2 } },
    ],
  }]);
  const fails = check(recovery, { model: "unfair_parking" });
  assert.equal(fails.outcome.name, "State::fair_park");
  assert.equal(fails.trace_kind, "branching_prefix");
  assert.equal(fails.witnesses, undefined);
});

test("a random retry is not a scheduler choice to idle", () => {
  const retry = source("retrying_delivery");
  assert.equal(check(retry, { model: "retry" }).outcome.kind, "ok");
  const report = check(retry, { model: "may_park" });
  assert.equal(report.outcome.name, "State::has_a_chance");
  assert.equal(report.trace_kind, "probability_initial");
});

test("fixed-width values make the wasm round trip without a JS number", () => {
  const packets = source("packet_sequence");
  assert.equal(check(packets, { model: "wrapped" }).outcome.kind, "ok");
  const failure = check(packets, { model: "no_reuse" });
  assert.equal(failure.outcome.name, "State::never_zero");
  assert.deepEqual(failure.trace[0].state.stream, { type: "u64", value: "18446744073709551615" });
  assert.deepEqual(failure.trace.at(-1).state.number, { type: "u8", value: "0" });
});
