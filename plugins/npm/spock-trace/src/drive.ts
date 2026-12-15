import { createInterface } from "node:readline";
import { stringifyJson } from "./trace.js";
import type { TraceState } from "./types.js";

/** Context passed to `DriveSpec.reset` when Spock starts a new run or shrink trial. */
export type DriveResetContext = Readonly<{
  run: number;
  seed: number;
  faults: Readonly<Record<string, number>>;
}>;

/** Action handler invoked for `{"op":"step","action":...,"args":...}`. */
export type DriveActionHandler<S extends TraceState = TraceState> = (
  ...args: any[]
) => S | Promise<S>;

/** Specification of a `spock test` (`mode = drive`) / `spock trace drive` driver. */
export type DriveSpec<S extends TraceState = TraceState> = Readonly<{
  /** Reset the system under test and return its initial state snapshot. */
  reset(ctx: DriveResetContext): S | Promise<S>;
  /**
   * Action handlers keyed by short action name (e.g. `"reserve"`) or qualified
   * spec action name (e.g. `"State::reserve"`). Qualified names automatically
   * fall back to their short suffix after `"::"`.
   */
  actions?: Readonly<Record<string, DriveActionHandler<S>>> | undefined;
  /** Optional fallback handler invoked when `action` is not present in `actions`. */
  step?(action: string, args: readonly unknown[]): S | Promise<S>;
  /** Optional cleanup hook invoked when Spock sends `{"op":"quit"}`. */
  onQuit?(): void | Promise<void>;
}>;

/** Options for {@link runDrive}. */
export type RunDriveOptions = Readonly<{
  /** Readable stream of incoming JSON lines. Defaults to `process.stdin`. */
  input?: NodeJS.ReadableStream | undefined;
  /** Writable stream for outgoing JSON lines. Defaults to `process.stdout`. */
  output?: NodeJS.WritableStream | undefined;
  /**
   * Call `process.exit(0)` after handling `{"op":"quit"}`.
   * Defaults to `true` when `input` is `process.stdin`, and `false` for custom streams.
   */
  exitOnQuit?: boolean | undefined;
  /** Optional observer for incoming/outgoing protocol messages (useful for debugging). */
  onMessage?: ((direction: "in" | "out", payload: unknown) => void) | undefined;
}>;

/** Result of dispatching one raw JSON protocol line. */
export type DriveDispatchResult = Readonly<{
  /** Outgoing JSON payload (absent on `{"op":"quit"}` or blank lines). */
  response?: Readonly<{ state: TraceState }> | Readonly<{ error: string }> | undefined;
  /** `true` when Spock sent `{"op":"quit"}`. */
  quit: boolean;
}>;

/** Strip any leading `Type::` qualifier from a spec action name (`"State::reserve"` -> `"reserve"`). */
export function stripActionQualifier(action: string): string {
  const idx = action.lastIndexOf("::");
  return idx >= 0 ? action.slice(idx + 2) : action;
}

function asFaultsMap(raw: unknown): Record<string, number> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return {};
  const out: Record<string, number> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof v === "number" && Number.isFinite(v)) {
      out[k] = v;
    }
  }
  return out;
}

function isStateObject(value: unknown): value is TraceState {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Create a pure JSON-line dispatcher for Spock's `mode = drive` stdio protocol:
 * - `{"op":"reset","run":0,"seed":0,"faults":{}}` -> `{"state":{...}}`
 * - `{"op":"step","action":"State::foo","args":[...]}` -> `{"state":{...}}`
 * - `{"op":"quit"}` -> `{ quit: true }`
 */
export function createDriveDispatcher<S extends TraceState = TraceState>(
  spec: DriveSpec<S>,
): (rawLine: string) => Promise<DriveDispatchResult> {
  return async (rawLine: string): Promise<DriveDispatchResult> => {
    const trimmed = rawLine.trim();
    if (trimmed.length === 0) {
      return { quit: false };
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return { response: { error: `invalid JSON: ${msg}` }, quit: false };
    }

    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return { response: { error: "expected JSON object message" }, quit: false };
    }

    const msg = parsed as Record<string, unknown>;
    const op = msg["op"];

    try {
      if (op === "reset") {
        const run = typeof msg["run"] === "number" ? msg["run"] : 0;
        const seed = typeof msg["seed"] === "number" ? msg["seed"] : 0;
        const faults = asFaultsMap(msg["faults"]);
        const state = await spec.reset({ run, seed, faults });
        if (!isStateObject(state)) {
          return { response: { error: "drive reset() must return a state object" }, quit: false };
        }
        return { response: { state }, quit: false };
      }

      if (op === "step") {
        const rawAction = msg["action"];
        if (typeof rawAction !== "string" || rawAction.length === 0) {
          return { response: { error: "step message requires non-empty string `action`" }, quit: false };
        }
        const args = Array.isArray(msg["args"]) ? (msg["args"] as readonly unknown[]) : [];
        const shortName = stripActionQualifier(rawAction);
        const handler = spec.actions?.[rawAction] ?? spec.actions?.[shortName];

        let state: TraceState;
        if (handler !== undefined) {
          state = await handler(...args);
        } else if (spec.step !== undefined) {
          state = await spec.step(shortName, args);
        } else {
          return { response: { error: `unknown action: ${rawAction}` }, quit: false };
        }

        if (!isStateObject(state)) {
          return {
            response: { error: `drive action "${rawAction}" must return a state object` },
            quit: false,
          };
        }
        return { response: { state }, quit: false };
      }

      if (op === "quit") {
        await spec.onQuit?.();
        return { quit: true };
      }

      return { response: { error: `unknown op: ${String(op)}` }, quit: false };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return { response: { error: message }, quit: false };
    }
  };
}

function writeLine(output: NodeJS.WritableStream, line: string): Promise<void> {
  return new Promise((resolve, reject) => {
    output.write(line, (err) => {
      if (err) reject(err);
      else resolve();
    });
  });
}

/**
 * Run Spock's `mode = drive` line-delimited JSON stdio loop sequentially.
 *
 * Designed for `spock test` (`mode = drive`) and `spock trace drive` drivers in Node or Bun.
 */
export async function runDrive<S extends TraceState = TraceState>(
  spec: DriveSpec<S>,
  options?: RunDriveOptions | undefined,
): Promise<void> {
  const input = options?.input ?? process.stdin;
  const output = options?.output ?? process.stdout;
  const exitOnQuit = options?.exitOnQuit ?? input === process.stdin;
  const dispatch = createDriveDispatcher(spec);

  const rl = createInterface({
    input,
    crlfDelay: Infinity,
  });

  try {
    for await (const line of rl) {
      if (options?.onMessage && line.trim().length > 0) {
        try {
          options.onMessage("in", JSON.parse(line));
        } catch {
          options.onMessage("in", line);
        }
      }

      const result = await dispatch(line);
      if (result.response !== undefined) {
        options?.onMessage?.("out", result.response);
        await writeLine(output, `${stringifyJson(result.response)}\n`);
      }
      if (result.quit) {
        rl.close();
        if (exitOnQuit) {
          process.exit(0);
        }
        return;
      }
    }
  } finally {
    rl.close();
  }
}

/** Alias for {@link runDrive}. */
export const serveDrive = runDrive;
