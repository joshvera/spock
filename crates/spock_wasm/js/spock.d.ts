// spock in wasm, for JavaScript (RFD0011): check and trace, on an instance of the module that
// is replaced after any call that stops in a way the module didn't choose (see spock.js).
export { default, initSync } from "./spock_wasm.js";
export type { InitInput, InitOutput, SyncInitInput } from "./spock_wasm.js";

export interface CheckOptions {
  /** The spec's path in the report: `spec.spock` unless given. */
  path?: string;
  /** The model to check, which a spec with one model needn't name. */
  model?: string;
  /** Stop with an error once this many distinct states are found, as `--max-distinct` does. */
  maxDistinct?: number;
  /** Add `text` to the report: what `spock check` prints for it, without color. */
  text?: boolean;
}

export interface TraceOptions {
  /** The spec's path in the report: `spec.spock` unless given. */
  path?: string;
  /** The trace's path in the report: `trace.jsonl` unless given. */
  tracePath?: string;
  /** The model to check the trace against, which a spec with one model needn't name. */
  model?: string;
  /** Stop with an error when the run could be in more states than this, as `--max-states` does. */
  maxStates?: number;
  /** Add `text` to the report: what `spock trace` prints for it, without color. */
  text?: boolean;
}

/**
 * A report, as `spock check --json` or `spock trace --json` prints it. Its `seconds` is what the
 * host's `performance.now()` measured, which stands still while code runs in Workers. With the
 * option `text`, its `text` is what `spock check` or `spock trace` prints for it.
 */
export type Report = Record<string, unknown> & { seconds: number; text?: string };

/**
 * Checks a model of `source`, a `.spock` file's text. Throws a `SpockError` for arguments it
 * can't read, and keeps the instance. After any other exception, the next call gets a new one.
 * One that ran out of the JavaScript engine's stack, or of the 2 GiB of memory the module can
 * use, is a `RangeError` that says so, with the error it came from as its `cause`.
 */
export function check(source: string, options?: CheckOptions): Report;

/**
 * Checks `trace`, JSON lines as `spock trace` reads them, against a model of `source`. Throws as
 * `check` does.
 */
export function trace(source: string, trace: string, options?: TraceOptions): Report;

/**
 * Format a complete file as `spock fmt` does, without loading imports or checking a model.
 * Throws a SpockError for invalid syntax or a non-string argument; keeps the instance.
 */
export function format(source: string): string;
