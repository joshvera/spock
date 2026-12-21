// Keep this import in matcher.d.ts so the Vitest declarations load before augmentation,
// even when a consumer type-checks its plugin config before the test importing expect.
import "vitest";
import { expect } from "vitest";
import { evaluateCoverage, extractTraceCoverage } from "./coverage.js";
import { formatConformanceFailure } from "./format.js";
import { isSpockSession, normalizeTraceInput } from "./trace.js";
import type {
  ConformOptions,
  SpockTransport,
  TraceInput,
  TraceLine,
  TraceReport,
} from "./types.js";

const TRANSPORT_KEY = Symbol.for("vitest-spock.transport");

function globalSlot(): Record<symbol, SpockTransport | undefined> {
  return globalThis as unknown as Record<symbol, SpockTransport | undefined>;
}

/** Register the host transport used by `toConformTo` and `checkTrace`. */
export function registerSpockTransport(transport: SpockTransport): void {
  globalSlot()[TRANSPORT_KEY] = transport;
}

/** Return the currently registered `SpockTransport`, if any. */
export function getSpockTransport(): SpockTransport | undefined {
  return globalSlot()[TRANSPORT_KEY];
}

/** Validate `input` against a `.spock` specification using the active transport. */
export async function checkTrace(
  input: TraceInput,
  spec: string,
  options?: ConformOptions | undefined,
): Promise<TraceReport> {
  if (isSpockSession(input)) {
    return input.check(spec, options);
  }
  const transport = getSpockTransport();
  if (transport === undefined) {
    throw new Error(
      "vitest-spock: no transport registered. Add `vitest-spock/node/setup` (Node) or " +
        "`vitest-spock/cloudflare/setup` (Cloudflare Workers) to Vitest `setupFiles`, " +
        "or call `setupNodeSpock()` / `setupCloudflareSpock()`.",
    );
  }
  const { ndjson } = normalizeTraceInput(input);
  return transport.checkTrace({
    spec,
    model: options?.model,
    root: options?.root,
    maxStates: options?.maxStates,
    ndjson,
    timeoutMs: options?.timeoutMs,
    daemon: options?.daemon,
    socket: options?.socket,
    onMissingBinary: options?.onMissingBinary,
  });
}

/** Vitest matcher implementation for `expect(trace).toConformTo(spec, options)`. */
export async function toConformTo(
  this: { isNot?: boolean | undefined },
  received: TraceInput,
  spec: string,
  options?: ConformOptions | undefined,
): Promise<{ pass: boolean; message: () => string; actual?: unknown; expected?: unknown }> {
  const isNot = Boolean(this.isNot);
  let observedLines: readonly TraceLine[] = [];
  let report: TraceReport;

  if (isSpockSession(received)) {
    observedLines = await received.lines({ clear: false });
    report = await received.check(spec, options);
  } else {
    const normalized = normalizeTraceInput(received);
    observedLines = normalized.lines;
    report = await checkTrace(received, spec, options);
  }

  if (report.outcome.kind === "skipped") {
    return {
      pass: !isNot,
      message: () => formatConformanceFailure(report, observedLines, isNot),
    };
  }

  // Never allow `.not.toConformTo(...)` to vacuously pass on CLI, spec-parse,
  // missing-file, or missing-binary errors (exit 150).
  if (report.outcome.kind === "error" && isNot) {
    throw new Error(formatConformanceFailure(report, observedLines, false));
  }

  if (report.outcome.kind === "matches") {
    options?.coverage?.record(report, observedLines);
    const hasCoverageGate =
      options?.requireAllActions === true ||
      options?.requireActions !== undefined ||
      options?.requireAllFields === true ||
      options?.requireFields !== undefined ||
      options?.maxStutters !== undefined;
    if (hasCoverageGate) {
      const snap = extractTraceCoverage(report, observedLines);
      const cov = evaluateCoverage(snap, {
        requireAllActions: options?.requireAllActions,
        requireActions: options?.requireActions,
        requireAllFields: options?.requireAllFields,
        requireFields: options?.requireFields,
        maxStutters: options?.maxStutters,
      });
      if (!cov.ok) {
        return {
          pass: false,
          message: () =>
            `Trace conformed to ${report.spec} (${report.model ?? "default"}), but failed coverage gate:\n${cov.message}`,
          actual: snap,
          expected: {
            requireAllActions: options?.requireAllActions,
            requireActions: options?.requireActions,
            requireAllFields: options?.requireAllFields,
            requireFields: options?.requireFields,
            maxStutters: options?.maxStutters,
          },
        };
      }
    }
  }

  const pass = report.outcome.kind === "matches";
  return {
    pass,
    message: () => formatConformanceFailure(report, observedLines, isNot),
    actual: report.outcome,
    expected: { kind: "matches" },
  };
}

let matchersRegistered = false;

/** Register `toConformTo` with Vitest's `expect.extend`. Safe to call multiple times. */
export function registerSpockMatchers(): void {
  if (matchersRegistered) return;
  expect.extend({ toConformTo });
  matchersRegistered = true;
}

interface SpockMatchers<R = unknown> {
  /**
   * Assert that a recorded trace (`createTrace()`, `SpockSession`, `TraceLine[]`, or NDJSON)
   * conforms step-for-step to a `.spock` specification via `spock trace`.
   */
  toConformTo(spec: string, options?: ConformOptions | undefined): Promise<R>;
}

declare module "vitest" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface Assertion<T = any> extends SpockMatchers<T> {}
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface AsymmetricMatchersContaining extends SpockMatchers {}
}
