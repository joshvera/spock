import { SKIP, isPlainObject, sanitizeState, sanitizeValue } from "./sanitize.js";
import { createTrace } from "./trace.js";
import type {
  ConsoleCapture,
  ConsoleCaptureOptions,
  LogRecord,
  OtelProcessorOptions,
  OtelReadableSpan,
  OtelSpanProcessor,
  RecordMapper,
  TraceArgs,
  TraceLine,
  TraceState,
  TraceTarget,
} from "./types.js";

function emitToTarget(target: TraceTarget, line: TraceLine): void {
  if (typeof target === "function") {
    target(line);
  } else if ("record" in target && typeof target.record === "function") {
    target.record(line);
  } else if ("push" in target && typeof target.push === "function") {
    target.push(line);
  }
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
  "name",
]);

function isIgnoredFlatMetaKey(key: string, value: unknown): boolean {
  if (CONTROL_KEYS.has(key)) return true;
  if (key === "pid" || key === "v") {
    return typeof value === "number";
  }
  if (key === "level") {
    // Pino uses numeric levels (10..60); console/winston/slog use string levels.
    if (typeof value === "string") return LOG_LEVEL_STRINGS.has(value.toLowerCase());
    if (typeof value === "number") return value === 10 || value === 20 || value === 30 || value === 40 || value === 50 || value === 60;
    return false;
  }
  if (key === "time" || key === "timestamp" || key === "ts") {
    // Skip Unix epoch timestamps (>= 2001-09-09) or ISO-8601 strings;
    // preserve small integer logical clocks like `{ action: "tick", time: 3 }`.
    if (typeof value === "number") return Number.isFinite(value) && value >= 1_000_000_000;
    return typeof value === "string" && /^\d{4}-\d{2}-\d{2}[T ]/.test(value);
  }
  if (LOGGER_STRING_META_KEYS.has(key)) {
    return typeof value === "string";
  }
  return false;
}

function sanitizeArgs(raw: unknown): TraceArgs | undefined {
  if (!Array.isArray(raw)) return undefined;
  const clean = sanitizeValue(raw);
  return Array.isArray(clean) ? clean : undefined;
}

/**
 * Default convention mapper for structured logs and telemetry (`diagnostics_channel`,
 * Pino, `console.log({ ... })`, or OpenTelemetry attributes):
 *
 * - Unwraps `{ spock: { ... } }` envelopes
 * - Recognizes `{ event: "init", state?: { ... }, ... }` and `{ action: "init", ... }`
 * - Recognizes `{ action: "reserve", args?: [...], state?: { ... }, ... }`
 * - Recognizes `{ event: "reserve", state?: { ... }, ... }`
 * - Recognizes `{ state: { ... } }` (unlabeled observation)
 * - Auto-sanitizes non-JSON runtime values (functions, undefined, Buffers, class instances, circular refs)
 * - Returns `null` for unrelated logs so noisy application output is safely ignored.
 */
export function defaultRecordMapper(
  record: LogRecord,
  options?: Readonly<{ fields?: boolean | undefined }> | undefined,
): TraceLine | null {
  if (isPlainObject(record["spock"])) {
    return defaultRecordMapper(record["spock"], options);
  }
  const fieldsEnabled = options?.fields !== false;
  const event = typeof record["event"] === "string" ? record["event"] : undefined;
  const action = typeof record["action"] === "string" ? record["action"] : undefined;
  const rawState = isPlainObject(record["state"])
    ? sanitizeState(record["state"])
    : undefined;

  let args: TraceArgs | undefined;
  if (Array.isArray(record["args"])) {
    args = sanitizeArgs(record["args"]);
  } else if (record["arg"] !== undefined) {
    const cleanArg = sanitizeValue(record["arg"]);
    if (cleanArg !== SKIP) args = [cleanArg];
  }

  const collectFlatState = (): TraceState => {
    if (!fieldsEnabled) return {};
    const flat: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(record)) {
      if (isIgnoredFlatMetaKey(k, v)) continue;
      const clean = sanitizeValue(v);
      if (clean !== SKIP) {
        flat[k] = clean;
      }
    }
    return flat;
  };

  if (event === "init" || action === "init") {
    const state = fieldsEnabled ? (rawState ?? collectFlatState()) : {};
    return { state };
  }

  if (event === "observe") {
    const state = fieldsEnabled ? (rawState ?? collectFlatState()) : {};
    return { state };
  }

  const resolvedAction = action && action.length > 0 ? action : event && event.length > 0 ? event : undefined;
  if (resolvedAction !== undefined) {
    const state = fieldsEnabled ? (rawState ?? collectFlatState()) : {};
    const line: { action: string; args?: TraceArgs; state: TraceState } = {
      action: resolvedAction,
      state,
    };
    if (args !== undefined && args.length > 0) line.args = args;
    return line;
  }

  if (rawState !== undefined) {
    return { state: fieldsEnabled ? rawState : {} };
  }

  return null;
}

export function tryExtractLogObject(args: readonly unknown[]): LogRecord | null {
  if (args.length === 0) return null;

  // Support Pino-style `log.info({ free: 1, held: 1 }, "reserve")`
  if (args.length >= 2 && isPlainObject(args[0]) && typeof args[1] === "string") {
    const obj = args[0];
    if (obj["action"] === undefined && obj["event"] === undefined) {
      return { action: args[1], ...obj };
    }
    return obj;
  }

  // Support slog/console-style `log.info("reserve", { free: 1, held: 1 })`
  if (args.length >= 2 && typeof args[0] === "string" && isPlainObject(args[1])) {
    const obj = args[1];
    if (obj["action"] === undefined && obj["event"] === undefined) {
      return { action: args[0], ...obj };
    }
    return obj;
  }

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
 * Intercepts `console.log`/`info`/`debug` structured JSON logs (Pino JSON transport,
 * Workers Logs, or plain `console.log({ action, ... })`) with zero changes to app code.
 */
export function captureConsole(options?: ConsoleCaptureOptions | undefined): ConsoleCapture {
  const methods = options?.methods ?? (["log", "info", "debug"] as const);
  const fieldsEnabled = options?.fields !== false;
  const mapper: RecordMapper<LogRecord> =
    options?.mapper ?? ((rec) => defaultRecordMapper(rec, { fields: fieldsEnabled }));
  const passthrough = options?.passthrough ?? false;
  const trace = createTrace();
  const target = options?.target;

  const originals = new Map<string, (...args: unknown[]) => void>();
  const c = console as unknown as Record<string, (...args: unknown[]) => void>;

  for (const method of methods) {
    const orig = c[method];
    if (typeof orig !== "function") continue;
    originals.set(method, orig);
    c[method] = (...args: unknown[]): void => {
      const record = tryExtractLogObject(args);
      if (record !== null) {
        const mapped = mapper(record);
        if (mapped !== null && mapped !== undefined) {
          const line: TraceLine = fieldsEnabled ? mapped : { ...mapped, state: {} };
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
    restore,
    [Symbol.dispose]: restore,
  };
}

function defaultMapOtelSpan(
  span: OtelReadableSpan,
  fieldsEnabled: boolean,
): TraceLine | null {
  const attrs = span.attributes;
  const direct = defaultRecordMapper(attrs, { fields: fieldsEnabled });
  if (direct !== null) return direct;

  const spockInit = attrs["spock.init"] === true || span.name === "init";
  const spockAction =
    typeof attrs["spock.action"] === "string" ? (attrs["spock.action"] as string) : undefined;

  const state: Record<string, unknown> = {};
  let hasState = false;
  for (const [k, v] of Object.entries(attrs)) {
    let fieldKey: string | undefined;
    if (k.startsWith("state.")) {
      fieldKey = k.slice("state.".length);
    } else if (k.startsWith("spock.state.")) {
      fieldKey = k.slice("spock.state.".length);
    }
    if (fieldKey !== undefined) {
      const clean = sanitizeValue(v);
      if (clean !== SKIP) {
        state[fieldKey] = clean;
        hasState = true;
      }
    }
  }

  let args: TraceArgs | undefined;
  const rawArgs = attrs["spock.args"] ?? attrs["args"];
  if (Array.isArray(rawArgs)) {
    args = sanitizeArgs(rawArgs);
  } else if (attrs["spock.arg"] !== undefined) {
    const clean = sanitizeValue(attrs["spock.arg"]);
    if (clean !== SKIP) args = [clean];
  }

  const finalState = fieldsEnabled ? state : {};

  if (spockInit) {
    return { state: finalState };
  }
  if (spockAction !== undefined) {
    const line: { action: string; args?: TraceArgs; state: TraceState } = {
      action: spockAction,
      state: finalState,
    };
    if (args !== undefined && args.length > 0) line.args = args;
    return line;
  }
  if (hasState) {
    const line: { action: string; args?: TraceArgs; state: TraceState } = {
      action: span.name,
      state: finalState,
    };
    if (args !== undefined && args.length > 0) line.args = args;
    return line;
  }
  return null;
}

/**
 * Creates a structural OpenTelemetry `SpanProcessor` (zero `@opentelemetry/*` dependency)
 * that converts OTel spans and span events into a `spock` trace automatically.
 */
export function createOtelSpanProcessor(
  options?: OtelProcessorOptions | undefined,
): OtelSpanProcessor {
  const trace = createTrace();
  const fieldsEnabled = options?.fields !== false;
  const mapSpan: RecordMapper<OtelReadableSpan> =
    options?.mapSpan ?? ((span) => defaultMapOtelSpan(span, fieldsEnabled));
  const mapEvent = options?.mapEvent;
  const target = options?.target;

  const record = (line: TraceLine | null | undefined | void): void => {
    if (line === null || line === undefined) return;
    const normalized: TraceLine = fieldsEnabled ? line : { ...line, state: {} };
    trace.push(normalized);
    if (target !== undefined) emitToTarget(target, normalized);
  };

  return {
    trace,
    onStart(): void {},
    onEnd(span: OtelReadableSpan): void {
      if (span.events !== undefined && span.events.length > 0) {
        for (const ev of span.events) {
          if (mapEvent !== undefined) {
            record(mapEvent(ev, span));
          } else if (ev.attributes !== undefined) {
            record(defaultRecordMapper({ event: ev.name, ...ev.attributes }, { fields: fieldsEnabled }));
          }
        }
      }
      record(mapSpan(span));
    },
    async forceFlush(): Promise<void> {},
    async shutdown(): Promise<void> {},
  };
}
