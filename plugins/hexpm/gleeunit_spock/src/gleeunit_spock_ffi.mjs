import { spawnSync } from "node:child_process";
import { existsSync, readSync, statSync, writeSync } from "node:fs";
import { delimiter, isAbsolute, join, resolve } from "node:path";
import { Error as GleamError, Ok, toList } from "./gleam.mjs";
import { None, Some } from "../gleam_stdlib/gleam/option.mjs";
import {
  CheckerError,
  Coverage,
  Diverges,
  DriveInvalid,
  DriveQuit,
  DriveReset,
  DriveStep,
  Invariant,
  JsonArray,
  JsonBool,
  JsonFloat,
  JsonInt,
  JsonNull,
  JsonObject,
  JsonString,
  Matches,
  ProtocolError,
  Report,
  ResetContext,
  StepProperty,
} from "./gleeunit_spock.mjs";

const EXIT_FOR_KIND = {
  matches: 0,
  invariant: 12,
  step_property: 13,
  diverges: 14,
  coverage: 16,
  error: 150,
};

let activeCollector = null;

export function start_collector() {
  const prev = activeCollector;
  const lines = [];
  const handle = { lines, prev };
  activeCollector = handle;
  return handle;
}

export function finish_collector(handle) {
  activeCollector = handle.prev;
  if (handle.lines.length === 0) return "";
  return handle.lines.join("\n") + "\n";
}

export function emit_init(stateJson) {
  if (!activeCollector) return undefined;
  activeCollector.lines.push(`{"state":${stateJson}}`);
  return undefined;
}

export function emit_step(action, argsJson, stateJson) {
  if (!activeCollector) return undefined;
  activeCollector.lines.push(
    `{"action":${JSON.stringify(action)},"args":${argsJson},"state":${stateJson}}`,
  );
  return undefined;
}

export function emit_observe(stateJson) {
  if (!activeCollector) return undefined;
  activeCollector.lines.push(`{"state":${stateJson}}`);
  return undefined;
}

function isRegularFile(path) {
  try {
    return existsSync(path) && statSync(path).isFile();
  } catch {
    return false;
  }
}

function findBinary(explicit) {
  const candidate = explicit || process.env.SPOCK_BIN || "";
  if (candidate) {
    const abs = resolve(candidate);
    if (!isRegularFile(abs)) {
      return { error: `spock binary not found: ${abs}` };
    }
    return { bin: abs };
  }
  const exe = process.platform === "win32" ? "spock.exe" : "spock";
  for (const dir of (process.env.PATH || "").split(delimiter)) {
    const full = dir ? join(dir, exe) : "";
    if (full && isRegularFile(full)) {
      return { bin: full };
    }
  }
  return {
    error:
      "spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)",
  };
}

function formatSummary(doc) {
  const label = doc.model
    ? `${doc.spec} (model ${doc.model})`
    : String(doc.spec ?? "");
  const matched = Number(doc.matched ?? 0);
  const states = Number(doc.states ?? 0);
  const o = doc.outcome || {};
  const kind = o.kind;
  const line = o.line ?? 0;

  const formatBehavior = (failLine, tag) => {
    const steps = Array.isArray(doc.behavior) ? doc.behavior : [];
    if (steps.length === 0) return "";
    const rows = steps.map((s) => {
      const act = (s.action ?? "init").padEnd(18, " ");
      const marker = s.line === failLine ? `  <-- ${tag}` : "";
      return `\n    ${String(s.line).padStart(2, " ")}  ${act} ${JSON.stringify(s.state ?? {})}${marker}`;
    });
    if (failLine > 0 && !steps.some((s) => s.line === failLine)) {
      rows.push(`\n    ${String(failLine).padStart(2, " ")}  x ${tag}`);
    }
    return `\n\n  trace:${rows.join("")}`;
  };

  if (kind === "matches") {
    return `trace conforms to ${label} (${matched}/${states} states)`;
  }
  if (kind === "diverges") {
    const misses = Array.isArray(o.misses) ? o.misses : [];
    let whyBlock = "";
    if (misses.length > 0) {
      const lines = misses.map((m) => {
        const w = m.why || {};
        if (w.kind === "differs") {
          const act = w.step?.action ?? "init";
          const diffs = (w.differences || [])
            .map(
              (d) =>
                `${d.path}: spec expects ${JSON.stringify(d.spec)}, observed ${JSON.stringify(d.seen)}`,
            )
            .join(", ");
          return `\n    ${act} -> ${diffs}`;
        }
        if (w.kind === "not_enabled") {
          return `\n    action is not enabled after ${m.from?.action ?? "init"}`;
        }
        if (w.kind === "arguments") {
          return `\n    action enabled only with arguments: ${JSON.stringify(w.arguments ?? [])}`;
        }
        return `\n    ${JSON.stringify(m)}`;
      });
      whyBlock = `\n\n  why:${lines.join("")}`;
    }
    return `trace diverges from ${label} at line ${line} (${matched}/${states} states matched)${whyBlock}${formatBehavior(line, "diverges here")}`;
  }
  if (kind === "invariant") {
    return `trace violates invariant ${o.name ?? ""} in ${label} at line ${line} (${matched}/${states} states)${formatBehavior(line, "invariant violated")}`;
  }
  if (kind === "step_property") {
    return `trace violates step property ${o.name ?? ""} in ${label} at line ${line} (${matched}/${states} states)${formatBehavior(line, "step property violated")}`;
  }
  if (kind === "coverage") {
    const errs = (o.errors || []).map((e) => `\n    - ${e}`).join("");
    return `trace failed coverage gates for ${label} (${matched}/${states} states matched)\n\n  coverage errors:${errs}\n\n  hint: pass \`spock.partial()\` if a partial scenario is intentional`;
  }
  if (kind === "error") {
    return `spock trace error for ${label}: ${o.message ?? ""}`;
  }
  return `spock trace outcome ${kind}`;
}

export function run(spockBin, argsList, ndjson, timeoutMs, expectedModel) {
  const found = findBinary(spockBin);
  if (found.error) {
    return new GleamError(new ProtocolError(found.error));
  }
  const args = argsList.toArray();
  // Resolve relative spec paths locally so `spockd` does not resolve them
  // against the daemon's own working directory.
  if (args[0] === "trace" && typeof args[1] === "string" && !isAbsolute(args[1])) {
    args[1] = resolve(args[1]);
  }
  const child = spawnSync(found.bin, args, {
    input: ndjson,
    encoding: "utf8",
    shell: false,
    timeout: timeoutMs,
    killSignal: "SIGKILL",
    maxBuffer: 4 * 1024 * 1024,
    env: { ...process.env, NO_COLOR: "1" },
  });
  if (child.error) {
    return new GleamError(
      new ProtocolError(`failed to spawn spock: ${child.error.message}`),
    );
  }
  if (child.signal !== null || child.status === null) {
    return new GleamError(
      new ProtocolError(`spock trace terminated by signal ${child.signal}`),
    );
  }
  const stdout = (child.stdout || "").trim();
  if (!stdout) {
    return new GleamError(
      new ProtocolError(
        `spock trace exited with status ${child.status} and wrote no JSON report`,
      ),
    );
  }
  let doc;
  try {
    doc = JSON.parse(stdout);
  } catch (err) {
    return new GleamError(
      new ProtocolError(`spock trace stdout is not valid JSON: ${err.message}`),
    );
  }
  if (
    !doc ||
    typeof doc !== "object" ||
    !(doc.version === 1 || doc.version === 2 || doc.version === 3) ||
    !doc.outcome
  ) {
    return new GleamError(
      new ProtocolError("spock trace report missing version 1..3 or outcome"),
    );
  }
  if (doc.outcome.kind === "gate_failed") {
    doc.outcome = { ...doc.outcome, kind: "coverage" };
  }
  const kind = doc.outcome.kind;
  // A run past --max-states is an error with cause "budget", exit 20.
  const budget = kind === "error" && doc.outcome.cause === "budget";
  const expectedExit = budget ? 20 : EXIT_FOR_KIND[kind];
  if (expectedExit === undefined) {
    return new GleamError(new ProtocolError(`unknown outcome kind: ${kind}`));
  }
  if (child.status !== expectedExit) {
    return new GleamError(
      new ProtocolError(
        `exit ${child.status} disagrees with outcome ${kind} (expected ${expectedExit})`,
      ),
    );
  }
  if (expectedModel && kind !== "error" && doc.model !== expectedModel) {
    return new GleamError(
      new ProtocolError(
        `report model ${doc.model} disagrees with requested ${expectedModel}`,
      ),
    );
  }

  let outcome;
  switch (kind) {
    case "matches":
      outcome = new Matches();
      break;
    case "diverges":
      outcome = new Diverges(doc.outcome.line ?? 0);
      break;
    case "invariant":
      outcome = new Invariant(doc.outcome.name ?? "", doc.outcome.line ?? 0);
      break;
    case "step_property":
      outcome = new StepProperty(doc.outcome.name ?? "", doc.outcome.line ?? 0);
      break;
    case "coverage":
      outcome = new Coverage(toList(doc.outcome.errors ?? []));
      break;
    case "error":
      outcome = new CheckerError(doc.outcome.message ?? "");
      break;
  }

  const modelOpt =
    typeof doc.model === "string" ? new Some(doc.model) : new None();
  return new Ok(
    new Report(
      String(doc.spec ?? ""),
      modelOpt,
      outcome,
      Number(doc.states ?? 0),
      Number(doc.matched ?? 0),
      child.status,
      formatSummary(doc),
    ),
  );
}

// -------------------------------------------------------------------
// `mode = drive` stdio & JSON command FFI (Node.js)
// -------------------------------------------------------------------

let stdinBuf = Buffer.alloc(0);
let stdinEof = false;
const readScratch = Buffer.alloc(4096);

export function read_line() {
  while (true) {
    const nl = stdinBuf.indexOf(0x0a);
    if (nl !== -1) {
      const line = stdinBuf.subarray(0, nl).toString("utf8");
      stdinBuf = stdinBuf.subarray(nl + 1);
      return new Some(line);
    }
    if (stdinEof) {
      if (stdinBuf.length > 0) {
        const line = stdinBuf.toString("utf8");
        stdinBuf = Buffer.alloc(0);
        return new Some(line);
      }
      return new None();
    }
    let n = 0;
    try {
      n = readSync(0, readScratch, 0, readScratch.length, null);
    } catch (err) {
      if (err && err.code === "EAGAIN") {
        continue;
      }
      stdinEof = true;
      continue;
    }
    if (n === 0) {
      stdinEof = true;
    } else {
      stdinBuf = Buffer.concat([stdinBuf, readScratch.subarray(0, n)]);
    }
  }
}

export function write_line(line) {
  writeSync(1, `${line}\n`);
  return undefined;
}

export function get_cli_args() {
  return toList(process.argv.slice(2));
}

export function halt_clean() {
  return undefined;
}

function toJsonValue(v) {
  if (v === null || v === undefined) return new JsonNull();
  if (typeof v === "boolean") return new JsonBool(v);
  if (typeof v === "number") {
    return Number.isInteger(v) ? new JsonInt(v) : new JsonFloat(v);
  }
  if (typeof v === "string") return new JsonString(v);
  if (Array.isArray(v)) return new JsonArray(toList(v.map(toJsonValue)));
  if (typeof v === "object") {
    const entries = Object.entries(v).map(([k, val]) => [k, toJsonValue(val)]);
    return new JsonObject(toList(entries));
  }
  return new JsonString(String(v));
}

export function parse_drive_command(line) {
  let doc;
  try {
    doc = JSON.parse(line);
  } catch (err) {
    return new DriveInvalid(`invalid drive JSON: ${err.message}`);
  }
  if (!doc || typeof doc !== "object") {
    return new DriveInvalid("drive command must be a JSON object");
  }
  if (doc.op === "reset") {
    const run = Number.isInteger(doc.run) ? doc.run : 0;
    const seed = Number.isInteger(doc.seed) ? doc.seed : 0;
    const faultsObj =
      doc.faults && typeof doc.faults === "object" && !Array.isArray(doc.faults)
        ? doc.faults
        : {};
    const faults = Object.entries(faultsObj)
      .filter(([, v]) => Number.isInteger(v))
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([k, v]) => [k, v]);
    return new DriveReset(new ResetContext(run, seed, toList(faults)));
  }
  if (doc.op === "step" && typeof doc.action === "string") {
    const args = Array.isArray(doc.args) ? doc.args.map(toJsonValue) : [];
    return new DriveStep(doc.action, doc.action, toList(args));
  }
  if (doc.op === "quit") {
    return new DriveQuit();
  }
  return new DriveInvalid(`unexpected drive command: ${line}`);
}
