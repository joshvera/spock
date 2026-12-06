import type { SpockSession, Trace, TraceArgs, TraceInput, TraceLine, TraceState } from "./types.js";

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function assertValidTraceValue(
  value: unknown,
  path: string,
  lineNumber: number | undefined,
  seen: Set<object>,
): void {
  const where = lineNumber !== undefined ? `trace line ${lineNumber} (${path})` : path;
  if (value === undefined) {
    throw new TypeError(
      `vitest-spock: ${where} is undefined (JSON.stringify would drop it and spock trace treats missing fields as wildcards)`,
    );
  }
  if (typeof value === "number" && !Number.isFinite(value)) {
    throw new RangeError(
      `vitest-spock: ${where} is ${String(value)} (JSON.stringify would encode it as null and spock trace treats null as a wildcard)`,
    );
  }
  if (typeof value === "bigint" || typeof value === "function" || typeof value === "symbol") {
    throw new TypeError(
      `vitest-spock: ${where} is a ${typeof value}, which cannot be serialized to a spock trace`,
    );
  }
  if (typeof value !== "object" || value === null) {
    return;
  }
  if (seen.has(value)) {
    throw new TypeError(`vitest-spock: ${where} contains a circular reference`);
  }
  if (Array.isArray(value)) {
    seen.add(value);
    for (let i = 0; i < value.length; i += 1) {
      assertValidTraceValue(value[i], `${path}[${i}]`, lineNumber, seen);
    }
    seen.delete(value);
    return;
  }
  if (!isPlainObject(value)) {
    const ctorName =
      (value as { constructor?: { name?: unknown } }).constructor?.name ?? "non-plain object";
    throw new TypeError(
      `vitest-spock: ${where} is a ${String(ctorName)} instance (JSON.stringify cannot serialize non-plain objects faithfully; convert it to a plain object or array)`,
    );
  }
  if ("toJSON" in value && typeof (value as { toJSON?: unknown }).toJSON === "function") {
    throw new TypeError(
      `vitest-spock: ${where} defines a custom toJSON() method (pass a plain data object instead so serialization cannot drop fields)`,
    );
  }
  seen.add(value);
  for (const key of Object.keys(value)) {
    assertValidTraceValue(value[key], `${path}.${key}`, lineNumber, seen);
  }
  seen.delete(value);
}

/**
 * Validates that a `TraceLine` contains only plain JSON-faithful data (primitives, arrays, and
 * plain objects with no `NaN`, `±Infinity`, `undefined`, `bigint`, `function`, `symbol`, class
 * instances, `Map`/`Set`, custom `toJSON`, or cycles) inside `state` or `args`.
 */
export function validateTraceLine(line: TraceLine, lineNumber?: number): void {
  const seen = new Set<object>();
  if (line.args !== undefined) {
    assertValidTraceValue(line.args, "args", lineNumber, seen);
  }
  if (line.state !== undefined) {
    assertValidTraceValue(line.state, "state", lineNumber, seen);
  }
}

/** Serialize trace lines to NDJSON expected by `spock trace`, rejecting non-JSON runtime values. */
export function toNdjson(lines: readonly TraceLine[]): string {
  if (lines.length === 0) return "";
  return `${lines
    .map((line, i) => {
      validateTraceLine(line, i + 1);
      return JSON.stringify(line);
    })
    .join("\n")}\n`;
}

/** Type guard for a live host-collected `SpockSession`. */
export function isSpockSession(value: unknown): value is SpockSession {
  return (
    typeof value === "object" &&
    value !== null &&
    "__spockSession" in value &&
    (value as { __spockSession?: unknown }).__spockSession === true
  );
}

/** Type guard for a `Trace` builder created by `createTrace()`. */
export function isTraceBuilder(value: unknown): value is Trace {
  return (
    typeof value === "object" &&
    value !== null &&
    "toNdjson" in value &&
    typeof (value as { toNdjson?: unknown }).toNdjson === "function" &&
    "lines" in value &&
    typeof (value as { lines?: unknown }).lines === "function"
  );
}

/** Convert a `Trace`, `TraceLine[]`, or raw NDJSON string into `{ ndjson, lines }`. */
export function normalizeTraceInput(input: Exclude<TraceInput, SpockSession>): {
  ndjson: string;
  lines: readonly TraceLine[];
} {
  if (typeof input === "string") {
    const trimmed = input.trim();
    const lines: TraceLine[] = [];
    if (trimmed.length > 0) {
      for (const raw of trimmed.split(/\r?\n/)) {
        if (raw.trim().length === 0) continue;
        try {
          lines.push(JSON.parse(raw) as TraceLine);
        } catch {
          // Leave parse errors to `spock trace`, which reports exact line numbers.
        }
      }
    }
    return { ndjson: trimmed.length === 0 ? "" : `${trimmed}\n`, lines };
  }
  if (isTraceBuilder(input)) {
    const lines = input.lines();
    return { ndjson: toNdjson(lines), lines };
  }
  if (Array.isArray(input)) {
    return { ndjson: toNdjson(input), lines: input };
  }
  throw new TypeError(
    "Expected a Trace (from createTrace()), SpockSession, TraceLine[], or NDJSON string",
  );
}

class TraceBuilder implements Trace {
  readonly #lines: TraceLine[] = [];

  constructor(initialState?: TraceState | undefined) {
    if (initialState !== undefined) {
      this.#lines.push({ state: initialState });
    }
  }

  init(state: TraceState): this {
    this.#lines.push({ state });
    return this;
  }

  step(
    action: string,
    argsOrState?: TraceArgs | TraceState | undefined,
    state?: TraceState | undefined,
  ): this {
    if (argsOrState === undefined) {
      this.#lines.push(state === undefined ? { action } : { action, state });
      return this;
    }
    if (Array.isArray(argsOrState)) {
      const line: TraceLine =
        state === undefined
          ? { action, args: argsOrState }
          : { action, args: argsOrState, state };
      this.#lines.push(line);
      return this;
    }
    // `argsOrState` is a state snapshot object.
    this.#lines.push({ action, state: argsOrState as TraceState });
    return this;
  }

  saw(state: TraceState): this {
    this.#lines.push({ state });
    return this;
  }

  /** A line of the system's own log, for the model's `log` action (RFD0008 Slice 2). */
  line(value: unknown, state?: TraceState): this {
    this.#lines.push(state === undefined ? { line: value } : { line: value, state });
    return this;
  }

  push(line: TraceLine): this {
    this.#lines.push(line);
    return this;
  }

  lines(): readonly TraceLine[] {
    return [...this.#lines];
  }

  toNdjson(): string {
    return toNdjson(this.#lines);
  }

  get length(): number {
    return this.#lines.length;
  }

  clear(): this {
    this.#lines.length = 0;
    return this;
  }
}

/**
 * Create an in-memory trace recorder for conformance testing against a `.spock` spec.
 *
 * Optionally pass `initialState` to immediately record line 1 (`{ state: initialState }`).
 */
export function createTrace(initialState?: TraceState | undefined): Trace {
  return new TraceBuilder(initialState);
}
