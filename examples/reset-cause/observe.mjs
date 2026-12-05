import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Subject, share } from "rxjs";

// The pin supplies only inputs. All five fields below come from public
// handles or callbacks, sampled before the next operation or cleanup.
export function observe(steps, { resetOnComplete = true } = {}) {
  const source = new Subject();
  const gate = new Subject();
  const notices = [];
  let subscription;
  let leaveCalls = 0;
  const shared = source.pipe(share({
    resetOnComplete,
    resetOnRefCountZero: () => { leaveCalls++; return gate; },
  }));

  function snapshot() {
    return {
      handle: !subscription ? "NotJoined" : subscription.closed ? "Closed" : "Open",
      notices: [...notices],
      source_connected: source.observed,
      leave_calls: leaveCalls,
      gate_observed: gate.observed,
    };
  }

  function drive({ action, args }) {
    if (action === "State::join" && args.length === 0 && !subscription) {
      subscription = shared.subscribe({
        next: () => notices.push("Item"),
        complete: () => notices.push("Completed"),
        error: () => notices.push("Failed"),
      });
    } else if (action === "State::close" && args.length === 1 && subscription && !subscription.closed) {
      if (args[0] === "SourceCompleted") return source.complete();
      if (args[0] === "LastReaderLeft") return subscription.unsubscribe();
      throw new Error("unknown close cause: " + args[0]);
    } else {
      throw new Error("unknown or inapplicable input: " + action);
    }
  }

  const rows = [{ state: snapshot() }];
  try {
    assert.ok(Array.isArray(steps) && steps.length === 2, "expected two saved inputs");
    for (const step of steps) {
      assert.deepEqual(Object.keys(step).sort(), ["action", "args"]);
      assert.ok(Array.isArray(step.args));
      drive(step);
      rows.push({ ...step, state: snapshot() });
    }
    return rows;
  } finally {
    subscription?.unsubscribe();
    gate.next();
    source.complete();
    gate.complete();
    assert.ok(!source.observed && !gate.observed);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [, , file, flag, ...extra] = process.argv;
  if (!file || extra.length || (flag !== undefined && flag !== "--retain-completion")) {
    throw new Error("usage: node observe.mjs CASE.json [--retain-completion]");
  }
  const steps = JSON.parse(readFileSync(file, "utf8"));
  for (const row of observe(steps, { resetOnComplete: flag === undefined })) {
    console.log(JSON.stringify(row));
  }
}
