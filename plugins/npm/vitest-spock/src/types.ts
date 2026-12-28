/** A partial or complete snapshot of the spec's `State` fields. */
export type TraceState = Readonly<Record<string, unknown>>;

/** Positional arguments for an action step, matching `spock trace` JSON encoding. */
export type TraceArgs = readonly unknown[];

/** One NDJSON line accepted by `spock trace`. */
export type TraceLine = Readonly<{
  action?: string | undefined;
  args?: TraceArgs | undefined;
  state?: TraceState | undefined;
  /**
   * A line of the system's own log, for the model's `log` action to map to the steps it
   * stands for (RFD0008 Slice 2): a value of the action's line type, in spock's JSON encoding
   * (`{"Admit": {...}}` for a variant). Goes without `action` and `args`.
   */
  line?: unknown;
}>;

/** Source location reported by `spock` diagnostics. */
export type SpockLocation = Readonly<{
  file: string;
  line: number;
  column: number;
}>;

/** A single state step in a `spock` JSON trace or behavior. */
export type TraceStep = Readonly<{
  action: string | null;
  args: readonly unknown[];
  state: TraceState;
}>;

/** A matched step in a `spock trace --json` behavior. */
export type MatchedStep = Readonly<{
  line: number | null;
  action: string | null;
  args: readonly unknown[];
  state: TraceState;
}>;

/** A single field/path mismatch in a `differs` miss. */
export type TraceDifference = Readonly<{
  path: string;
  seen: unknown;
  spec: unknown;
}>;

/** Why a step failed to match from a reachable state. */
export type TraceWhy =
  | Readonly<{ kind: "not_enabled" }>
  | Readonly<{ kind: "arguments"; arguments: readonly (readonly unknown[])[] }>
  | Readonly<{
      kind: "differs";
      step: TraceStep | null;
      differences: readonly TraceDifference[];
    }>;

/** One reachable-state failure explanation when a trace diverges. */
export type TraceMiss = Readonly<{
  from: TraceStep | null;
  why: TraceWhy;
}>;

/** Coverage summary emitted by `spock trace --json` on conforming traces. */
export type TraceCoverageSummary = Readonly<{
  actions: readonly string[];
  leaf_actions: readonly string[];
  missing_actions: readonly string[];
  observed_fields: readonly string[];
  spec_fields: readonly string[];
  missing_fields: readonly string[];
  stutters: number;
}>;

/** Discriminated outcome of `spock trace --json`. */
export type TraceOutcome =
  | Readonly<{ kind: "matches" }>
  | Readonly<{ kind: "coverage"; errors: readonly string[] }>
  | Readonly<{ kind: "invariant"; name: string; line: number }>
  | Readonly<{ kind: "step_property"; name: string; line: number }>
  | Readonly<{ kind: "diverges"; line: number; misses: readonly TraceMiss[] }>
  | Readonly<{
      kind: "error";
      message: string;
      location: SpockLocation | null;
      line: number | null;
    }>
  | Readonly<{ kind: "skipped"; reason: string }>;

/** Full JSON report emitted by `spock trace --json`. */
export type TraceReport = Readonly<{
  version: number;
  spec: string;
  model: string | null;
  trace: string;
  outcome: TraceOutcome;
  states: number;
  matched: number;
  most: number;
  generated: number;
  seconds: number;
  behavior: readonly MatchedStep[];
  coverage?: TraceCoverageSummary | undefined;
}>;

/** Policy when the `spock` CLI binary cannot be located on the host. */
export type MissingBinaryPolicy = "fail" | "skip";

/** Coverage requirements enforced against one trace or a suite tracker. */
export type CoverageRequirement = Readonly<{
  /** Require every leaf action reachable from `model.next` to be exercised. */
  requireAllActions?: boolean | undefined;
  /** Action names that must be exercised (matches `"State::foo"` or short `"foo"`). */
  requireActions?: readonly string[] | undefined;
  /** Require every field of `State` to be observed at least once. */
  requireAllFields?: boolean | undefined;
  /** Top-level `State` fields that must be observed at least once. */
  requireFields?: readonly string[] | undefined;
  /** Maximum allowed pure-stutter observations after `init`. */
  maxStutters?: number | undefined;
}>;

/** Snapshot of exercised actions, observed state fields, and stutter count. */
export type CoverageSnapshot = Readonly<{
  traces: number;
  lines: number;
  stutters: number;
  actions: readonly string[];
  leafActions: readonly string[];
  fields: readonly string[];
  specFields: readonly string[];
}>;

/** Result of evaluating a [`CoverageRequirement`]. */
export type CoverageResult = Readonly<{
  ok: boolean;
  missingActions: readonly string[];
  missingFields: readonly string[];
  stutters: number;
  message: string;
}>;

/** Accumulates trace coverage across multiple tests in a suite. */
export interface CoverageTracker {
  record(report: TraceReport, observedLines: readonly TraceLine[]): void;
  snapshot(): CoverageSnapshot;
  check(req: CoverageRequirement): CoverageResult;
  assertCoverage(req: CoverageRequirement): void;
  reset(): void;
}

/** Options passed to `toConformTo` or `checkTrace`. */
export type ConformOptions = Readonly<{
  /** Model name declared in the `.spock` file (`--model`). */
  model?: string | undefined;
  /** Source root for `use` imports (`--root`). */
  root?: string | undefined;
  /** Maximum candidate states tracked per trace line (`--max-states`). */
  maxStates?: number | undefined;
  /** Override timeout in milliseconds for the `spock trace` process. */
  timeoutMs?: number | undefined;
  /**
   * Control `spockd` daemon usage:
   * - `true` passes `--daemon` (auto-starting `spockd` for warm JIT cache reuse)
   * - `false` passes `--no-daemon` (forces local execution)
   * - `undefined` uses Spock's default behavior.
   */
  daemon?: boolean | undefined;
  /** Override the `spockd` Unix domain socket path (`--socket`). */
  socket?: string | undefined;
  /** Behavior when the `spock` binary is unavailable. Defaults to `"fail"`. */
  onMissingBinary?: MissingBinaryPolicy | undefined;
  /** Clear a live `SpockSession` buffer after validating. Defaults to `false`. */
  clear?: boolean | undefined;
  /** Require every leaf action reachable from `model.next` to fire in this trace. */
  requireAllActions?: boolean | undefined;
  /** Require each named action (short or `State::` qualified) to fire in this trace. */
  requireActions?: readonly string[] | undefined;
  /** Require every `State` field to be observed in this trace. */
  requireAllFields?: boolean | undefined;
  /** Require each named top-level `State` field to be observed in this trace. */
  requireFields?: readonly string[] | undefined;
  /** Fail if more than this many non-initial observations matched purely by stuttering. */
  maxStutters?: number | undefined;
  /** Optional suite-level tracker to record this conforming trace's coverage into. */
  coverage?: CoverageTracker | undefined;
}>;

/** Fluent trace builder for tests. */
export interface Trace {
  /** Record the initial state (or an unlabeled state observation). */
  init(state: TraceState): this;
  /**
   * Record an action step.
   *
   * Forms:
   * - `step("deliver_fail")`
   * - `step("deliver_ok", { status: "Running" })`
   * - `step("write", ["k1", 42])`
   * - `step("write", ["k1", 42], { seq: 1 })`
   */
  step(action: string, argsOrState?: TraceArgs | TraceState | undefined, state?: TraceState | undefined): this;
  /** Record an observation without naming an action (matches any step or stutter). */
  saw(state: TraceState): this;
  /**
   * Record a line of the system's own log, for the model's `log` action to map to steps
   * (RFD0008 Slice 2), with what the code sees of the state after it, if anything.
   */
  line(value: unknown, state?: TraceState): this;
  /** Append a raw `TraceLine`. */
  push(line: TraceLine): this;
  /** Return all recorded lines in order. */
  lines(): readonly TraceLine[];
  /** Serialize recorded lines as NDJSON (one JSON object per line). */
  toNdjson(): string;
  /** Number of recorded trace lines. */
  readonly length: number;
  /** Remove all recorded lines. */
  clear(): this;
}

/** Handle to a host-collected live session (e.g. emitted from Cloudflare Durable Objects). */
export interface SpockSession {
  readonly __spockSession: true;
  readonly name: string;
  /** Read all lines currently collected for this session. */
  lines(options?: Readonly<{ clear?: boolean | undefined }> | undefined): Promise<readonly TraceLine[]>;
  /** Reset/clear collected lines for this session. */
  clear(): Promise<void>;
  /** Validate this session directly against a `.spock` spec. */
  check(spec: string, options?: ConformOptions | undefined): Promise<TraceReport>;
}

/** Anything accepted by `expect(x).toConformTo(...)` and `checkTrace(x, ...)`. */
export type TraceInput = Trace | SpockSession | readonly TraceLine[] | string;

/** Wire request sent from a test environment to a host `SpockTransport`. */
export type TraceCheckRequest = Readonly<{
  spec: string;
  model?: string | undefined;
  root?: string | undefined;
  maxStates?: number | undefined;
  ndjson: string;
  timeoutMs?: number | undefined;
  daemon?: boolean | undefined;
  socket?: string | undefined;
  onMissingBinary?: MissingBinaryPolicy | undefined;
}>;

/** Host transport that executes `spock trace` (Node directly or via Cloudflare service binding). */
export interface SpockTransport {
  readonly name: string;
  checkTrace(request: TraceCheckRequest): Promise<TraceReport>;
  checkSession?(
    session: string,
    spec: string,
    options?: ConformOptions | undefined,
  ): Promise<TraceReport>;
}
