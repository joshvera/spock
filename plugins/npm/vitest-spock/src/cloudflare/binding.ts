import type { IncomingMessage, ServerResponse } from "node:http";
import { findSpockBinary } from "../node/binary.js";
import { runSpockTrace, type NodeRunnerOptions } from "../node/runner.js";
import { toNdjson } from "../trace.js";
import type { MissingBinaryPolicy, TraceLine } from "../types.js";
import { DEFAULT_SPOCK_BINDING } from "./emitter.js";

/** Minimal structural Request shape accepted by `createSpockHandler`. */
export interface ServiceBindingRequest {
  readonly url: string;
  readonly method: string;
  text(): Promise<string>;
}

/** Node HTTP handler accepted by Miniflare's `serviceBindings: { NAME: { node } }`. */
export type SpockNodeServiceBinding = Readonly<{
  node: (req: IncomingMessage, res: ServerResponse) => Promise<void>;
}>;

/** Options for `spockServiceBinding(...)` in `vitest.config.ts`. */
export type CloudflareSpockOptions = NodeRunnerOptions &
  Readonly<{
    /** Binding name exposed on `env` in Workers and tests. Defaults to `"SPOCK_TRACE"`. */
    binding?: string | undefined;
  }>;

type TraceBody = Readonly<{
  spec?: unknown;
  model?: unknown;
  root?: unknown;
  maxStates?: unknown;
  ndjson?: unknown;
  lines?: unknown;
  timeoutMs?: unknown;
  daemon?: unknown;
  socket?: unknown;
  onMissingBinary?: unknown;
}>;

type SessionBody = Readonly<{
  session?: unknown;
  line?: unknown;
  clear?: unknown;
  spec?: unknown;
  model?: unknown;
  root?: unknown;
  maxStates?: unknown;
  timeoutMs?: unknown;
  daemon?: unknown;
  socket?: unknown;
  onMissingBinary?: unknown;
}>;

type DispatchResult = Readonly<{
  status: number;
  body: unknown;
}>;

function asMissingPolicy(value: unknown): MissingBinaryPolicy | undefined {
  return value === "fail" || value === "skip" ? value : undefined;
}

function asOptionalString(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function asOptionalNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function asOptionalBoolean(value: unknown): boolean | undefined {
  return typeof value === "boolean" ? value : undefined;
}

function parseJsonBody<T>(raw: string): T | null {
  try {
    if (raw.trim().length === 0) return {} as T;
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

function createDispatcher(
  options?: CloudflareSpockOptions | undefined,
): (method: string, pathname: string, rawBody: string) => Promise<DispatchResult> {
  const sessions = new Map<string, TraceLine[]>();

  return async (method: string, pathname: string, rawBody: string): Promise<DispatchResult> => {
    if (method === "GET" && pathname === "/health") {
      const binary = findSpockBinary({ spockBin: options?.spockBin, rootDir: options?.rootDir });
      return { status: 200, body: { ok: true, binary } };
    }

    if (method === "POST" && pathname === "/trace") {
      const body = parseJsonBody<TraceBody>(rawBody);
      if (body === null || typeof body.spec !== "string") {
        return { status: 400, body: { error: "Expected JSON body with string `spec`" } };
      }
      const ndjson =
        typeof body.ndjson === "string"
          ? body.ndjson
          : Array.isArray(body.lines)
            ? toNdjson(body.lines as readonly TraceLine[])
            : "";
      const report = await runSpockTrace(
        {
          spec: body.spec,
          model: asOptionalString(body.model),
          root: asOptionalString(body.root),
          maxStates: asOptionalNumber(body.maxStates),
          ndjson,
          timeoutMs: asOptionalNumber(body.timeoutMs),
          daemon: asOptionalBoolean(body.daemon),
          socket: asOptionalString(body.socket),
          onMissingBinary: asMissingPolicy(body.onMissingBinary),
        },
        options,
      );
      return { status: 200, body: report };
    }

    if (method === "POST" && pathname === "/session/start") {
      const body = parseJsonBody<SessionBody>(rawBody);
      if (body === null || typeof body.session !== "string" || body.session.length === 0) {
        return { status: 400, body: { error: "Expected JSON body with non-empty `session`" } };
      }
      sessions.set(body.session, []);
      return { status: 200, body: { ok: true, session: body.session } };
    }

    if (method === "POST" && pathname === "/emit") {
      const body = parseJsonBody<SessionBody>(rawBody);
      if (
        body === null ||
        typeof body.session !== "string" ||
        body.session.length === 0 ||
        typeof body.line !== "object" ||
        body.line === null
      ) {
        return { status: 400, body: { error: "Expected JSON body with `session` and `line`" } };
      }
      let bucket = sessions.get(body.session);
      if (bucket === undefined) {
        bucket = [];
        sessions.set(body.session, bucket);
      }
      bucket.push(body.line as TraceLine);
      return { status: 200, body: { ok: true, length: bucket.length } };
    }

    if (method === "POST" && pathname === "/session/read") {
      const body = parseJsonBody<SessionBody>(rawBody);
      if (body === null || typeof body.session !== "string" || body.session.length === 0) {
        return { status: 400, body: { error: "Expected JSON body with non-empty `session`" } };
      }
      const lines = [...(sessions.get(body.session) ?? [])];
      if (body.clear === true) {
        sessions.set(body.session, []);
      }
      return { status: 200, body: { lines } };
    }

    if (method === "POST" && pathname === "/session/check") {
      const body = parseJsonBody<SessionBody>(rawBody);
      if (
        body === null ||
        typeof body.session !== "string" ||
        body.session.length === 0 ||
        typeof body.spec !== "string"
      ) {
        return { status: 400, body: { error: "Expected JSON body with `session` and `spec`" } };
      }
      const lines = [...(sessions.get(body.session) ?? [])];
      if (body.clear === true) {
        sessions.set(body.session, []);
      }
      const report = await runSpockTrace(
        {
          spec: body.spec,
          model: asOptionalString(body.model),
          root: asOptionalString(body.root),
          maxStates: asOptionalNumber(body.maxStates),
          ndjson: toNdjson(lines),
          timeoutMs: asOptionalNumber(body.timeoutMs),
          daemon: asOptionalBoolean(body.daemon),
          socket: asOptionalString(body.socket),
          onMissingBinary: asMissingPolicy(body.onMissingBinary),
        },
        options,
      );
      return { status: 200, body: report };
    }

    return { status: 404, body: { error: `Not found: ${method} ${pathname}` } };
  };
}

function readStream(req: IncomingMessage): Promise<string> {
  return new Promise((resolvePromise, reject) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer | string) => {
      chunks.push(typeof chunk === "string" ? Buffer.from(chunk, "utf8") : chunk);
    });
    req.on("end", () => resolvePromise(Buffer.concat(chunks).toString("utf8")));
    req.on("error", reject);
  });
}

/**
 * Create a Fetch-style `(request) => Promise<Response>` handler for custom harnesses.
 *
 * Uses `new Response(...)` explicitly rather than `Response.json(...)` for cross-realm
 * compatibility.
 */
export function createSpockHandler(
  options?: CloudflareSpockOptions | undefined,
): (request: ServiceBindingRequest) => Promise<Response> {
  const dispatch = createDispatcher(options);
  return async (request: ServiceBindingRequest): Promise<Response> => {
    const pathname = new URL(request.url).pathname;
    const rawBody = await request.text();
    const { status, body } = await dispatch(request.method, pathname, rawBody);
    return new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    });
  };
}

/**
 * Create a Miniflare `serviceBindings` entry that bridges Cloudflare Workers / Durable Object
 * tests (`@cloudflare/vitest-plugin`) to the host-side `spock trace` binary — with zero TCP
 * ports, standard `node:http` types (no undici/DOM `Response` mismatch), and full
 * `fetchMock` / `isolatedStorage` compatibility.
 *
 * @example
 * ```ts
 * cloudflareTest({
 *   main: "./tests/worker.ts",
 *   miniflare: {
 *     serviceBindings: {
 *       ...spockServiceBinding({ rootDir: resolve(import.meta.dirname, "../..") }),
 *     },
 *   },
 * });
 * ```
 */
export function spockServiceBinding(
  options?: CloudflareSpockOptions | undefined,
): Record<string, SpockNodeServiceBinding> {
  const bindingName = options?.binding ?? DEFAULT_SPOCK_BINDING;
  const dispatch = createDispatcher(options);

  const node = async (req: IncomingMessage, res: ServerResponse): Promise<void> => {
    const method = req.method ?? "GET";
    const pathname = new URL(req.url ?? "/", "https://spock.internal").pathname;
    const rawBody = await readStream(req);
    const { status, body } = await dispatch(method, pathname, rawBody);
    const payload = JSON.stringify(body);
    res.writeHead(status, {
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(payload, "utf8")),
    });
    res.end(payload);
  };

  return { [bindingName]: { node } };
}

export { DEFAULT_SPOCK_BINDING };
