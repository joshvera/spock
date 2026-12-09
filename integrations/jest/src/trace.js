"use strict";

const { spawn } = require("node:child_process");

// Exit status of `spock trace` on the frozen 0.13.0 CLI, paired with
// outcome.kind. A disagreement is a protocol error, never a match.
const STATUS_KIND = {
  0: "matches",
  12: "invariant",
  13: "step_property",
  14: "diverges",
  16: "coverage",
  150: "error",
};

const MAX_TRACE_BYTES = 1024 * 1024;
const MAX_STDOUT_BYTES = 4 * 1024 * 1024;
const MAX_STDERR_BYTES = 64 * 1024;

class TraceAssertionError extends Error {
  constructor(result) {
    const where = result.line == null ? "" : `, line ${result.line}`;
    const named = result.name == null ? "" : ` ${result.name}`;
    super(`spock trace ${result.outcome}${named} (exit ${result.status}${where})`);
    this.name = "TraceAssertionError";
    this.code = result.outcome;
    this.status = result.status;
    this.result = result;
  }
}

function copyJson(value, path, ancestors = new Set()) {
  if (value === undefined) throw new TypeError(`${path} is undefined`);
  if (typeof value === "number" && (!Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value)))) {
    throw new TypeError(`${path} is not a finite, safely represented number`);
  }
  if (value === null || typeof value === "string" || typeof value === "boolean" || typeof value === "number") {
    return value;
  }
  if (typeof value === "bigint" || typeof value === "function" || typeof value === "symbol") {
    throw new TypeError(`${path} cannot be encoded as a spock trace record`);
  }
  if (typeof value !== "object") throw new TypeError(`${path} cannot be encoded as a spock trace record`);
  if (ancestors.has(value)) throw new TypeError(`${path} contains a cycle`);
  const array = Array.isArray(value);
  const proto = Object.getPrototypeOf(value);
  if (!array && proto !== Object.prototype && proto !== null) {
    throw new TypeError(`${path} must be a plain object read from the implementation`);
  }
  ancestors.add(value);
  const copy = array ? [] : Object.create(null);
  for (const key of Reflect.ownKeys(value)) {
    if (array && key === "length") continue;
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    if (typeof key !== "string" || !descriptor.enumerable || !("value" in descriptor)) {
      throw new TypeError(`${path} must contain only enumerable JSON data properties`);
    }
    if (array && (!/^(0|[1-9][0-9]*)$/.test(key) || Number(key) >= value.length)) {
      throw new TypeError(`${path} must be a dense array without extra properties`);
    }
    copy[key] = copyJson(descriptor.value, `${path}.${key}`, ancestors);
  }
  if (array && Object.keys(value).length !== value.length) {
    throw new TypeError(`${path} must be a dense array`);
  }
  ancestors.delete(value);
  return copy;
}

function copyState(state) {
  const copy = copyJson(state, "state");
  if (copy === null || typeof copy !== "object" || Array.isArray(copy)) {
    throw new TypeError("state must be a plain object read from the implementation");
  }
  return copy;
}

// One attempt, one recorder. There is no module-level recorder to share.
function createTrace(initialState) {
  const lines = [{ state: copyState(initialState) }];
  let sealed = false;
  let ndjson = null;

  return {
    step(action, args, state) {
      if (sealed) {
        throw new Error("recorder is sealed; start a new trace for the next attempt");
      }
      if (typeof action !== "string" || action.length === 0) {
        throw new TypeError("action must be a non-empty string");
      }
      if (!Array.isArray(args)) throw new TypeError("args must be an array");
      lines.push({
        action,
        args: copyJson(args, "args"),
        state: copyState(state),
      });
    },

    seal() {
      if (ndjson === null) {
        sealed = true;
        const encoded = `${lines.map((line) => JSON.stringify(line)).join("\n")}\n`;
        if (Buffer.byteLength(encoded) > MAX_TRACE_BYTES) {
          throw new Error("trace exceeds 1 MiB");
        }
        ndjson = encoded;
      }
      return ndjson;
    },
  };
}

function parseReport(stdout) {
  let value;
  try {
    value = JSON.parse(stdout);
  } catch {
    return null;
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  if (value.version !== 1) return null;
  const outcome = value.outcome;
  if (outcome === null || typeof outcome !== "object" || Array.isArray(outcome)) return null;
  if (typeof outcome.kind !== "string" || outcome.kind.length === 0) return null;
  if (["diverges", "invariant", "step_property"].includes(outcome.kind) &&
      (!Number.isSafeInteger(outcome.line) || outcome.line < 1)) return null;
  if (["invariant", "step_property"].includes(outcome.kind) && typeof outcome.name !== "string") return null;
  if (typeof value.model !== "string") return null;
  return {
    model: typeof value.model === "string" ? value.model : null,
    kind: outcome.kind,
    line: typeof outcome.line === "number" ? outcome.line : null,
    name: typeof outcome.name === "string" ? outcome.name : null,
  };
}

function finiteTrace(fields) {
  return {
    scope: "finite-trace",
    provesAllRuns: false,
    provesLiveness: false,
    ...fields,
  };
}

function classify(spawned) {
  if (spawned.signal || spawned.status === null) {
    return finiteTrace({
      status: spawned.status,
      outcome: "transport-error",
      line: null,
      name: null,
      model: null,
    });
  }
  const report = parseReport(spawned.stdout.trim());
  const expected = Object.prototype.hasOwnProperty.call(STATUS_KIND, spawned.status)
    ? STATUS_KIND[spawned.status]
    : null;
  if (!report || expected === null || report.kind !== expected) {
    return finiteTrace({
      status: spawned.status,
      outcome: "protocol-error",
      line: report ? report.line : null,
      name: report ? report.name : null,
      model: report ? report.model : null,
    });
  }
  return finiteTrace({
    status: spawned.status,
    outcome: report.kind,
    line: report.line,
    name: report.name,
    model: report.model,
  });
}

function runSpock(executable, args, ndjson, timeoutMs, cacheDir) {
  return new Promise((resolve, reject) => {
    const child = spawn(executable, args, {
      shell: false,
      stdio: ["pipe", "pipe", "pipe"],
      env: cacheDir === undefined ? process.env : { ...process.env, SPOCK_CACHE_DIR: cacheDir },
    });
    const stdout = [];
    const stderr = [];
    let stdoutBytes = 0;
    let stderrBytes = 0;
    let failure = null;
    let inputError = null;
    const timer = setTimeout(() => {
      failure = new Error(`spock trace timed out after ${timeoutMs} ms`);
      child.kill("SIGKILL");
    }, timeoutMs);

    child.stdout.on("data", (chunk) => {
      stdoutBytes += chunk.length;
      if (stdoutBytes > MAX_STDOUT_BYTES) {
        failure = new Error("spock trace stdout exceeds 4 MiB");
        child.kill("SIGKILL");
        return;
      }
      stdout.push(chunk);
    });
    child.stderr.on("data", (chunk) => {
      stderrBytes += chunk.length;
      if (stderrBytes <= MAX_STDERR_BYTES) stderr.push(chunk);
    });
    child.on("error", (error) => { failure = error; });
    // Await close even after a timeout/spawn failure: no outstanding child on return.
    child.on("close", (status, signal) => {
      clearTimeout(timer);
      if (failure) return reject(failure);
      // A real status-150 report takes precedence over early spec-refusal EPIPE.
      if (inputError && status !== 150) return reject(inputError);
      resolve({
        status,
        signal,
        stdout: Buffer.concat(stdout).toString("utf8"),
        stderr: Buffer.concat(stderr).toString("utf8"),
      });
    });
    child.stdin.on("error", (error) => { inputError = error; });
    child.stdin.end(ndjson);
  });
}

function traceArgs(options) {
  if (typeof options.spec !== "string" || options.spec.length === 0) {
    throw new TypeError("spec path is required");
  }
  if (typeof options.model !== "string" || options.model.length === 0) {
    throw new TypeError("model name is required");
  }
  if (typeof options.executable !== "string" || options.executable.length === 0) {
    throw new TypeError("spock executable path is required");
  }
  // Frozen 0.13.0 rejects `--no-cache` on `trace` (clap exit 2). The trace
  // subcommand does not consult the suite cache, so the flag is omitted.
  return ["trace", options.spec, "-", "--model", options.model, "--json", "--max-states", "100"];
}

async function checkTrace(trace, options) {
  const ndjson = trace.seal();
  const timeoutMs = options.timeoutMs ?? 2_000;
  if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1) throw new TypeError("timeoutMs must be a positive integer");
  const spawned = await runSpock(
    options.executable,
    traceArgs(options),
    ndjson,
    timeoutMs,
    options.cacheDir,
  );
  const result = classify(spawned);
  if (result.model !== null && result.model !== options.model) {
    return { ...result, outcome: "protocol-error" };
  }
  return result;
}

async function assertConforms(trace, options) {
  const result = await checkTrace(trace, options);
  if (result.status === 0 && result.outcome === "matches") return result;
  throw new TraceAssertionError(result);
}

module.exports = {
  createTrace,
  checkTrace,
  assertConforms,
  TraceAssertionError,
};
