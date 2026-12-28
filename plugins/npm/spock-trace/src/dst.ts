import { stringifyJson } from "./trace.js";
import type { TraceState } from "./types.js";

/** Default in-memory HTTP control-plane endpoint exposed by `spock-dst-wasm` (WASI P2). */
export const DST_CTL_URL = "http://spock.ctl/rpc";

/** Chaos intensity presets understood by the host control plane. */
export type DstIntensity = "low" | "medium" | "high";

/** Options for constructing a {@link DstCtl} client. */
export type DstCtlOptions = Readonly<{
  /** Control-plane RPC URL. Defaults to {@link DST_CTL_URL} (`http://spock.ctl/rpc`). */
  endpoint?: string | undefined;
  /** Custom `fetch` implementation (defaults to `globalThis.fetch`). */
  fetch?: typeof globalThis.fetch | undefined;
}>;

/** Reply returned by `ctl.ping()`. */
export type DstPingReply = Readonly<{
  ok: true;
  host: string;
  version: string;
  mode?: string;
  seed?: number;
  steps?: number;
  faults?: Readonly<Record<string, unknown>>;
}>;

/** Virtual clock snapshot returned by `ctl.timeNow()`. */
export type DstVirtualTime = Readonly<{
  wall_ns: number;
  wall_ms: number;
  mono_ns: number;
  mono_ms: number;
  warped_ms: number;
}>;

/** Outbound HTTP fault-injection parameters for `ctl.httpSetFaults()`. */
export type DstHttpFaults = Readonly<{
  /** Probability (0..100) of returning an injected HTTP error status. */
  statusPct?: number | undefined;
  /** Single HTTP error status code to inject (e.g. `503`). */
  statusCode?: number | undefined;
  /** Pool of HTTP status codes to choose from deterministically (e.g. `[429, 500, 503]`). */
  statusCodes?: readonly number[] | undefined;
  /** Probability (0..100) of dropping/timing out an outbound request. */
  dropPct?: number | undefined;
  /** Probability (0..100) of abruptly terminating the connection mid-request. */
  disconnectPct?: number | undefined;
  /** Probability (0..100) of injecting virtual latency before responding. */
  delayPct?: number | undefined;
  /** Fixed virtual latency in milliseconds (sets both min & max). */
  delayMs?: number | undefined;
  /** Minimum virtual latency in milliseconds. */
  delayMinMs?: number | undefined;
  /** Maximum virtual latency in milliseconds. */
  delayMaxMs?: number | undefined;
  /** Optional URL prefix filter (`null` clears the filter and applies to all outbound URLs). */
  urlPrefix?: string | null | undefined;
}>;

/** Programmable in-memory HTTP mock response registered via `ctl.httpMock()`. */
export type DstHttpMock = Readonly<{
  /** URL prefix to match (longest prefix wins). */
  prefix: string;
  /** Optional HTTP method filter (e.g. `"GET"`, `"POST"`). Matches any method when omitted. */
  method?: string | undefined;
  /** HTTP status code (defaults to `200`). */
  status?: number | undefined;
  /** Optional response headers. */
  headers?: Readonly<Record<string, string>> | undefined;
  /** Plain string response body (ignored when `json` is provided). */
  body?: string | undefined;
  /** JSON-serializable response body (automatically sets `content-type: application/json`). */
  json?: unknown;
  /** Virtual latency in milliseconds applied before this mock responds. */
  delayMs?: number | undefined;
  /** Optional match budget; once consumed `times` times, the mock expires. */
  times?: number | undefined;
  /** Clear existing mocks for `prefix` before registering this mock. */
  clear?: boolean | undefined;
}>;

/** Outbound HTTP telemetry returned by `ctl.httpStats()`. */
export type DstHttpStats = Readonly<{
  total: number;
  mocked: number;
  fault_status: number;
  fault_dropped: number;
  fault_disconnected: number;
  fault_delayed: number;
  unmocked: number;
}>;

/** Host trace event returned by `ctl.traceRead()`. */
export type DstTraceEvent = Readonly<{
  channel: string;
  at_ms: number;
  event: Readonly<Record<string, unknown>>;
}>;

/** Error raised when a control-plane RPC fails or returns `{ ok: false }`. */
export class DstCtlError extends Error {
  readonly op: string;
  readonly response?: unknown;

  constructor(op: string, message: string, response?: unknown) {
    super(`DstCtl(${op}): ${message}`);
    this.name = "DstCtlError";
    this.op = op;
    this.response = response;
  }
}

/**
 * Client for the Spock DST host control plane (`http://spock.ctl/rpc`).
 *
 * Uses standard Web `fetch`, so it works identically inside SpiderMonkey WASI P2
 * (`spock-dst-wasm`), Cloudflare Workers, browsers, Bun, and Node >= 18.
 */
export class DstCtl {
  readonly endpoint: string;
  readonly #fetchImpl: typeof globalThis.fetch;

  constructor(options: DstCtlOptions = {}) {
    this.endpoint = options.endpoint ?? DST_CTL_URL;
    const fetchFn = options.fetch ?? globalThis.fetch;
    if (typeof fetchFn !== "function") {
      throw new DstCtlError("init", "global fetch() is not available in this runtime");
    }
    this.#fetchImpl = fetchFn;
  }

  static connect(options: DstCtlOptions = {}): DstCtl {
    return new DstCtl(options);
  }

  /** Send a raw JSON RPC request to the host control plane and return the decoded reply. */
  async call<T extends Record<string, unknown> = Record<string, unknown>>(
    req: Record<string, unknown>,
  ): Promise<T> {
    const op = typeof req["op"] === "string" ? req["op"] : "unknown";
    const res = await this.#fetchImpl(this.endpoint, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(req),
    });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      throw new DstCtlError(op, `HTTP ${res.status}${text ? `: ${text}` : ""}`);
    }
    const payload = (await res.json()) as Record<string, unknown>;
    if (payload["ok"] !== true) {
      const msg =
        typeof payload["error"] === "string" ? payload["error"] : "control plane request failed";
      throw new DstCtlError(op, msg, payload);
    }
    return payload as T;
  }

  async ping(): Promise<DstPingReply> {
    return this.call<DstPingReply>({ op: "ping" });
  }

  async timeNow(): Promise<DstVirtualTime> {
    const r = await this.call<Record<string, unknown>>({ op: "time.now" });
    return {
      wall_ns: Number(r["wall_ns"] ?? 0),
      wall_ms: Number(r["wall_ms"] ?? 0),
      mono_ns: Number(r["mono_ns"] ?? 0),
      mono_ms: Number(r["mono_ms"] ?? 0),
      warped_ms: Number(r["warped_ms"] ?? 0),
    };
  }

  /** Instantly advance both monotonic and wall virtual clocks by `ms` milliseconds. */
  async timeAdvanceMs(ms: number): Promise<number> {
    const r = await this.call<Record<string, unknown>>({
      op: "time.advance_ms",
      ms: Math.max(0, Math.trunc(ms)),
    });
    return Number(r["wall_ms"] ?? 0);
  }

  /** Jump ONLY the wall clock forward or backward by `deltaMs` (NTP skew / leap second). */
  async timeJumpWallMs(deltaMs: number): Promise<number> {
    const r = await this.call<Record<string, unknown>>({
      op: "time.jump_wall_ms",
      delta_ms: Math.trunc(deltaMs),
    });
    return Number(r["wall_ms"] ?? 0);
  }

  /** Enable seeded chaos across the requested domains (defaults to `["http"]`). */
  async faultsChaos(
    intensity: DstIntensity = "medium",
    domains?: readonly string[],
  ): Promise<Record<string, unknown>> {
    const body: Record<string, unknown> = { op: "faults.chaos", intensity };
    if (domains !== undefined) {
      body["domains"] = [...domains];
    }
    return this.call(body);
  }

  /** Clear all injected faults (preserves registered `http.mock` endpoints). */
  async faultsClear(): Promise<void> {
    await this.call({ op: "faults.clear" });
  }

  /** Configure deterministic outbound `fetch` fault rates (status, drop, disconnect, delay). */
  async httpSetFaults(faults: DstHttpFaults): Promise<Record<string, unknown>> {
    const body: Record<string, unknown> = { op: "http.set_faults" };
    if (faults.statusPct !== undefined) body["status_pct"] = faults.statusPct;
    if (faults.statusCode !== undefined) body["status_code"] = faults.statusCode;
    if (faults.statusCodes !== undefined) body["status_codes"] = [...faults.statusCodes];
    if (faults.dropPct !== undefined) body["drop_pct"] = faults.dropPct;
    if (faults.disconnectPct !== undefined) body["disconnect_pct"] = faults.disconnectPct;
    if (faults.delayPct !== undefined) body["delay_pct"] = faults.delayPct;
    if (faults.delayMs !== undefined) body["delay_ms"] = faults.delayMs;
    if (faults.delayMinMs !== undefined) body["delay_min_ms"] = faults.delayMinMs;
    if (faults.delayMaxMs !== undefined) body["delay_max_ms"] = faults.delayMaxMs;
    if (faults.urlPrefix !== undefined) body["url_prefix"] = faults.urlPrefix;
    return this.call(body);
  }

  /** Register a programmable in-memory HTTP mock response for a URL prefix. */
  async httpMock(mock: DstHttpMock): Promise<number> {
    const body: Record<string, unknown> = {
      op: "http.mock",
      prefix: mock.prefix,
    };
    if (mock.method !== undefined) body["method"] = mock.method;
    if (mock.status !== undefined) body["status"] = mock.status;
    if (mock.headers !== undefined) body["headers"] = { ...mock.headers };
    if (mock.json !== undefined) {
      body["json"] = mock.json;
    } else if (mock.body !== undefined) {
      body["body"] = mock.body;
    }
    if (mock.delayMs !== undefined) body["delay_ms"] = mock.delayMs;
    if (mock.times !== undefined) body["times"] = mock.times;
    if (mock.clear !== undefined) body["clear"] = mock.clear;
    const r = await this.call<Record<string, unknown>>(body);
    return Number(r["id"] ?? 0);
  }

  /** Clear registered HTTP mocks (all mocks when `prefix` is omitted). */
  async httpClearMocks(prefix?: string): Promise<void> {
    if (prefix === undefined) {
      await this.call({ op: "http.clear_mocks" });
    } else {
      await this.call({ op: "http.mock", prefix, clear: true, times: 0 });
    }
  }

  /** Read outbound HTTP counters from the host sandbox. */
  async httpStats(): Promise<DstHttpStats> {
    const r = await this.call<Record<string, unknown>>({ op: "http.stats" });
    return {
      total: Number(r["total"] ?? 0),
      mocked: Number(r["mocked"] ?? 0),
      fault_status: Number(r["fault_status"] ?? 0),
      fault_dropped: Number(r["fault_dropped"] ?? 0),
      fault_disconnected: Number(r["fault_disconnected"] ?? 0),
      fault_delayed: Number(r["fault_delayed"] ?? 0),
      unmocked: Number(r["unmocked"] ?? 0),
    };
  }

  /** Enable host-side event tracing on the given channels (e.g. `["requests", "faults", "clock"]`). */
  async traceEnable(channels?: readonly string[]): Promise<void> {
    const body: Record<string, unknown> = { op: "trace.enable" };
    if (channels !== undefined) body["channels"] = [...channels];
    await this.call(body);
  }

  /** Disable host-side event tracing. */
  async traceDisable(): Promise<void> {
    await this.call({ op: "trace.disable" });
  }

  /** Read host-side trace events, optionally filtered to one channel. */
  async traceRead(
    channel?: string,
    options: Readonly<{ clear?: boolean | undefined }> = {},
  ): Promise<DstTraceEvent[]> {
    const body: Record<string, unknown> = { op: "trace.read" };
    if (channel !== undefined) body["channel"] = channel;
    if (options.clear !== undefined) body["clear"] = options.clear;
    const r = await this.call<Record<string, unknown>>(body);
    const events = r["events"];
    return Array.isArray(events) ? (events as DstTraceEvent[]) : [];
  }
}

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 PRNG
// ---------------------------------------------------------------------------

const MASK64 = 0xffff_ffff_ffff_ffffn;
const SPLITMIX_GAMMA = 0x9e37_79b9_7f4a_7c15n;
const SPLITMIX_MUL1 = 0xbf58_476d_1ce4_e5b9n;
const SPLITMIX_MUL2 = 0x94d0_49bb_1331_11ebn;
const FLOAT53_SCALE = 9007199254740992; // 2 ** 53

function readSeedFromCrypto(): bigint {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj && typeof cryptoObj.getRandomValues === "function") {
    const buf = new Uint32Array(2);
    cryptoObj.getRandomValues(buf);
    const lo = BigInt(buf[0] ?? 0);
    const hi = BigInt(buf[1] ?? 0);
    return (hi << 32n) | lo;
  }
  return 0n;
}

/**
 * Deterministic 64-bit SplitMix64 PRNG matching Rust's `spock_trace::dst::Rng`.
 *
 * When constructed with no seed, reads 64 bits from `crypto.getRandomValues` —
 * which inside `spock-dst-wasm` is backed by the host's seeded `SplitMix64` RNG.
 */
export class DstRng {
  #state: bigint;

  constructor(seed?: number | bigint) {
    const initial =
      seed === undefined
        ? readSeedFromCrypto()
        : BigInt.asUintN(64, typeof seed === "bigint" ? seed : BigInt(Math.trunc(seed)));
    this.#state = (initial ^ SPLITMIX_GAMMA) & MASK64;
  }

  static fromSeed(seed: number | bigint): DstRng {
    return new DstRng(seed);
  }

  static fromCrypto(): DstRng {
    return new DstRng();
  }

  /** Next unsigned 64-bit integer (`0n ..= 2n ** 64n - 1n`). */
  nextU64(): bigint {
    this.#state = (this.#state + SPLITMIX_GAMMA) & MASK64;
    let z = this.#state;
    z = ((z ^ (z >> 30n)) * SPLITMIX_MUL1) & MASK64;
    z = ((z ^ (z >> 27n)) * SPLITMIX_MUL2) & MASK64;
    return (z ^ (z >> 31n)) & MASK64;
  }

  /** Next unsigned 32-bit integer (`0 ..= 0xffff_ffff`). */
  nextU32(): number {
    return Number((this.nextU64() >> 32n) & 0xffff_ffffn);
  }

  /** Uniform floating-point number in `[0, 1)` with full 53-bit precision. */
  nextFloat(): number {
    return Number(this.nextU64() >> 11n) / FLOAT53_SCALE;
  }

  /** Uniform integer in `0 ..< bound` (returns `0` when `bound <= 0`). */
  int(bound: number): number {
    const b = Math.trunc(bound);
    if (b <= 0) return 0;
    return Number(this.nextU64() % BigInt(b));
  }

  /** Uniform integer in `min ..= maxInclusive`. */
  range(min: number, maxInclusive: number): number {
    const lo = Math.trunc(min);
    const hi = Math.trunc(maxInclusive);
    if (hi <= lo) return lo;
    return lo + this.int(hi - lo + 1);
  }

  /** Returns `true` with probability `pct / 100`. */
  chance(pct: number): boolean {
    if (pct <= 0) return false;
    if (pct >= 100) return true;
    return this.int(100) < pct;
  }

  /** Uniform 50/50 boolean. */
  bool(): boolean {
    return (this.nextU64() & 1n) === 1n;
  }

  /** Pick a uniformly random element from `items`, or `undefined` if empty. */
  pick<T>(items: readonly T[]): T | undefined {
    if (items.length === 0) return undefined;
    return items[this.int(items.length)];
  }

  /** In-place Fisher-Yates shuffle; returns the same array reference. */
  shuffle<T>(items: T[]): T[] {
    for (let i = items.length - 1; i > 0; i--) {
      const j = this.int(i + 1);
      const tmp = items[i]!;
      items[i] = items[j]!;
      items[j] = tmp;
    }
    return items;
  }
}

// ---------------------------------------------------------------------------
// JSONL Trace Emitter
// ---------------------------------------------------------------------------

/**
 * Clean Spock JSONL trace emitter for `spock test` (`mode = dst`).
 *
 * Writes one JSON object per line via `console.log` by default (`spock-dst-wasm`
 * automatically strips SpiderMonkey's `"Log: "` prefix on JSONL lines).
 */
export class DstEmitter {
  readonly #write: (line: string) => void;
  #count = 0;

  constructor(write: (line: string) => void = (line) => console.log(line)) {
    this.#write = write;
  }

  /** Number of trace lines emitted so far. */
  get count(): number {
    return this.#count;
  }

  /** Emit the initial state line (`{"state": ...}`). */
  init(state: TraceState): void {
    this.#write(stringifyJson({ state }));
    this.#count += 1;
  }

  /** Emit a transition with arguments (`{"action": ..., "args": [...], "state": ...}`). */
  step(action: string, args: readonly unknown[], state: TraceState): void {
    this.#write(stringifyJson({ action, args, state }));
    this.#count += 1;
  }

  /** Emit a zero-argument transition (`{"action": ..., "args": [], "state": ...}`). */
  step0(action: string, state: TraceState): void {
    this.step(action, [], state);
  }
}

// ---------------------------------------------------------------------------
// Programmable Spy
// ---------------------------------------------------------------------------

/** One programmed behavior step for {@link createSpy}. */
export type SpyBehavior<A extends readonly unknown[], R> =
  | Readonly<{ kind: "callThrough" }>
  | Readonly<{ kind: "returnValue"; value: R }>
  | Readonly<{ kind: "throwError"; error: unknown }>
  | Readonly<{ kind: "fake"; fn: (...args: A) => R }>;

/** Recorded call entry captured by {@link DstSpy}. */
export type SpyCall<A extends readonly unknown[], R> = Readonly<{
  args: A;
  ok: boolean;
  returned?: R;
  threw?: unknown;
}>;

/** Helper constructors for {@link SpyBehavior} entries passed to `spy.sequence(...)`. */
export const Spy = {
  callThrough<A extends readonly unknown[], R>(): SpyBehavior<A, R> {
    return { kind: "callThrough" };
  },
  returnValue<A extends readonly unknown[], R>(value: R): SpyBehavior<A, R> {
    return { kind: "returnValue", value };
  },
  throwError<A extends readonly unknown[], R>(error: unknown): SpyBehavior<A, R> {
    return { kind: "throwError", error };
  },
  fake<A extends readonly unknown[], R>(fn: (...args: A) => R): SpyBehavior<A, R> {
    return { kind: "fake", fn };
  },
} as const;

/** Callable programmable spy for deterministic fault/return injection and call recording. */
export interface DstSpy<A extends readonly unknown[], R> {
  (...args: A): R;
  /** Bound callable function reference (handy when passing as a callback). */
  readonly fn: (...args: A) => R;
  /** Ordered list of all recorded invocations. */
  readonly calls: readonly SpyCall<A, R>[];
  /** Total number of invocations recorded so far. */
  readonly callCount: number;
  /** Set default behavior to invoke the wrapped implementation. */
  callThrough(): DstSpy<A, R>;
  /** Set default behavior to return `value`. */
  returnValue(value: R): DstSpy<A, R>;
  /** Set default behavior to throw `error`. */
  throwError(error: unknown): DstSpy<A, R>;
  /** Enqueue a FIFO sequence of one-shot behaviors before falling back to the default behavior. */
  sequence(behaviors: readonly SpyBehavior<A, R>[]): DstSpy<A, R>;
  /** Clear recorded calls, clear queued sequence, and reset default behavior to `callThrough`. */
  reset(): void;
}

/**
 * Create a programmable spy wrapping an optional real implementation.
 *
 * Supports `callThrough()`, `returnValue(v)`, `throwError(err)`, `sequence([...])`,
 * and inspecting `calls` / `callCount`.
 */
export function createSpy<A extends readonly unknown[] = unknown[], R = unknown>(
  impl?: (...args: A) => R,
): DstSpy<A, R> {
  const recorded: SpyCall<A, R>[] = [];
  const queue: SpyBehavior<A, R>[] = [];
  let fallback: SpyBehavior<A, R> = { kind: "callThrough" };

  const invoke = (...args: A): R => {
    const behavior = queue.length > 0 ? queue.shift()! : fallback;
    try {
      let result: R;
      switch (behavior.kind) {
        case "returnValue":
          result = behavior.value;
          break;
        case "throwError":
          throw behavior.error;
        case "fake":
          result = behavior.fn(...args);
          break;
        case "callThrough":
          result = (impl ? impl(...args) : undefined) as R;
          break;
      }
      recorded.push({ args, ok: true, returned: result });
      return result;
    } catch (error) {
      recorded.push({ args, ok: false, threw: error });
      throw error;
    }
  };

  const spy = invoke as DstSpy<A, R>;

  Object.defineProperties(spy, {
    fn: {
      enumerable: true,
      get: () => invoke,
    },
    calls: {
      enumerable: true,
      get: () => recorded,
    },
    callCount: {
      enumerable: true,
      get: () => recorded.length,
    },
    callThrough: {
      enumerable: true,
      value: () => {
        fallback = { kind: "callThrough" };
        return spy;
      },
    },
    returnValue: {
      enumerable: true,
      value: (value: R) => {
        fallback = { kind: "returnValue", value };
        return spy;
      },
    },
    throwError: {
      enumerable: true,
      value: (error: unknown) => {
        fallback = { kind: "throwError", error };
        return spy;
      },
    },
    sequence: {
      enumerable: true,
      value: (behaviors: readonly SpyBehavior<A, R>[]) => {
        queue.push(...behaviors);
        return spy;
      },
    },
    reset: {
      enumerable: true,
      value: () => {
        recorded.length = 0;
        queue.length = 0;
        fallback = { kind: "callThrough" };
      },
    },
  });

  return spy;
}

// ---------------------------------------------------------------------------
// Deterministic Async Microtask Race Barrier
// ---------------------------------------------------------------------------

/** Options for {@link DstBarrier.release}. */
export type BarrierReleaseOptions = Readonly<{
  /** Maximum number of waiting tasks to wake (defaults to all waiting tasks). */
  count?: number | undefined;
  /** If no task is waiting yet, store a permit so the next `wait(name)` proceeds immediately. */
  sticky?: boolean | undefined;
}>;

/** Deterministic async microtask coordination barrier for reproducing interleaving races. */
export interface DstBarrier {
  /** Park the current async task at `name` until `release(name)` is called. */
  wait(name: string): Promise<void>;
  /** Release waiting tasks parked at `name` in FIFO order; returns the number of tasks woken. */
  release(name: string, options?: BarrierReleaseOptions): number;
  /** Release all currently parked tasks across every barrier name; returns total woken. */
  releaseAll(): number;
  /** Number of tasks currently parked at `name`, or total across all names when omitted. */
  waiting(name?: string): number;
  /** Sorted list of barrier names that currently have parked tasks. */
  pendingNames(): string[];
  /** Clear all waiting queues and sticky permits. */
  reset(): void;
}

/**
 * Create a deterministic async microtask race barrier (`wait(name)` / `release(name)`).
 *
 * Lets a DST driver pause concurrent async operations at named yield points and release
 * them in a PRNG-chosen order to deterministically explore every interleaving.
 */
export function createBarrier(): DstBarrier {
  const queues = new Map<string, Array<() => void>>();
  const permits = new Map<string, number>();

  return {
    wait(name: string): Promise<void> {
      const avail = permits.get(name) ?? 0;
      if (avail > 0) {
        if (avail === 1) {
          permits.delete(name);
        } else {
          permits.set(name, avail - 1);
        }
        return Promise.resolve();
      }
      return new Promise<void>((resolve) => {
        let q = queues.get(name);
        if (!q) {
          q = [];
          queues.set(name, q);
        }
        q.push(resolve);
      });
    },

    release(name: string, options: BarrierReleaseOptions = {}): number {
      const q = queues.get(name);
      const maxCount = options.count === undefined ? Number.POSITIVE_INFINITY : Math.max(0, options.count);
      if (!q || q.length === 0) {
        if (options.sticky) {
          const add = options.count === undefined ? 1 : Math.max(0, options.count);
          if (add > 0) {
            permits.set(name, (permits.get(name) ?? 0) + add);
          }
        }
        return 0;
      }
      const take = Math.min(q.length, maxCount);
      const batch = q.splice(0, take);
      if (q.length === 0) {
        queues.delete(name);
      }
      for (const resolve of batch) {
        resolve();
      }
      return batch.length;
    },

    releaseAll(): number {
      let total = 0;
      for (const name of [...queues.keys()]) {
        total += this.release(name);
      }
      return total;
    },

    waiting(name?: string): number {
      if (name !== undefined) {
        return queues.get(name)?.length ?? 0;
      }
      let total = 0;
      for (const q of queues.values()) {
        total += q.length;
      }
      return total;
    },

    pendingNames(): string[] {
      return [...queues.keys()].sort();
    },

    reset(): void {
      queues.clear();
      permits.clear();
    },
  };
}

/** Yield a fixed number of microtask turns so concurrent async tasks advance to their barriers. */
export async function flushMicrotasks(turns = 4): Promise<void> {
  for (let i = 0; i < turns; i++) {
    await Promise.resolve();
  }
}

// ---------------------------------------------------------------------------
// Universal Entrypoint Helper (`runDst`)
// ---------------------------------------------------------------------------

/** Context passed to a {@link runDst} simulation callback. */
export type DstContext = Readonly<{
  ctl: DstCtl;
  rng: DstRng;
  emit: DstEmitter;
  seed: number;
  steps: number;
  faults: Readonly<Record<string, unknown>>;
}>;

/** Options for {@link runDst}. */
export type RunDstOptions = Readonly<{
  ctl?: DstCtlOptions | undefined;
  defaultSteps?: number | undefined;
  write?: ((line: string) => void) | undefined;
}>;

type FetchEventLike = {
  respondWith(response: Response | Promise<Response>): void;
};

function readHostEnv(): { seed?: number; steps?: number; faults?: Record<string, unknown> } {
  const proc = (globalThis as Record<string, unknown>)["process"] as
    | { env?: Record<string, string | undefined>; versions?: Record<string, unknown> }
    | undefined;
  const env = proc?.env;
  if (!env) return {};
  const out: { seed?: number; steps?: number; faults?: Record<string, unknown> } = {};
  if (env["SPOCK_SEED"] !== undefined) {
    const n = Number(env["SPOCK_SEED"]);
    if (Number.isFinite(n)) out.seed = Math.trunc(n);
  }
  if (env["SPOCK_STEPS"] !== undefined) {
    const n = Number(env["SPOCK_STEPS"]);
    if (Number.isFinite(n)) out.steps = Math.trunc(n);
  }
  if (env["SPOCK_FAULTS"] !== undefined) {
    try {
      const parsed = JSON.parse(env["SPOCK_FAULTS"]) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        out.faults = parsed as Record<string, unknown>;
      }
    } catch {
      // Ignore malformed SPOCK_FAULTS env value.
    }
  }
  return out;
}

/**
 * Run a deterministic simulation harness across BOTH SpiderMonkey WASI P2 (`starling.wasm`)
 * and Node/Bun runtimes with zero boilerplate.
 *
 * Inside SpiderMonkey WASI P2, registers a `fetch` event listener so `spock-dst-wasm` drives
 * the full async event loop (`fetch`, `setTimeout`, `performance.now`, `Date.now`) and reads
 * `seed`, `steps`, and `faults` from `ctl.ping()`.
 */
export function runDst(
  handler: (ctx: DstContext) => void | Promise<void>,
  options: RunDstOptions = {},
): void {
  const defaultSteps = options.defaultSteps ?? 30;
  const execute = async (): Promise<void> => {
    const ctl = new DstCtl(options.ctl);
    const env = readHostEnv();
    let seed = env.seed ?? 0;
    let steps = env.steps ?? defaultSteps;
    let faults: Record<string, unknown> = env.faults ?? {};

    try {
      const pong = await ctl.ping();
      if (typeof pong.seed === "number") seed = pong.seed;
      if (typeof pong.steps === "number") steps = pong.steps;
      if (pong.faults && typeof pong.faults === "object") {
        faults = { ...pong.faults };
      }
    } catch {
      // Running outside spock-dst-wasm (e.g. direct Node/Vitest invocation).
    }

    const rng = new DstRng(seed);
    const emit = new DstEmitter(options.write);
    await handler({ ctl, rng, emit, seed, steps, faults });
  };

  const g = globalThis as Record<string, unknown>;
  const isNodeLike = Boolean(
    (g["process"] as { versions?: Record<string, unknown> } | undefined)?.versions?.["node"],
  );
  const addListener = g["addEventListener"];

  if (!isNodeLike && typeof addListener === "function" && typeof Response === "function") {
    (addListener as (type: string, fn: (ev: FetchEventLike) => void) => void)(
      "fetch",
      (event: FetchEventLike) => {
        event.respondWith(
          execute().then(() => new Response("ok", { status: 200 })),
        );
      },
    );
  } else {
    execute().catch((err) => {
      console.error(err);
      const proc = g["process"] as { exitCode?: number } | undefined;
      if (proc) proc.exitCode = 1;
    });
  }
}
