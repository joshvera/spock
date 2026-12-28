// spock in wasm, for JavaScript (RFD0011): check and trace, on an instance of the module that
// is replaced after any call that stops in a way the module didn't choose (see spock.js).
export { default, initSync } from "./spock_wasm.js";
export type { InitInput, InitOutput, SyncInitInput } from "./spock_wasm.js";

export interface CheckOptions {
  /** The spec's path in the report: `spec.spock` unless given. */
  path?: string;
  /** The model to check, which a spec with one model needn't name. */
  model?: string;
  /** Additional `.spock` files keyed by path as `use` resolves them. */
  files?: Record<string, string>;
  /** Stop with an error once this many distinct states are found, as `--max-distinct` does. */
  maxDistinct?: number;
  /** Stop with an error once this many states are generated. */
  maxGenerated?: number;
  /** Stop cleanly if wasm linear memory plus pending allocations exceeds this many bytes. */
  maxMemoryBytes?: number;
  /** Add `text` to the report: what `spock check` prints for it, without color. */
  text?: boolean;
}

/** Shared options for selecting a model and formatting an inductive proof. */
export type ProveOptions = Pick<CheckOptions, "path" | "model" | "files" | "text">;

export interface SymbolicOptions extends ProveOptions {
  symbolic: true;
  /** Maximum transitions. Defaults to 10. Zero checks just the initial states. */
  depth?: number;
}

export interface TraceOptions {
  /** The spec's path in the report: `spec.spock` unless given. */
  path?: string;
  /** The trace's path in the report: `trace.jsonl` unless given. */
  tracePath?: string;
  /** The model to check the trace against, which a spec with one model needn't name. */
  model?: string;
  /** Additional `.spock` files keyed by path as `use` resolves them. */
  files?: Record<string, string>;
  /** Stop with an error when the run could be in more states than this, as `--max-states` does. */
  maxStates?: number;
  /** Allow at most this many hidden steps between consecutive trace events, as `--max-hidden` does. */
  maxHidden?: number;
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
export function check(source: string, options?: CheckOptions | SymbolicOptions): Report;

/** Inductive safety proof with vacuity checking. Inspect `outcome.kind` and `unchecked`. */
export function prove(source: string, options?: ProveOptions): Report;

/**
 * Checks `trace`, JSON lines as `spock trace` reads them, against a model of `source`. Throws as
 * `check` does.
 */
export function trace(source: string, trace: string, options?: TraceOptions): Report;

export interface ValidateOptions {
  /** The spec's path in diagnostics: `spec.spock` unless given. */
  path?: string;
  /** Optional model name to type-check. */
  model?: string;
  /** Additional `.spock` files keyed by path as `use` resolves them. */
  files?: Record<string, string>;
  /** Include formatted diagnostic text in `text`. */
  text?: boolean;
}

export interface ValidationDiagnostic {
  message: string;
  path: string;
  line: number;
  column: number;
  endLine?: number;
  endColumn?: number;
  span: [number, number];
}

export interface ValidateReport {
  ok: boolean;
  models: string[];
  model?: string | null;
  diagnostics: ValidationDiagnostic[];
  text?: string;
}

export interface LintOptions {
  /** The spec's path in findings: `spec.spock` unless given. */
  path?: string;
  /** The model to lint. */
  model?: string;
  /** Additional `.spock` files keyed by path as `use` resolves them. */
  files?: Record<string, string>;
  /** Skip state-space search and return static IR lints only. */
  noSearch?: boolean;
  /** Maximum distinct states for coverage/arm search (default 50,000 in wasm). */
  maxDistinct?: number;
  /** Measure undeclared symmetry candidates up to this many states. */
  measure?: number;
}

export interface LintFinding {
  code: string;
  severity: "warning" | "note" | string;
  class: string;
  message: string;
  location?: { file?: string; line?: number; column?: number };
  fix: string;
  verify: string;
  breaks: string[];
  measured?: unknown;
}

export interface LintReport {
  ok: boolean;
  version?: number;
  spec?: string;
  model?: string;
  lints: LintFinding[];
  diagnostics?: ValidationDiagnostic[];
  text?: string;
}

/**
 * Format a complete file as `spock fmt` does, without loading imports or checking a model.
 * Throws a SpockError for invalid syntax or a non-string argument; keeps the instance.
 */
export function format(source: string): string;

/** Parse and type-check `source` without exploring states; returns models and diagnostics. */
export function validate(source: string, options?: ValidateOptions): ValidateReport;

/** Run `spock lint` on a model of `source` (static or bounded state-space lints). */
export function lint(source: string, options?: LintOptions): LintReport;

export interface FrontierSnapshot {
  version: 1;
  matched: number;
  frontier: Array<Record<string, unknown>>;
}

export type SessionPushResult =
  | { ok: true; states: number; matched: number }
  | { ok: false; report: Report };

export type SessionBehaviorResult =
  | { ok: true; matched: number; behavior: Array<Record<string, unknown>> }
  | { ok: false; error: string };

/**
 * Incremental trace-checking session for Cloudflare Durable Objects and Workers (RFD0008, RFD0011).
 * Defaults to `maxStates = 10_000` in wasm.
 */
export class TraceSession {
  static open(source: string, options?: TraceOptions): TraceSession;
  static reopen(source: string, snapshot: FrontierSnapshot | string, options?: TraceOptions): TraceSession;
  push(event: string | Record<string, unknown>): SessionPushResult;
  behavior(): SessionBehaviorResult;
  frontier(): FrontierSnapshot;
  matched(): number;
  reset(): void;
  free(): void;
}
