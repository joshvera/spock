import type { SpockRecorder, TraceArgs, TraceInput, TraceLine, TraceState } from "./types.js";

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
      `tear-spock: ${where} is undefined (JSON.stringify would drop it and spock trace treats missing fields as wildcards)`,
    );
  }
  if (typeof value === "number" && !Number.isFinite(value)) {
    throw new RangeError(
      `tear-spock: ${where} is ${String(value)} (JSON.stringify would encode it as null and spock trace treats null as a wildcard)`,
    );
  }
  if (typeof value === "bigint" || typeof value === "function" || typeof value === "symbol") {
    throw new TypeError(
      `tear-spock: ${where} is a ${typeof value}, which cannot be serialized faithfully to a spock trace`,
    );
  }
  if (typeof value !== "object" || value === null) {
    return;
  }
  if (seen.has(value)) {
    throw new TypeError(`tear-spock: ${where} contains a circular reference`);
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
      `tear-spock: ${where} is a ${String(ctorName)} instance (convert it to a plain object or array before recording)`,
    );
  }
  if ("toJSON" in value && typeof (value as { toJSON?: unknown }).toJSON === "function") {
    throw new TypeError(
      `tear-spock: ${where} defines a custom toJSON() method (pass a plain data object instead so serialization cannot drop fields)`,
    );
  }
  seen.add(value);
  for (const key of Object.keys(value)) {
    assertValidTraceValue(value[key], `${path}.${key}`, lineNumber, seen);
  }
  seen.delete(value);
}

/**
 * Validate that a `TraceLine` holds only plain JSON-faithful data (primitives, arrays, and
 * plain objects with no `undefined`, `NaN`, `±Infinity`, `bigint`, functions, symbols, class
 * instances, `Map`/`Set`, custom `toJSON`, or cycles).
 */
export function validateTraceLine(line: TraceLine, lineNumber?: number): void {
  const seen = new Set<object>();
  if (line.action !== undefined && (typeof line.action !== "string" || line.action.length === 0)) {
    throw new TypeError("tear-spock: trace line `action` must be a non-empty string when provided");
  }
  if (line.args !== undefined) {
    assertValidTraceValue(line.args, "args", lineNumber, seen);
  }
  if (line.state !== undefined) {
    if (!isPlainObject(line.state)) {
      throw new TypeError("tear-spock: trace line `state` must be a plain object");
    }
    assertValidTraceValue(line.state, "state", lineNumber, seen);
  }
}

function clonePlain<T>(value: T): T {
  return structuredClone(value);
}

/** Serialize trace lines to NDJSON expected by `spock trace`. */
export function toNdjson(lines: readonly TraceLine[]): string {
  if (lines.length === 0) return "";
  return `${lines
    .map((line, i) => {
      validateTraceLine(line, i + 1);
      const wire: Record<string, unknown> = {};
      if (line.action !== undefined) wire["action"] = line.action;
      if (line.args !== undefined) wire["args"] = line.args;
      if (line.state !== undefined) wire["state"] = line.state;
      return JSON.stringify(wire);
    })
    .join("\n")}\n`;
}

/** Type guard for a `SpockRecorder` created by `createSpockTrace()`. */
export function isSpockRecorder(value: unknown): value is SpockRecorder {
  return (
    typeof value === "object" &&
    value !== null &&
    "toNdjson" in value &&
    typeof (value as { toNdjson?: unknown }).toNdjson === "function" &&
    "lines" in value &&
    typeof (value as { lines?: unknown }).lines === "function"
  );
}

/** Normalize a `SpockRecorder`, `TraceLine[]`, or raw NDJSON string into NDJSON text. */
export function normalizeTraceInput(input: TraceInput): string {
  if (typeof input === "string") {
    return input.length === 0 || input.endsWith("\n") ? input : `${input}\n`;
  }
  if (isSpockRecorder(input)) {
    return input.toNdjson();
  }
  return toNdjson(input);
}

/**
 * Create a fresh, isolated trace recorder for one trial or property-test attempt.
 * Snapshots every recorded state immediately so later mutations cannot alter prior observations.
 */
export function createSpockTrace(): SpockRecorder {
  const entries: TraceLine[] = [];

  const recorder: SpockRecorder = {
    init(state: TraceState): SpockRecorder {
      if (entries.length > 0) {
        throw new Error("tear-spock: init() must be the first observation in a trace");
      }
      const line: TraceLine = { state: clonePlain(state) };
      validateTraceLine(line, 1);
      entries.push(line);
      return recorder;
    },
    step(state: TraceState, action?: string, args?: TraceArgs): SpockRecorder {
      const line: TraceLine =
        action !== undefined
          ? { action, args: clonePlain(args ?? []), state: clonePlain(state) }
          : { state: clonePlain(state) };
      validateTraceLine(line, entries.length + 1);
      entries.push(line);
      return recorder;
    },
    push(line: TraceLine): SpockRecorder {
      const copy: TraceLine = {
        ...(line.action !== undefined ? { action: line.action } : {}),
        ...(line.args !== undefined ? { args: clonePlain(line.args) } : {}),
        ...(line.state !== undefined ? { state: clonePlain(line.state) } : {}),
      };
      validateTraceLine(copy, entries.length + 1);
      entries.push(copy);
      return recorder;
    },
    lines(): readonly TraceLine[] {
      return [...entries];
    },
    toNdjson(): string {
      return toNdjson(entries);
    },
    get length(): number {
      return entries.length;
    },
  };

  return recorder;
}
