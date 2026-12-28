import { createInterface } from "node:readline";
import { createDriveDispatcher, type DriveSpec } from "../drive.js";
import type { TraceState } from "../types.js";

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
        await writeLine(output, `${JSON.stringify(result.response)}\n`);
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
