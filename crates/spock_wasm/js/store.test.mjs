// This model interns enough compound values to fill more than 16 chunks of
// the wasm32 store. Native 64-bit arithmetic used to hide a chunk sizing bug.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { check, initSync } from "../pkg/spock.js";
import { module } from "./common.mjs";

initSync({ module });

test("the store keeps allocating full chunks on a large finite search", () => {
  const source = readFileSync(new URL("../../../specs/huang.spock", import.meta.url), "utf8");
  const report = check(source, { model: "five" });
  assert.equal(report.outcome.kind, "ok");
  assert.equal(report.distinct, 81_256);
  assert.equal(report.generated, 1_165_101);
  assert.equal(report.depth, 21);
});
