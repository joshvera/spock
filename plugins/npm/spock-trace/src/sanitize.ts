import type { TraceState } from "./types.js";

/** Retain an explicit float annotation across sanitization and repeated snapshots. */
export class TraceFloat {
  constructor(readonly value: number) {
    if (!Number.isFinite(value)) {
      throw new RangeError("spock-trace: f64 expects a finite number");
    }
    Object.freeze(this);
  }

  toJSON(): number {
    return this.value;
  }
}

/** Mark a finite JavaScript number as a float, including integral values beyond 2^53. */
export function f64(value: number): TraceFloat {
  return new TraceFloat(value);
}

/** Sentinel returned when a runtime value cannot be represented as clean Spock JSON. */
export const SKIP: unique symbol = Symbol("spock.skip");

export function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

/**
 * Convert an arbitrary JS runtime value into a safe Spock JSON value, or {@link SKIP}
 * if it is a non-JSON runtime object (functions, symbols, undefined, Buffers/TypedArrays,
 * circular references, or framework class instances such as Sockets, Requests, or Docs).
 *
 * Numeric observations are never silently dropped into wildcards: `NaN`, `Infinity`, and
 * `-Infinity` are encoded using Spock's special float strings (`"NaN"`, `"Infinity"`,
 * `"-Infinity"`), and finite numbers (including large magnitudes `>= 2^53`) are preserved
 * for downstream validation rather than stripped.
 */
export function sanitizeValue(value: unknown, seen: Set<object> = new Set()): unknown {
  if (value instanceof TraceFloat) return value;
  if (value === null || typeof value === "boolean" || typeof value === "string") {
    return value;
  }
  if (typeof value === "number") {
    if (Number.isNaN(value)) return "NaN";
    if (value === Infinity) return "Infinity";
    if (value === -Infinity) return "-Infinity";
    return value;
  }
  if (typeof value === "bigint") {
    const asNum = Number(value);
    return Number.isSafeInteger(asNum) ? asNum : value.toString();
  }
  if (
    value === undefined ||
    typeof value === "function" ||
    typeof value === "symbol"
  ) {
    return SKIP;
  }
  if (typeof value !== "object") {
    return SKIP;
  }
  if (seen.has(value)) {
    return SKIP;
  }

  // Binary buffers / typed arrays are runtime transport payloads, not spec values.
  if (ArrayBuffer.isView(value) || value instanceof ArrayBuffer) {
    return SKIP;
  }
  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? SKIP : value.toISOString();
  }
  if (value instanceof URL) {
    return value.toString();
  }
  if (value instanceof Error) {
    return { name: value.name, message: value.message };
  }
  if (value instanceof Set) {
    seen.add(value);
    const out: unknown[] = [];
    for (const item of value) {
      const clean = sanitizeValue(item, seen);
      if (clean === SKIP) {
        seen.delete(value);
        return SKIP;
      }
      out.push(clean);
    }
    seen.delete(value);
    return out;
  }
  if (value instanceof Map) {
    seen.add(value);
    const out: Record<string, unknown> = {};
    for (const [k, v] of value.entries()) {
      const clean = sanitizeValue(v, seen);
      if (clean !== SKIP) {
        out[String(k)] = clean;
      }
    }
    seen.delete(value);
    return out;
  }
  if (Array.isArray(value)) {
    seen.add(value);
    const out: unknown[] = [];
    for (let i = 0; i < value.length; i += 1) {
      if (!(i in value)) {
        seen.delete(value);
        return SKIP;
      }
      const clean = sanitizeValue(value[i], seen);
      if (clean === SKIP) {
        seen.delete(value);
        return SKIP;
      }
      out.push(clean);
    }
    seen.delete(value);
    return out;
  }

  // Drop non-plain runtime class instances (Sockets, Requests, Docs, Streams, etc.)
  if (!isPlainObject(value)) {
    return SKIP;
  }

  seen.add(value);
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(value)) {
    const clean = sanitizeValue(value[key], seen);
    if (clean !== SKIP) {
      out[key] = clean;
    }
  }
  seen.delete(value);
  return out;
}

/**
 * Sanitize an object into a clean plain {@link TraceState}, dropping non-JSON values
 * (undefined, functions, NaN/Infinity, Buffers, circular references, and nested class instances).
 */
export function sanitizeState(value: unknown): TraceState {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return {};
  }
  if (value instanceof Map) {
    const clean = sanitizeValue(value);
    return isPlainObject(clean) ? clean : {};
  }
  const seen = new Set<object>([value]);
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(value as Record<string, unknown>)) {
    const clean = sanitizeValue((value as Record<string, unknown>)[key], seen);
    if (clean !== SKIP) {
      out[key] = clean;
    }
  }
  return out;
}
