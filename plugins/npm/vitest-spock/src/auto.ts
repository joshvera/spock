import { afterAll, afterEach, beforeEach } from "vitest";
import { captureConsole, type ConsoleCapture, type LogRecord, type RecordMapper } from "./adapters.js";
import { createCoverageTracker } from "./coverage.js";
import { formatConformanceFailure } from "./format.js";
import { checkTrace } from "./matcher.js";
import type { ConformOptions } from "./types.js";

/** Options for [`autoVerifyConsole`], enabling zero-boilerplate closed-loop trace checks in Vitest. */
export type AutoVerifyConsoleOptions = Readonly<{
  /** Path to the `.spock` specification. */
  spec: string;
  /** Optional model name inside the `.spock` spec. */
  model?: string | undefined;
  /** Console methods to intercept. Defaults to `["log", "info", "debug"]`. */
  methods?: readonly ("log" | "info" | "debug" | "warn")[] | undefined;
  /** Custom mapper from structured log objects to `TraceLine`s. Defaults to `defaultRecordMapper`. */
  mapper?: RecordMapper<LogRecord> | undefined;
  /** Forward intercepted calls to the original console. Defaults to `true`. */
  passthrough?: boolean | undefined;
  /** Require every leaf action reachable from `model.next` across the suite. */
  requireAllActions?: boolean | undefined;
  /** Suite-level action coverage requirement checked in `afterAll`. */
  requireActions?: readonly string[] | undefined;
  /** Require every `State` field to be observed across the suite. */
  requireAllFields?: boolean | undefined;
  /** Suite-level state-field coverage requirement checked in `afterAll`. */
  requireFields?: readonly string[] | undefined;
  /** Suite-level stutter budget checked in `afterAll`. */
  maxStutters?: number | undefined;
  /** Fail `afterAll` if zero tests emitted any trace events. Defaults to `false`. */
  requireAnyTrace?: boolean | undefined;
  /** Timeout passed to `spock trace`. */
  timeoutMs?: number | undefined;
  /** Missing-binary policy passed to `spock trace`. */
  onMissingBinary?: ConformOptions["onMissingBinary"];
}>;

/**
 * Installs Vitest `beforeEach`/`afterEach`/`afterAll` hooks that automatically capture
 * existing structured `console` JSON logs during every test and validate each non-empty
 * trace against `spec` via `spock trace` — zero changes to application code or test bodies.
 *
 * Works in both Node and Cloudflare Workers (`workerd`) Vitest suites.
 */
export function autoVerifyConsole(options: AutoVerifyConsoleOptions): void {
  const tracker = createCoverageTracker();
  let active: ConsoleCapture | undefined;
  let sawAnyTrace = false;

  beforeEach(() => {
    active = captureConsole({
      methods: options.methods,
      mapper: options.mapper,
      passthrough: options.passthrough ?? true,
    });
  });

  afterEach(async () => {
    const cap = active;
    active = undefined;
    if (cap === undefined) return;
    cap.restore();
    const lines = cap.trace.lines();
    if (lines.length === 0) return;

    sawAnyTrace = true;
    const report = await checkTrace(cap.trace, options.spec, {
      model: options.model,
      timeoutMs: options.timeoutMs,
      onMissingBinary: options.onMissingBinary,
    });
    if (report.outcome.kind !== "matches") {
      throw new Error(formatConformanceFailure(report, lines, false));
    }
    tracker.record(report, lines);
  });

  afterAll(() => {
    const snap = tracker.snapshot();
    if (options.requireAnyTrace && !sawAnyTrace) {
      throw new Error(
        `vitest-spock autoVerifyConsole: zero tests emitted trace events for ${options.spec}`,
      );
    }
    if (
      snap.traces > 0 &&
      (options.requireAllActions === true ||
        options.requireActions !== undefined ||
        options.requireAllFields === true ||
        options.requireFields !== undefined ||
        options.maxStutters !== undefined)
    ) {
      tracker.assertCoverage({
        requireAllActions: options.requireAllActions,
        requireActions: options.requireActions,
        requireAllFields: options.requireAllFields,
        requireFields: options.requireFields,
        maxStutters: options.maxStutters,
      });
    }
  });
}
