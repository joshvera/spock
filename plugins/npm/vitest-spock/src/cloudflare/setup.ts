import { env as cloudflareEnv } from "cloudflare:test";
import { registerSpockMatchers, registerSpockTransport } from "../matcher.js";
import type {
  ConformOptions,
  SpockSession,
  SpockTransport,
  TraceCheckRequest,
  TraceLine,
  TraceReport,
} from "../types.js";
import { DEFAULT_SPOCK_BINDING, type SpockServiceFetcher } from "./emitter.js";

export type CloudflareSetupOptions = Readonly<{
  /** Binding name configured in `spockServiceBinding(...)`. Defaults to `"SPOCK_TRACE"`. */
  binding?: string | undefined;
}>;

function resolveFetcher(binding: string): SpockServiceFetcher {
  const record = cloudflareEnv as unknown as Record<string, unknown>;
  const candidate = record[binding];
  if (
    typeof candidate === "object" &&
    candidate !== null &&
    "fetch" in candidate &&
    typeof (candidate as { fetch?: unknown }).fetch === "function"
  ) {
    return candidate as SpockServiceFetcher;
  }
  throw new Error(
    `vitest-spock/cloudflare: service binding "${binding}" was not found on cloudflare:test env. ` +
      `Add \`serviceBindings: { ...spockServiceBinding({ rootDir }) }\` to cloudflareTest({ miniflare: ... }).`,
  );
}

async function postJson<T>(
  binding: string,
  path: string,
  payload: Readonly<Record<string, unknown>>,
): Promise<T> {
  const fetcher = resolveFetcher(binding);
  const response = await fetcher.fetch(`https://spock.internal${path}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`vitest-spock bridge ${path} failed (${response.status}): ${text}`);
  }
  return JSON.parse(text) as T;
}

/** Create a workerd `SpockTransport` backed by `env[binding]` (`spockServiceBinding`). */
export function createCloudflareTransport(
  options?: CloudflareSetupOptions | undefined,
): SpockTransport {
  const binding = options?.binding ?? DEFAULT_SPOCK_BINDING;
  return {
    name: `cloudflare:${binding}`,
    checkTrace(request: TraceCheckRequest): Promise<TraceReport> {
      return postJson<TraceReport>(binding, "/trace", {
        spec: request.spec,
        model: request.model,
        ndjson: request.ndjson,
        timeoutMs: request.timeoutMs,
        onMissingBinary: request.onMissingBinary,
      });
    },
    checkSession(
      session: string,
      spec: string,
      opts?: ConformOptions | undefined,
    ): Promise<TraceReport> {
      return postJson<TraceReport>(binding, "/session/check", {
        session,
        spec,
        model: opts?.model,
        clear: opts?.clear,
        timeoutMs: opts?.timeoutMs,
        onMissingBinary: opts?.onMissingBinary,
      });
    },
  };
}

/**
 * Start (or clear) a host-collected live trace session for events emitted from Workers and
 * Durable Objects via `emitSpock(this.env, name, ...)` or `createTraceSink(this.env, name)`.
 *
 * The returned `SpockSession` can be passed directly to `expect(session).toConformTo(...)`.
 */
export async function startSpockSession(
  name: string,
  options?: CloudflareSetupOptions | undefined,
): Promise<SpockSession> {
  const binding = options?.binding ?? DEFAULT_SPOCK_BINDING;
  await postJson(binding, "/session/start", { session: name });
  return {
    __spockSession: true,
    name,
    async lines(opts) {
      const res = await postJson<{ lines: TraceLine[] }>(binding, "/session/read", {
        session: name,
        clear: opts?.clear,
      });
      return res.lines;
    },
    async clear() {
      await postJson(binding, "/session/start", { session: name });
    },
    check(spec, opts) {
      return postJson<TraceReport>(binding, "/session/check", {
        session: name,
        spec,
        model: opts?.model,
        clear: opts?.clear,
        timeoutMs: opts?.timeoutMs,
        onMissingBinary: opts?.onMissingBinary,
      });
    },
  };
}

/**
 * Register the Cloudflare `SPOCK_TRACE` transport and Vitest's `toConformTo` matcher.
 * Called automatically when importing `"vitest-spock/cloudflare/setup"` in `setupFiles`.
 */
export function setupCloudflareSpock(options?: CloudflareSetupOptions | undefined): void {
  registerSpockTransport(createCloudflareTransport(options));
  registerSpockMatchers();
}

setupCloudflareSpock();
