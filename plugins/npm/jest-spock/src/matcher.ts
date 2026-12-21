import {
  SpockConformanceError,
  checkTrace,
  formatReportSummary,
  type ConformOptions,
  type TraceInput,
} from "spock-trace";

let defaultOptions: ConformOptions = {};

/** Configure package-wide default options (e.g. `rootDir`, `spockBin`, `timeoutMs`) for `jest-spock`. */
export function configureJestSpock(options: ConformOptions): void {
  defaultOptions = { ...options };
}

/** Read current default options configured via {@link configureJestSpock}. */
export function getJestSpockDefaults(): ConformOptions {
  return defaultOptions;
}

/**
 * Jest custom matcher:
 * `await expect(trace).toConformTo("specs/ledger.spock", { model: "conserved" })`
 *
 * Accepts a `Trace`, `Recorder`, `TraceLine[]`, or NDJSON string.
 * Enforces strict coverage defaults (`requireAllActions`, `requireAllFields`, `maxStutters: 0`)
 * unless `{ partial: true }` or `{ fields: false }` is passed.
 */
export async function toConformTo(
  received: TraceInput,
  spec: string,
  options?: ConformOptions | undefined,
): Promise<{ pass: boolean; message: () => string }> {
  const merged: ConformOptions = { ...defaultOptions, ...options };
  const { report, exitCode } = await checkTrace(received, spec, merged);
  if (report.outcome.kind === "error") {
    throw new SpockConformanceError(formatReportSummary(report), report, exitCode);
  }
  const pass = report.outcome.kind === "matches";
  return {
    pass,
    message: () =>
      pass
        ? `expected trace NOT to conform to ${spec}${merged.model ? ` (model ${merged.model})` : ""}, but it matched all ${report.states} states`
        : formatReportSummary(report),
  };
}

type ExpectLike = {
  extend: (matchers: Record<string, (...args: never[]) => unknown>) => void;
};

/** Register the `toConformTo` matcher on a Jest `expect` object (defaults to `globalThis.expect`). */
export function registerJestSpock(expectFn?: ExpectLike | undefined): void {
  const target =
    expectFn ??
    (globalThis as unknown as { expect?: ExpectLike | undefined }).expect;
  if (!target || typeof target.extend !== "function") {
    throw new Error(
      "jest-spock: global `expect.extend` is unavailable; pass `expect` from `@jest/globals` to registerJestSpock(expect)",
    );
  }
  target.extend({ toConformTo: toConformTo as unknown as (...args: never[]) => unknown });
}
