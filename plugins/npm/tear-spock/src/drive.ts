import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as readline from "node:readline";
import type { Readable, Writable } from "node:stream";
import { validateTraceLine } from "./trace.js";
import type {
  DriveCommand,
  DriveDriver,
  DriveHandlerOptions,
  DriveHostOptions,
  DriveResetContext,
  DriveResponse,
  DriveStdioOptions,
  TearHostCtxLike,
  TearHostLike,
  TraceArgs,
  TraceState,
} from "./types.js";

/**
 * Strip a leading module/type qualifier (e.g. `"State::reserve"` -> `"reserve"`).
 */
export function stripActionPrefix(action: string): string {
  const sep = action.lastIndexOf("::");
  return sep >= 0 ? action.slice(sep + 2) : action;
}

function normalizeFaults(raw: unknown): Readonly<Record<string, number>> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return {};
  }
  const out: Record<string, number> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof v === "number" && Number.isFinite(v)) {
      out[k] = v;
    }
  }
  return out;
}

function formatError(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

/**
 * Create a line-level request handler for the `spock test` (`mode = drive`) /
 * `spock trace drive` JSON stdio wire protocol:
 *
 * - `{"op":"reset","run":0,"seed":0,"faults":{}}` -> `{"state":{...}}`
 * - `{"op":"step","action":"State::foo","args":[...]}` -> `{"state":{...}}`
 * - `{"op":"quit"}` -> `null` (caller closes stream / exits)
 *
 * Any thrown error is caught and encoded as `{"error":"..."}` so Spock sees a clean
 * protocol error rather than an unexpected EOF.
 */
export function createDriveHandler(
  driver: DriveDriver,
  options?: DriveHandlerOptions | undefined,
): (line: string) => Promise<DriveResponse | null> {
  const stripPrefix = options?.stripActionPrefix ?? true;

  return async (line: string): Promise<DriveResponse | null> => {
    const trimmed = line.trim();
    if (trimmed.length === 0) {
      return { error: "empty command line" };
    }

    let cmd: DriveCommand;
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
        return { error: "command must be a JSON object" };
      }
      cmd = parsed as DriveCommand;
    } catch (err) {
      return { error: `invalid JSON: ${formatError(err)}` };
    }

    try {
      switch (cmd.op) {
        case "reset": {
          const ctx: DriveResetContext = {
            run: typeof cmd.run === "number" && Number.isFinite(cmd.run) ? cmd.run : 0,
            seed: typeof cmd.seed === "number" && Number.isFinite(cmd.seed) ? cmd.seed : 0,
            faults: normalizeFaults(cmd.faults),
          };
          const state = await driver.reset(ctx);
          validateTraceLine({ state });
          return { state };
        }
        case "step": {
          if (typeof cmd.action !== "string" || cmd.action.length === 0) {
            return { error: "step command requires a non-empty string action" };
          }
          const args: TraceArgs = Array.isArray(cmd.args) ? cmd.args : [];
          const action = stripPrefix ? stripActionPrefix(cmd.action) : cmd.action;
          const state = await driver.step(action, args, cmd.action);
          validateTraceLine({ state });
          return { state };
        }
        case "quit": {
          if (driver.quit !== undefined) {
            await driver.quit();
          }
          return null;
        }
        default: {
          return { error: `unknown op: ${String((cmd as { op?: unknown }).op)}` };
        }
      }
    } catch (err) {
      return { error: formatError(err) };
    }
  };
}

/**
 * Adapt any `@anomaly/tear/mbt` local `host({ open, act, observe, settle, close })` into a
 * {@link DriveDriver} compatible with `spock test` (`mode = drive`) and `spock trace drive`.
 */
export function hostToDriveDriver<App, Action, Reply = unknown, Snap = TraceState>(
  host: TearHostLike<App, Action, Reply, Snap>,
  options?: DriveHostOptions<App, Action, Snap> | undefined,
): DriveDriver {
  let currentApp: App | undefined;
  let currentCtx: TearHostCtxLike | undefined;
  let tempDir: string | undefined;

  const cleanup = async (): Promise<void> => {
    if (currentApp !== undefined && currentCtx !== undefined && host.close !== undefined) {
      try {
        await host.close(currentApp, currentCtx);
      } finally {
        currentApp = undefined;
      }
    } else {
      currentApp = undefined;
    }
    if (tempDir !== undefined) {
      rmSync(tempDir, { recursive: true, force: true });
      tempDir = undefined;
    }
  };

  const observeCurrent = async (): Promise<TraceState> => {
    if (currentApp === undefined || currentCtx === undefined) {
      throw new Error("tear-spock: driver has not been reset yet");
    }
    if (options?.observe !== undefined) {
      return await options.observe(currentApp, currentCtx);
    }
    if (host.observe !== undefined) {
      const snap = await host.observe(currentApp, currentCtx);
      return snap as unknown as TraceState;
    }
    throw new Error(
      "tear-spock: host does not define `observe` and no `options.observe` callback was provided",
    );
  };

  return {
    async reset(resetCtx: DriveResetContext): Promise<TraceState> {
      await cleanup();
      tempDir = mkdtempSync(join(tmpdir(), "tear-spock-drive-"));
      currentCtx = {
        seed: BigInt(Math.trunc(resetCtx.seed)),
        ...(options?.bug !== undefined ? { bug: options.bug } : {}),
        services: {},
        dataDir: tempDir,
      };
      currentApp = await host.open(currentCtx);
      if (host.settle !== undefined) {
        await host.settle(currentApp, currentCtx);
      }
      return await observeCurrent();
    },

    async step(action: string, args: TraceArgs, rawAction: string): Promise<TraceState> {
      if (currentApp === undefined || currentCtx === undefined) {
        throw new Error("tear-spock: received step before reset");
      }
      const mappedAction =
        options?.mapAction !== undefined
          ? options.mapAction(action, args, rawAction)
          : (action as unknown as Action);
      await host.act(currentApp, mappedAction, currentCtx);
      if (host.settle !== undefined) {
        await host.settle(currentApp, currentCtx);
      }
      return await observeCurrent();
    },

    async quit(): Promise<void> {
      await cleanup();
    },
  };
}

/**
 * Run a `spock test` (`mode = drive`) / `spock trace drive` JSON stdio loop until
 * `{"op":"quit"}` or EOF on `input`.
 */
export async function runDrive(
  driver: DriveDriver,
  options?: DriveStdioOptions | undefined,
): Promise<void> {
  const input: Readable = options?.input ?? process.stdin;
  const output: Writable = options?.output ?? process.stdout;
  const handle = createDriveHandler(driver, options);

  const rl = readline.createInterface({
    input,
    crlfDelay: Infinity,
  });

  try {
    for await (const line of rl) {
      if (line.trim().length === 0) continue;
      const response = await handle(line);
      if (response === null) {
        break;
      }
      output.write(`${JSON.stringify(response)}\n`);
    }
  } finally {
    rl.close();
  }

  if (options?.exitOnQuit) {
    process.exit(0);
  }
}

/**
 * Serve any `@anomaly/tear/mbt` local `host(...)` directly as a `spock test` (`mode = drive`)
 * stdio driver.
 */
export async function runHostDrive<App, Action, Reply = unknown, Snap = TraceState>(
  host: TearHostLike<App, Action, Reply, Snap>,
  options?: (DriveHostOptions<App, Action, Snap> & DriveStdioOptions) | undefined,
): Promise<void> {
  const driver = hostToDriveDriver(host, options);
  await runDrive(driver, options);
}
