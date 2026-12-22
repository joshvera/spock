import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import bundledBinary from "./bin/bundled.cjs";

// Spock Int can exceed JS's safe range. Do not write a rounded argument into a regression.
// Fixed-width words already use Spock's typed decimal-string encoding and stay untouched.
function requireExactNumbers(value) {
  if (typeof value === "number" && !Number.isSafeInteger(value)) {
    throw new Error("cannot pin an action argument that is not a safe JavaScript integer");
  }
  if (value !== null && typeof value === "object") {
    for (const child of Object.values(value)) requireExactNumbers(child);
  }
}

function inputs(trace) {
  const init = Array.isArray(trace) && trace[0];
  if (init?.action !== null || !Array.isArray(init.args) || init.args.length !== 0) {
    throw new Error("expected a trace starting at Init without arguments");
  }
  return trace.slice(1).map((step, i) => {
    if (typeof step?.action !== "string" || !step.action || !Array.isArray(step.args)) {
      throw new Error(`trace step ${i + 2} has no concrete action and argument list`);
    }
    requireExactNumbers(step.args);
    return { action: step.action, args: step.args };
  });
}

function target(invariant, stepProperty) {
  if ((invariant === undefined) === (stepProperty === undefined)) {
    throw new TypeError("choose exactly one invariant or stepProperty");
  }
  return invariant === undefined
    ? { kind: "step_property", name: stepProperty, exit: 13 }
    : { kind: "invariant", name: invariant, exit: 12 };
}

/** Pin the inputs to a named state or transition, never the model's predicted observations. */
export function pinActions(output, { spec, model, invariant, stepProperty, maxDistinct = 10_000, timeoutMs = 10_000 }) {
  const goal = target(invariant, stepProperty);
  for (const [key, value] of Object.entries({ spec, model, goal: goal.name, output })) {
    if (typeof value !== "string" || !value.trim()) throw new TypeError(`provide a nonempty ${key}`);
  }
  for (const [key, value] of Object.entries({ maxDistinct, timeoutMs })) {
    if (!Number.isSafeInteger(value) || value <= 0 || value > 2 ** 31 - 1) {
      throw new RangeError(`${key} must be an integer between 1 and 2147483647`);
    }
  }

  const check = spawnSync(bundledBinary(),
    ["check", spec, "--model", model, "--ignore-expect", "--json", "--no-cache", "--workers", "1", "--max-distinct", String(maxDistinct)],
    { encoding: "utf8", timeout: timeoutMs, killSignal: "SIGKILL", maxBuffer: 4 * 1024 * 1024 },
  );
  if (check.error) throw check.error;
  if (check.signal) throw new Error(`spock check terminated by ${check.signal}`);
  let report;
  try {
    report = JSON.parse(check.stdout);
  } catch (cause) {
    throw new Error(`spock check returned no readable report (exit ${check.status}): ${check.stderr.trim()}`, { cause });
  }
  if (report?.version !== 1 || report.spec !== spec || report.model !== model) {
    throw new Error(`expected a version-1 check report for ${spec} / ${model}: ${JSON.stringify(report?.outcome)}`);
  }
  if (check.status !== goal.exit || report.outcome?.kind !== goal.kind || report.outcome.name !== goal.name) {
    throw new Error(`expected ${goal.kind} ${goal.name}; got ${JSON.stringify(report.outcome)} (exit ${check.status})`);
  }
  // A witness may be found on the same BFS frontier where the checker crosses its cap.
  if (!Number.isSafeInteger(report.distinct) || report.distinct < 1 || report.distinct > maxDistinct) {
    throw new Error(`cannot pin: ${report.distinct} distinct states, limit ${maxDistinct}`);
  }
  if (!Array.isArray(report.unchecked) || report.unchecked.length !== 0) {
    throw new Error(`cannot pin a case with unchecked or unknown obligations: ${JSON.stringify(report.unchecked)}`);
  }

  const actions = inputs(report.trace);
  mkdirSync(dirname(output), { recursive: true });
  // A normal rerun (or a different BFS tie) must never silently replace a saved case.
  writeFileSync(output, JSON.stringify(actions, null, 2) + "\n", { flag: "wx" });
}
