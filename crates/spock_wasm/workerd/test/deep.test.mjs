// The most deeply nested specs the module takes check in workerd, whose stack the module's
// frames share with V8's, as in a browser (RFD0011). The shapes are the playground's, one for
// each way of nesting the front end limits: each at the deepest the module takes, found in
// node, where the limits are the same, then checked in a Worker, the first while it is cold.
// Needs the module built (crates/spock_wasm/build.sh).
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { createTestHarness } from "wrangler";
import { module } from "../../js/common.mjs";
import { SHAPES, deepest } from "../../js/deep-shapes.mjs";
import { initSync } from "../../pkg/spock.js";

initSync({ module });

const CONFIG = new URL("../wrangler.jsonc", import.meta.url).pathname;
const server = createTestHarness({ workers: [{ configPath: CONFIG }] });
before(() => server.listen());
after(() => server.close());

test("the most deeply nested specs the module takes check in a Worker", async () => {
  for (const [shape, make] of Object.entries(SHAPES)) {
    const n = deepest(make);
    assert.ok(n > 1 && n < 1023, `${shape}: the module takes ${n}`);
    const response = await server.getWorker().fetch("/check", {
      method: "POST",
      body: JSON.stringify({ source: make(n) }),
    });
    const { report, thrown } = await response.json();
    assert.ok(report, `${shape} at ${n} threw ${JSON.stringify(thrown)}`);
    assert.equal(report.outcome.kind, "ok", `${shape} at ${n}: ${JSON.stringify(report.outcome)}`);
  }
});
