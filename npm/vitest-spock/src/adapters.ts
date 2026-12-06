import { createTrace } from "./trace.js";
import type { Trace, TraceArgs, TraceLine, TraceState } from "./types.js";

/** A structured log object captured from `console`, Pino, Cloudflare Workers Logs, or OTel. */
export type LogRecord = Readonly<Record<string, unknown>>;

/** Maps an arbitrary structured log/span record into a `TraceLine`, or `null`/`undefined` to skip. */
/**
 * Maps one log record to a `TraceLine`, to several (a record that stands for a batch: one line
 * per item, each checked as its own step, RFD0008 slice 2), or to `null` for an unrelated one.
 */
export type RecordMapper<T = LogRecord> = (
  record: T,
) => TraceLine | readonly TraceLine[] | null | undefined;

/** The lines a mapper gave: none, one, or a batch's. */
function linesOf(mapped: TraceLine | readonly TraceLine[] | null | undefined): readonly TraceLine[] {
  if (mapped === null || mapped === undefined) return [];
  return Array.isArray(mapped) ? (mapped as readonly TraceLine[]) : [mapped as TraceLine];
}

/** Destination accepting mapped `TraceLine`s (either a `Trace` builder or a callback/sink). */
export type TraceTarget =
  | Trace
  | Readonly<{
      push(line: TraceLine): unknown;
    }>
  | ((line: TraceLine) => unknown);

function emitToTarget(target: TraceTarget, line: TraceLine): void {
  if (typeof target === "function") {
    target(line);
  } else {
    target.push(line);
  }
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

const LOG_LEVEL_STRINGS = new Set([
  "trace",
  "debug",
  "info",
  "log",
  "warn",
  "warning",
  "error",
  "fatal",
]);

const CONTROL_KEYS = new Set(["event", "action", "args", "arg", "state", "spock"]);

const LOGGER_STRING_META_KEYS = new Set([
  "msg",
  "message",
  "target",
  "logger",
  "service",
  "hostname",
]);

function isIgnoredFlatMetaKey(key: string, value: unknown): boolean {
  if (CONTROL_KEYS.has(key)) return true;
  if (key === "level") {
    return typeof value === "string" && LOG_LEVEL_STRINGS.has(value.toLowerCase());
  }
  if (key === "time" || key === "timestamp" || key === "ts") {
    // Only skip Unix epoch timestamps (>= 2001-09-09 in seconds) or ISO-8601 strings;
    // preserve small integer logical clocks like `{ action: "State::tick", time: 3 }`.
    if (typeof value === "number") return Number.isFinite(value) && value >= 1_000_000_000;
    return typeof value === "string" && /^\d{4}-\d{2}-\d{2}[T ]/.test(value);
  }
  if (LOGGER_STRING_META_KEYS.has(key)) {
    return typeof value === "string";
  }
  return false;
}

/**
 * Default convention mapper for structured logs (Workers Logs, Pino, `console.log({ ... })`, or
 * OTel attributes):
 *
 * - Unwraps `{ spock: { ... } }` envelopes (matching Rust `spock_trace`)
 * - Recognizes `{ event: "init", state: { ... } }` or `{ event: "init", x: 0, ... }`
 * - Recognizes `{ action: "incr", args: ["a"], state: { x: 1 } }` or `{ action: "incr", arg: "a", x: 1 }`
 * - Recognizes `{ state: { ... } }` (unlabeled observation)
 * - In flat records (without a nested `state`), skips only genuine logger metadata (log-level
 *   strings, epoch/ISO timestamps, and string `msg`/`message`/`target`/`logger`/`service`/`hostname`)
 *   so numeric spec fields like `time: 3` are preserved.
 * - Returns `null` for unrelated logs so noisy application logs are safely ignored.
 */
export function defaultRecordMapper(record: LogRecord): TraceLine | null {
  if (isPlainObject(record["spock"])) {
    return defaultRecordMapper(record["spock"]);
  }
  const event = typeof record["event"] === "string" ? record["event"] : undefined;
  const action = typeof record["action"] === "string" ? record["action"] : undefined;
  const rawState = isPlainObject(record["state"]) ? (record["state"] as TraceState) : undefined;

  let args: TraceArgs | undefined;
  if (Array.isArray(record["args"])) {
    args = record["args"] as TraceArgs;
  } else if (record["arg"] !== undefined) {
    args = [record["arg"]];
  }

  // Extract flat state fields when `state` wasn't passed as a nested object.
  // Preserve explicit `undefined` values so `validateTraceLine` catches broken JS fields
  // instead of silently dropping them into spock wildcards.
  const collectFlatState = (): TraceState | undefined => {
    const flat: Record<string, unknown> = {};
    let count = 0;
    for (const [k, v] of Object.entries(record)) {
      if (isIgnoredFlatMetaKey(k, v)) continue;
      flat[k] = v;
      count += 1;
    }
    return count > 0 ? flat : undefined;
  };

  if (event === "init") {
    const state = rawState ?? collectFlatState();
    return state !== undefined ? { state } : {};
  }

  if (action !== undefined && action.length > 0) {
    const state = rawState ?? collectFlatState();
    const line: { action: string; args?: TraceArgs; state?: TraceState } = { action };
    if (args !== undefined && args.length > 0) line.args = args;
    if (state !== undefined) line.state = state;
    return line;
  }

  if (rawState !== undefined) {
    return { state: rawState };
  }

  return null;
}

/** Options for [`captureConsole`]. */
export type ConsoleCaptureOptions = Readonly<{
  /** Console methods to intercept. Defaults to `["log", "info", "debug"]`. */
  methods?: readonly ("log" | "info" | "debug" | "warn")[] | undefined;
  /** Custom mapper from structured log objects to `TraceLine`s. Defaults to `defaultRecordMapper`. */
  mapper?: RecordMapper<LogRecord> | undefined;
  /** Optional target to forward lines to instead of (or in addition to) the returned `trace`. */
  target?: TraceTarget | undefined;
  /** Still forward intercepted calls to the original `console` methods. Defaults to `false`. */
  passthrough?: boolean | undefined;
}>;

/** Active console capture handle. Call `restore()` (or use `using`) when the test finishes. */
export interface ConsoleCapture {
  readonly trace: Trace;
  /**
   * Records the mapper threw on: ones it is meant to understand and can't (RFD0014: never a
   * silent skip). A mapper returns `null` for unrelated records, and throws for these; a test
   * should expect this to be empty.
   */
  readonly unmapped: ReadonlyArray<Readonly<{ record: LogRecord; error: unknown }>>;
  restore(): void;
  [Symbol.dispose](): void;
}

function tryExtractLogObject(args: readonly unknown[]): LogRecord | null {
  if (args.length === 0) return null;
  // Support `console.log({ ... })` and `console.log("msg", { ... })`
  for (const arg of args) {
    if (isPlainObject(arg)) return arg;
    if (typeof arg === "string") {
      const trimmed = arg.trim();
      if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
        try {
          const parsed: unknown = JSON.parse(trimmed);
          if (isPlainObject(parsed)) return parsed;
        } catch {
          // Not JSON; keep checking remaining arguments.
        }
      }
    }
  }
  return null;
}

/**
 * Intercepts existing `console.log`/`info`/`debug` structured JSON logs (e.g. Cloudflare
 * Workers Logs, Pino JSON transport, or plain `console.log({ action, ... })`) with zero
 * changes to application code.
 *
 * Works in both Node and Cloudflare Workers (`workerd`) test environments.
 */
export function captureConsole(options?: ConsoleCaptureOptions | undefined): ConsoleCapture {
  const methods = options?.methods ?? (["log", "info", "debug"] as const);
  const mapper = options?.mapper ?? defaultRecordMapper;
  const passthrough = options?.passthrough ?? false;
  const trace = createTrace();
  const target = options?.target;
  const unmapped: { record: LogRecord; error: unknown }[] = [];

  const originals = new Map<string, (...args: unknown[]) => void>();
  const c = console as unknown as Record<string, (...args: unknown[]) => void>;

  for (const method of methods) {
    const orig = c[method];
    if (typeof orig !== "function") continue;
    originals.set(method, orig);
    c[method] = (...args: unknown[]): void => {
      const record = tryExtractLogObject(args);
      if (record !== null) {
        let mapped: readonly TraceLine[];
        try {
          mapped = linesOf(mapper(record));
        } catch (error) {
          unmapped.push({ record, error });
          mapped = [];
        }
        for (const line of mapped) {
          trace.push(line);
          if (target !== undefined) emitToTarget(target, line);
        }
      }
      if (passthrough) {
        orig.apply(console, args);
      }
    };
  }

  let restored = false;
  const restore = (): void => {
    if (restored) return;
    restored = true;
    for (const [method, orig] of originals) {
      c[method] = orig;
    }
  };

  return {
    trace,
    unmapped,
    restore,
    [Symbol.dispose]: restore,
  };
}

/** Minimal structural OpenTelemetry span event shape (zero `@opentelemetry/*` dependency). */
export type OtelSpanEvent = Readonly<{
  name: string;
  attributes?: Readonly<Record<string, unknown>> | undefined;
}>;

/** Minimal structural OpenTelemetry `ReadableSpan` shape (zero `@opentelemetry/*` dependency). */
export type OtelReadableSpan = Readonly<{
  name: string;
  attributes: Readonly<Record<string, unknown>>;
  events?: readonly OtelSpanEvent[] | undefined;
}>;

/** Structural OpenTelemetry `SpanProcessor` compatible with `@opentelemetry/sdk-trace-base`. */
export interface OtelSpanProcessor {
  readonly trace: Trace;
  onStart(span: unknown, parentContext?: unknown): void;
  onEnd(span: OtelReadableSpan): void;
  forceFlush(): Promise<void>;
  shutdown(): Promise<void>;
}

/** Options for [`createOtelSpanProcessor`]. */
export type OtelProcessorOptions = Readonly<{
  /** Custom mapper from a completed OTel span to a `TraceLine` (or `null` to ignore). */
  mapSpan?: RecordMapper<OtelReadableSpan> | undefined;
  /** Custom mapper from a span event (`span.addEvent(...)`) to a `TraceLine`. */
  mapEvent?: ((event: OtelSpanEvent, span: OtelReadableSpan) => TraceLine | null | undefined) | undefined;
  /** Optional target to forward lines to in addition to the processor's `trace`. */
  target?: TraceTarget | undefined;
}>;

function defaultMapOtelSpan(span: OtelReadableSpan): TraceLine | null {
  const attrs = span.attributes;
  // First try the explicit record convention on attributes (`event`, `action`, `state`, ...).
  const direct = defaultRecordMapper(attrs);
  if (direct !== null) return direct;

  // Otherwise treat `spock.action` or `spock.init` attributes, or `span.name` + `state.*` attrs.
  const spockInit = attrs["spock.init"] === true || span.name === "init";
  const spockAction =
    typeof attrs["spock.action"] === "string" ? (attrs["spock.action"] as string) : undefined;

  const state: Record<string, unknown> = {};
  let hasState = false;
  for (const [k, v] of Object.entries(attrs)) {
    if (k.startsWith("state.")) {
      state[k.slice("state.".length)] = v;
      hasState = true;
    } else if (k.startsWith("spock.state.")) {
      state[k.slice("spock.state.".length)] = v;
      hasState = true;
    }
  }

  let args: TraceArgs | undefined;
  const rawArgs = attrs["spock.args"] ?? attrs["args"];
  if (Array.isArray(rawArgs)) {
    args = rawArgs as TraceArgs;
  } else if (attrs["spock.arg"] !== undefined) {
    args = [attrs["spock.arg"]];
  }

  if (spockInit) {
    return hasState ? { state } : {};
  }
  if (spockAction !== undefined) {
    const line: { action: string; args?: TraceArgs; state?: TraceState } = { action: spockAction };
    if (args !== undefined && args.length > 0) line.args = args;
    if (hasState) line.state = state;
    return line;
  }
  if (hasState) {
    const line: { action: string; args?: TraceArgs; state?: TraceState } = { action: span.name };
    if (args !== undefined && args.length > 0) line.args = args;
    line.state = state;
    return line;
  }
  return null;
}

/**
 * Creates a structural OpenTelemetry `SpanProcessor` (zero `@opentelemetry/*` dependency,
 * safe in both Node and Cloudflare Workers) that converts existing OTel spans and span
 * events into a `spock` trace automatically.
 */
export function createOtelSpanProcessor(
  options?: OtelProcessorOptions | undefined,
): OtelSpanProcessor {
  const trace = createTrace();
  const mapSpan = options?.mapSpan ?? defaultMapOtelSpan;
  const mapEvent = options?.mapEvent;
  const target = options?.target;

  const record = (mapped: TraceLine | readonly TraceLine[] | null | undefined): void => {
    for (const line of linesOf(mapped)) {
      trace.push(line);
      if (target !== undefined) emitToTarget(target, line);
    }
  };

  return {
    trace,
    onStart(): void {
      // Captured on span completion so attributes added during execution are present.
    },
    onEnd(span: OtelReadableSpan): void {
      if (span.events !== undefined && span.events.length > 0) {
        for (const ev of span.events) {
          if (mapEvent !== undefined) {
            record(mapEvent(ev, span));
          } else if (ev.attributes !== undefined) {
            record(defaultRecordMapper({ event: ev.name, ...ev.attributes }));
          }
        }
      }
      record(mapSpan(span));
    },
    async forceFlush(): Promise<void> {},
    async shutdown(): Promise<void> {},
  };
}

/** Minimal structural Cloudflare Workers `TailItem` shape (`wrangler tail --format json` / Tail Workers). */
export type WorkersTailLog = Readonly<{
  message?: readonly unknown[] | undefined;
  level?: string | undefined;
  timestamp?: number | undefined;
}>;

export type WorkersTailItem = Readonly<{
  logs?: readonly WorkersTailLog[] | undefined;
}>;

/**
 * Extracts a `spock` [`Trace`] from Cloudflare Workers `TailItem[]` logs (produced by a Tail
 * Worker or `wrangler tail --format json`), turning existing `console.log({ ... })` Workers
 * Logs directly into conformance traces with zero manual instrumentation.
 */
export function fromWorkersTail(
  items: readonly WorkersTailItem[],
  mapper: RecordMapper<LogRecord> = defaultRecordMapper,
): Trace {
  const trace = createTrace();
  for (const item of items) {
    if (item.logs === undefined) continue;
    for (const entry of item.logs) {
      if (entry.message === undefined) continue;
      const record = tryExtractLogObject(entry.message);
      if (record === null) continue;
      for (const line of linesOf(mapper(record))) {
        trace.push(line);
      }
    }
  }
  return trace;
}
