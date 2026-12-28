import { spawn } from "node:child_process";
import { isAbsolute, resolve } from "node:path";
import { findSpockBinary } from "./binary.js";
import { normalizeTraceInput, stringifyJson } from "./trace.js";
import {
  SpockConformanceError,
  SpockProtocolError,
  type ConformOptions,
  type MatchedStep,
  type TraceInput,
  type TraceOutcome,
  type TraceReport,
} from "./types.js";

const EXIT_FOR_KIND: Readonly<Record<TraceOutcome["kind"], number>> = {
  matches: 0,
  invariant: 12,
  step_property: 13,
  diverges: 14,
  coverage: 16,
  error: 150,
};

const MAX_STDOUT_BYTES = 4 * 1024 * 1024;
const MAX_STDERR_BYTES = 64 * 1024;

/**
 * Apply strict coverage defaults (`requireAllActions: true`, `requireAllFields: true`,
 * `maxStutters: 0`) unless `partial: true`, `fields: false`, `actions: false`,
 * or explicit overrides are provided.
 */
export function applyStrictDefaults(options?: ConformOptions | undefined): ConformOptions {
  const opts = options ?? {};
  if (opts.partial === true) {
    return {
      ...opts,
      requireAllFields: opts.fields === false ? false : opts.requireAllFields,
      requireAllActions: opts.actions === false ? false : opts.requireAllActions,
    };
  }

  const requireAllActions =
    opts.requireAllActions !== undefined
      ? opts.requireAllActions
      : opts.actions === false
        ? false
        : true;
  const requireAllFields =
    opts.requireAllFields !== undefined
      ? opts.requireAllFields
      : opts.fields === false
        ? false
        : true;
  const maxStutters = opts.maxStutters === undefined ? 0 : opts.maxStutters;

  return {
    ...opts,
    requireAllActions,
    requireAllFields,
    maxStutters,
  };
}

function resolveSpecPath(spec: string, rootDir?: string | undefined): string {
  if (isAbsolute(spec)) return spec;
  return resolve(rootDir ?? process.cwd(), spec);
}

function buildArgs(specPath: string, options: ConformOptions): string[] {
  const args = ["trace", specPath, "-"];
  if (options.model) args.push("--model", options.model);
  if (options.root) {
    const rootPath = isAbsolute(options.root)
      ? options.root
      : resolve(options.rootDir ?? process.cwd(), options.root);
    args.push("--root", rootPath);
  }
  if (options.maxStates !== undefined) args.push("--max-states", String(options.maxStates));
  if (options.requireAllActions) args.push("--require-all-actions");
  if (options.requireActions && options.requireActions.length > 0) {
    args.push("--require-actions", options.requireActions.join(","));
  }
  if (options.requireAllFields) args.push("--require-all-fields");
  if (options.requireFields && options.requireFields.length > 0) {
    args.push("--require-fields", options.requireFields.join(","));
  }
  if (options.maxStutters !== undefined && options.maxStutters !== null) {
    args.push("--max-stutters", String(options.maxStutters));
  }
  if (options.daemon === true) args.push("--daemon");
  else if (options.daemon === false) args.push("--no-daemon");
  if (options.socket) args.push("--socket", options.socket);
  args.push("--json");
  return args;
}

interface SpawnResult {
  status: number;
  stdout: string;
  stderr: string;
}

function spawnSpock(
  bin: string,
  args: readonly string[],
  input: string,
  timeoutMs: number,
): Promise<SpawnResult> {
  return new Promise((resolvePromise, reject) => {
    const child = spawn(bin, args, {
      stdio: ["pipe", "pipe", "pipe"],
      env: { ...process.env, NO_COLOR: "1" },
    });

    const stdoutChunks: Buffer[] = [];
    const stderrChunks: Buffer[] = [];
    let stdoutBytes = 0;
    let stderrBytes = 0;
    let settled = false;

    const fail = (err: Error): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      try {
        child.kill("SIGKILL");
      } catch {
        // Ignore kill error on already-exited child.
      }
      reject(err);
    };

    const timer = setTimeout(() => {
      fail(new SpockProtocolError(`spock trace timed out after ${timeoutMs} ms`));
    }, timeoutMs);
    timer.unref?.();

    child.stdout.on("data", (chunk: Buffer) => {
      stdoutBytes += chunk.length;
      if (stdoutBytes > MAX_STDOUT_BYTES) {
        fail(new SpockProtocolError(`spock trace stdout exceeded ${MAX_STDOUT_BYTES} bytes`));
        return;
      }
      stdoutChunks.push(chunk);
    });

    child.stderr.on("data", (chunk: Buffer) => {
      stderrBytes += chunk.length;
      if (stderrBytes > MAX_STDERR_BYTES) {
        fail(new SpockProtocolError(`spock trace stderr exceeded ${MAX_STDERR_BYTES} bytes`));
        return;
      }
      stderrChunks.push(chunk);
    });

    // Ignore EPIPE when spock exits early on a spec or parse error.
    child.stdin.on("error", () => {});

    child.on("error", (err) => {
      fail(new SpockProtocolError(`failed to spawn spock: ${err.message}`));
    });

    child.on("close", (code, signal) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      const stderr = Buffer.concat(stderrChunks).toString("utf8");
      if (code === null) {
        reject(
          new SpockProtocolError(
            `spock trace terminated by signal ${signal ?? "unknown"}`,
            null,
            stderr,
          ),
        );
        return;
      }
      resolvePromise({
        status: code,
        stdout: Buffer.concat(stdoutChunks).toString("utf8"),
        stderr,
      });
    });

    child.stdin.end(input, "utf8");
  });
}

function parseAndValidateReport(
  stdout: string,
  stderr: string,
  exitCode: number,
  expectedModel?: string | undefined,
): TraceReport {
  const trimmed = stdout.trim();
  if (trimmed.length === 0) {
    throw new SpockProtocolError(
      `spock trace exited with status ${exitCode} and wrote no JSON report${stderr.trim() ? `: ${stderr.trim()}` : ""}`,
      exitCode,
      stderr,
    );
  }
  let raw: unknown;
  try {
    raw = JSON.parse(trimmed);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    throw new SpockProtocolError(`spock trace stdout is not valid JSON: ${msg}`, exitCode, stderr);
  }
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new SpockProtocolError("spock trace report is not a JSON object", exitCode, stderr);
  }
  const report = raw as Partial<TraceReport>;
  if (report.version !== 1 && report.version !== 2 && report.version !== 3) {
    throw new SpockProtocolError(
      `unsupported spock trace report version: ${String(report.version)}`,
      exitCode,
      stderr,
    );
  }
  if (!report.outcome || typeof report.outcome !== "object" || typeof report.outcome.kind !== "string") {
    throw new SpockProtocolError("spock trace report is missing outcome.kind", exitCode, stderr);
  }
  if ((report.outcome as { kind: string }).kind === "gate_failed") {
    (report.outcome as { kind: string }).kind = "coverage";
  }
  const kind = report.outcome.kind as TraceOutcome["kind"];
  // A run past --max-states is an error with cause "budget", exit 20.
  const budget = report.outcome.kind === "error" && report.outcome.cause === "budget";
  const expectedExit = budget ? 20 : EXIT_FOR_KIND[kind];
  if (expectedExit === undefined) {
    throw new SpockProtocolError(`unknown spock trace outcome kind: ${kind}`, exitCode, stderr);
  }
  if (exitCode !== expectedExit) {
    throw new SpockProtocolError(
      `spock trace exit ${exitCode} disagrees with outcome "${kind}" (expected ${expectedExit})`,
      exitCode,
      stderr,
    );
  }
  if (expectedModel && kind !== "error" && report.model !== expectedModel) {
    throw new SpockProtocolError(
      `spock trace checked model ${String(report.model)}, expected ${expectedModel}`,
      exitCode,
      stderr,
    );
  }
  return report as TraceReport;
}

function formatBehavior(steps: readonly MatchedStep[], failLine: number, tag: string): string {
  if (steps.length === 0) return "";
  const lines: string[] = ["", "  trace:"];
  let hasFail = false;
  for (const s of steps) {
    const ln = s.line ?? 0;
    const act = s.action ?? "init";
    const paddedLine = String(ln).padStart(2, " ");
    const paddedAct = act.padEnd(18, " ");
    let marker = "";
    if (ln === failLine) {
      hasFail = true;
      marker = `  <-- ${tag}`;
    }
    lines.push(`    ${paddedLine}  ${paddedAct} ${stringifyJson(s.state)}${marker}`);
  }
  if (failLine > 0 && !hasFail) {
    lines.push(`    ${String(failLine).padStart(2, " ")}  x ${tag}`);
  }
  return lines.join("\n");
}

/**
 * Format a rich multi-line human-readable diagnostic summary for a {@link TraceReport},
 * matching the `why:` + `trace:` + coverage `hint:` format shared across Spock plugins.
 */
export function formatReportSummary(report: TraceReport): string {
  const modelLabel = report.model ? `${report.spec} (model ${report.model})` : report.spec;
  const o = report.outcome;
  switch (o.kind) {
    case "matches":
      return `trace conforms to ${modelLabel} (${report.matched}/${report.states} states)`;
    case "diverges": {
      const parts: string[] = [
        `trace diverges from ${modelLabel} at line ${o.line} (${report.matched}/${report.states} states matched)`,
      ];
      if (o.misses.length > 0) {
        const whyLines: string[] = ["", "  why:"];
        for (const miss of o.misses.slice(0, 5)) {
          if (miss.why.kind === "differs") {
            const act = miss.why.step?.action ?? "init";
            const diffs = miss.why.differences
              .map(
                (d) =>
                  `${d.path}: spec expects ${stringifyJson(d.spec)}, observed ${stringifyJson(d.seen)}`,
              )
              .join(", ");
            whyLines.push(`    ${act} -> ${diffs}`);
          } else if (miss.why.kind === "not_enabled") {
            const from = miss.from?.action ?? "init";
            whyLines.push(`    action is not enabled after ${from}`);
          } else if (miss.why.kind === "arguments") {
            whyLines.push(
              `    action enabled only with arguments: ${stringifyJson(miss.why.arguments)}`,
            );
          }
        }
        parts.push(whyLines.join("\n"));
      }
      const traceBlock = formatBehavior(report.behavior, o.line, "diverges here");
      if (traceBlock) parts.push(traceBlock);
      return parts.join("\n");
    }
    case "invariant": {
      const header = `trace violates invariant ${o.name} in ${modelLabel} at line ${o.line} (${report.matched}/${report.states} states)`;
      const traceBlock = formatBehavior(report.behavior, o.line, "invariant violated");
      return traceBlock ? `${header}\n${traceBlock}` : header;
    }
    case "step_property": {
      const header = `trace violates step property ${o.name} in ${modelLabel} at line ${o.line} (${report.matched}/${report.states} states)`;
      const traceBlock = formatBehavior(report.behavior, o.line, "step property violated");
      return traceBlock ? `${header}\n${traceBlock}` : header;
    }
    case "coverage": {
      const bullets = o.errors.map((e) => `    - ${e}`).join("\n");
      return [
        `trace failed coverage gates for ${modelLabel} (${report.matched}/${report.states} states matched)`,
        "",
        "  coverage errors:",
        bullets,
        "",
        "  hint: pass `{ partial: true }` or `{ fields: false }` if a partial scenario is intentional",
      ].join("\n");
    }
    case "error":
      return `spock trace error for ${modelLabel}: ${o.message}`;
  }
}

/** Alias for {@link formatReportSummary}. */
export const formatReportFailure = formatReportSummary;

/**
 * Run `spock trace` against `spec` and return the validated v1 JSON report plus exit code.
 * Strict coverage defaults (`requireAllActions: true`, `requireAllFields: true`, `maxStutters: 0`)
 * apply automatically unless `partial: true`, `fields: false`, or explicit overrides are passed.
 * Throws {@link SpockProtocolError} on missing binary, timeout, or invalid CLI protocol.
 */
export async function checkTrace(
  input: TraceInput,
  spec: string,
  options?: ConformOptions | undefined,
): Promise<{ report: TraceReport; exitCode: number }> {
  const ndjson = normalizeTraceInput(input);
  if (ndjson.length === 0) {
    throw new SpockProtocolError("cannot check an empty trace");
  }
  const effective = applyStrictDefaults(options);
  const bin = findSpockBinary({ spockBin: effective.spockBin, rootDir: effective.rootDir });
  if (bin === null) {
    throw new SpockProtocolError(
      "spock binary not found (install `spock-cli`, put `spock` on PATH, or set SPOCK_BIN)",
    );
  }
  const specPath = resolveSpecPath(spec, effective.rootDir);
  const args = buildArgs(specPath, effective);
  const timeoutMs = effective.timeoutMs ?? 30_000;
  const { status, stdout, stderr } = await spawnSpock(bin, args, ndjson, timeoutMs);
  const report = parseAndValidateReport(stdout, stderr, status, effective.model);
  if (report.outcome.kind === "matches") {
    effective.coverage?.record(report);
  }
  return { report, exitCode: status };
}

/**
 * Assert that `input` conforms to `spec` (with strict coverage defaults unless opted out).
 * Returns the matching {@link TraceReport}, or throws {@link SpockConformanceError} / {@link SpockProtocolError}.
 */
export async function assertConforms(
  input: TraceInput,
  spec: string,
  options?: ConformOptions | undefined,
): Promise<TraceReport> {
  const { report, exitCode } = await checkTrace(input, spec, options);
  if (report.outcome.kind !== "matches") {
    throw new SpockConformanceError(formatReportSummary(report), report, exitCode);
  }
  return report;
}
