import {
  defaultRecordMapper,
  fromWorkersTail,
  type LogRecord,
  type RecordMapper,
  type WorkersTailItem,
} from "../adapters.js";
import { validateTraceLine } from "../trace.js";
import type { TraceArgs, TraceLine, TraceState } from "../types.js";

/** Default Cloudflare service binding name used by `vitest-spock/cloudflare`. */
export const DEFAULT_SPOCK_BINDING = "SPOCK_TRACE";

/** Minimal Fetcher interface satisfied by Cloudflare service bindings (`env.SPOCK_TRACE`). */
export interface SpockServiceFetcher {
  fetch(input: string, init?: { method?: string; headers?: Record<string, string>; body?: string }): Promise<{
    ok: boolean;
    status: number;
    text(): Promise<string>;
  }>;
}

function getFetcher(
  env: Readonly<Record<string, unknown>> | undefined,
  binding: string,
): SpockServiceFetcher | undefined {
  if (env === undefined) return undefined;
  const candidate = env[binding];
  if (
    typeof candidate === "object" &&
    candidate !== null &&
    "fetch" in candidate &&
    typeof (candidate as { fetch?: unknown }).fetch === "function"
  ) {
    return candidate as SpockServiceFetcher;
  }
  return undefined;
}

/**
 * Emit a single `TraceLine` from inside a Cloudflare Worker or Durable Object to the test host.
 *
 * In production (when `env.SPOCK_TRACE` is unbound), this is an immediate no-op with zero
 * network or serialization cost.
 */
export async function emitSpock(
  env: Readonly<Record<string, unknown>> | undefined,
  session: string,
  line: TraceLine,
  binding: string = DEFAULT_SPOCK_BINDING,
): Promise<void> {
  const fetcher = getFetcher(env, binding);
  if (fetcher === undefined) return;
  validateTraceLine(line);
  await fetcher.fetch("https://spock.internal/emit", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ session, line }),
  });
}

/** Zero-cost-in-production trace emitter bound to a Cloudflare Worker / Durable Object `env`. */
export interface TraceSink {
  /** `true` when the `SPOCK_TRACE` test binding is present on `env`; `false` in production. */
  readonly enabled: boolean;
  init(state: TraceState): Promise<void>;
  step(
    action: string,
    argsOrState?: TraceArgs | TraceState | undefined,
    state?: TraceState | undefined,
  ): Promise<void>;
  saw(state: TraceState): Promise<void>;
  emit(line: TraceLine): Promise<void>;
}

const NOOP_SINK: TraceSink = {
  enabled: false,
  async init() {},
  async step() {},
  async saw() {},
  async emit() {},
};

/**
 * Create a trace sink for a Cloudflare Worker or Durable Object.
 *
 * Returns a shared frozen no-op sink when `env[binding]` is absent (production), so
 * instrumenting DO methods or alarms has zero runtime overhead in deployed Workers.
 */
export function createTraceSink(
  env: Readonly<Record<string, unknown>> | undefined,
  session: string,
  binding: string = DEFAULT_SPOCK_BINDING,
): TraceSink {
  const fetcher = getFetcher(env, binding);
  if (fetcher === undefined) return NOOP_SINK;

  const send = async (line: TraceLine): Promise<void> => {
    validateTraceLine(line);
    await fetcher.fetch("https://spock.internal/emit", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ session, line }),
    });
  };

  return {
    enabled: true,
    init(state) {
      return send({ state });
    },
    step(action, argsOrState, state) {
      if (argsOrState === undefined) {
        return send(state === undefined ? { action } : { action, state });
      }
      if (Array.isArray(argsOrState)) {
        return send(
          state === undefined
            ? { action, args: argsOrState }
            : { action, args: argsOrState, state },
        );
      }
      return send({ action, state: argsOrState as TraceState });
    },
    saw(state) {
      return send({ state });
    },
    emit(line) {
      return send(line);
    },
  };
}

/** Options for [`forwardWorkersTail`] and [`createSpockTailHandler`]. */
export type SpockTailHandlerOptions = Readonly<{
  /** Host trace session name (`startSpockSession(session)`). Defaults to `"default"`. */
  session?: string | undefined;
  /** Service binding name (`spockServiceBinding(...)`). Defaults to `"SPOCK_TRACE"`. */
  binding?: string | undefined;
  /** Custom mapper from structured log records to `TraceLine`s. Defaults to `defaultRecordMapper`. */
  mapper?: RecordMapper<LogRecord> | undefined;
}>;

/**
 * Extract structured trace lines from Cloudflare Workers `TailItem[]` logs and forward them
 * to the host `SPOCK_TRACE` session. No-op in production when `env[binding]` is absent.
 */
export async function forwardWorkersTail(
  events: readonly WorkersTailItem[],
  env: Readonly<Record<string, unknown>> | undefined,
  options?: SpockTailHandlerOptions | undefined,
): Promise<number> {
  const binding = options?.binding ?? DEFAULT_SPOCK_BINDING;
  const fetcher = getFetcher(env, binding);
  if (fetcher === undefined) return 0;

  const session = options?.session ?? "default";
  const lines = fromWorkersTail(events, options?.mapper ?? defaultRecordMapper).lines();
  for (const line of lines) {
    await emitSpock(env, session, line, binding);
  }
  return lines.length;
}

/**
 * One-line Cloudflare Tail Worker module (`export default createSpockTailHandler(...)`) that
 * automatically streams existing `console.log({ ... })` Workers Logs from any auxiliary
 * Worker or Durable Object into a `vitest-spock` host session with zero manual instrumentation.
 */
export function createSpockTailHandler(
  options?: SpockTailHandlerOptions | undefined,
): {
  tail(events: readonly WorkersTailItem[], env?: Readonly<Record<string, unknown>>): Promise<void>;
} {
  return {
    async tail(
      events: readonly WorkersTailItem[],
      env?: Readonly<Record<string, unknown>>,
    ): Promise<void> {
      await forwardWorkersTail(events, env, options);
    },
  };
}
