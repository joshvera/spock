/** A partial or complete snapshot of the spec's `State` fields. */
export type TraceState = Readonly<Record<string, unknown>>;

/** Positional arguments for an action step, matching `spock trace` JSON encoding. */
export type TraceArgs = readonly unknown[];

/** One NDJSON line accepted by `spock trace`. */
export type TraceLine = Readonly<{
  action?: string | undefined;
  args?: TraceArgs | undefined;
  state?: TraceState | undefined;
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
  | Readonly<{
      kind: "diverges";
      line: number;
      misses: readonly TraceMiss[];
      /** How many states the run could be in before `line`. Spock 0.20.0 and older leave it out. */
      states?: number | undefined;
    }>
  | Readonly<{
      kind: "error";
      message: string;
      location: SpockLocation | null;
      /** "budget" when the run could be in more states than `maxStates` (exit 20). */
      cause?: "budget" | undefined;
      line: number | null;
    }>;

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

/** Coverage requirements enforced against one trace or a suite tracker. */
export type CoverageRequirement = Readonly<{
  /** Require every leaf action reachable from `model.next` to be exercised. */
  requireAllActions?: boolean | undefined;
  /** Action names that must be exercised (`"State::foo"` or short `"foo"`). */
  requireActions?: readonly string[] | undefined;
  /** Require every field of `State` to be observed at least once. */
  requireAllFields?: boolean | undefined;
  /** `State` field names that must be observed at least once. */
  requireFields?: readonly string[] | undefined;
  /**
   * Maximum allowed pure-stutter observations after `init`.
   * Pass `null` to explicitly disable the default `maxStutters: 0` gate.
   */
  maxStutters?: number | null | undefined;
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

/** Result of evaluating a {@link CoverageRequirement}. */
export type CoverageResult = Readonly<{
  ok: boolean;
  missingActions: readonly string[];
  missingFields: readonly string[];
  stutters: number;
  message: string;
}>;

/** Accumulates trace coverage across multiple tests in a suite. */
export interface CoverageTracker {
  record(report: TraceReport): void;
  snapshot(): CoverageSnapshot;
  check(req: CoverageRequirement): CoverageResult;
  assertCoverage(req: CoverageRequirement): void;
  reset(): void;
}

/** Options for locating the native `spock` executable. */
export type FindBinaryOptions = Readonly<{
  spockBin?: string | undefined;
  rootDir?: string | undefined;
}>;

/** Options passed to `checkTrace`, `assertConforms`, or framework matchers. */
export type ConformOptions = Readonly<{
  /** Model name declared in the `.spock` file (`--model`). */
  model?: string | undefined;
  /** Source root for `use` imports (`--root`). */
  root?: string | undefined;
  /** Base directory for resolving relative `.spock` paths. Defaults to `process.cwd()`. */
  rootDir?: string | undefined;
  /** Explicit path to the `spock` executable. */
  spockBin?: string | undefined;
  /** Maximum candidate states tracked per trace line (`--max-states`). */
  maxStates?: number | undefined;
  /** Subprocess timeout in milliseconds. Defaults to `30_000`. */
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
  /** Optional suite coverage tracker to record matching traces into. */
  coverage?: CoverageTracker | undefined;
  /**
   * Relax strict coverage defaults (`requireAllActions`, `requireAllFields`, `maxStutters: 0`)
   * for intentional partial-scenario tests.
   */
  partial?: boolean | undefined;
  /**
   * Action-only mode when `false`: disables `requireAllFields` and causes recorders/hooks
   * to emit empty `{}` state objects. Defaults to `true`.
   */
  fields?: boolean | undefined;
  /** Disable default `requireAllActions` when `false`. Defaults to `true`. */
  actions?: boolean | undefined;
}> &
  CoverageRequirement;

/** A trace builder that snapshots observed states and serializes to NDJSON. */
export interface Trace {
  /** Record the initial observed state. Must be the first record. */
  init(state: TraceState): this;
  /** Record a named action step and observed post-state. */
  step(action: string, state: TraceState, args?: TraceArgs | undefined): this;
  /** Record an unlabeled state observation (letting `spock trace` infer the action). */
  observe(state: TraceState): this;
  /** Append a validated `TraceLine` directly. */
  push(line: TraceLine): this;
  /** Immutable snapshot of recorded lines. */
  lines(): readonly TraceLine[];
  /** Number of recorded lines. */
  readonly length: number;
  /** Serialize recorded lines to NDJSON expected by `spock trace`. */
  toNdjson(): string;
}

/** A structured log or telemetry object captured from `diagnostics_channel`, `console`, Pino, or OTel. */
export type LogRecord = Readonly<Record<string, unknown>>;

/** Maps a structured record into a `TraceLine`, or `null`/`undefined`/`void` to skip. */
export type RecordMapper<T = LogRecord> = (record: T) => TraceLine | null | undefined | void;

/** Maps a `node:diagnostics_channel` message into a `TraceLine`, or returns `null`/`undefined`/`void` to skip. */
export type ChannelMapper = (
  message: unknown,
  channelName: string,
) => TraceLine | null | undefined | void;

/** Subscription descriptor for a `node:diagnostics_channel` channel. */
export type ChannelSubscription = Readonly<{
  name: string;
  map?: ChannelMapper | undefined;
}>;

/**
 * Minimal structural interface satisfied by Node `EventEmitter`, Yjs/lib0 `ObservableV2`,
 * and DOM/Web `EventTarget` (e.g. `WebSocket`).
 */
export type EventSourceLike =
  | Readonly<{
      on(event: string, listener: (...args: any[]) => void): unknown;
      off(event: string, listener: (...args: any[]) => void): unknown;
    }>
  | Readonly<{
      addListener(event: string, listener: (...args: any[]) => void): unknown;
      removeListener(event: string, listener: (...args: any[]) => void): unknown;
    }>
  | Readonly<{
      addEventListener(event: string, listener: (...args: any[]) => void): unknown;
      removeEventListener(event: string, listener: (...args: any[]) => void): unknown;
    }>;

/** Handler for one event emitted by an {@link EventSourceLike}. */
export type EventLineHandler = (...args: any[]) => TraceLine | null | undefined | void;

/**
 * Zero-dependency structured logger returned by `rec.logger()`.
 * Compatible with Pino (`log.info({ free, held }, "reserve")`), slog/console
 * (`log.info("reserve", { free, held })`), and single-object (`log.info({ action: "reserve", free, held })`).
 */
export interface StructuredLogger {
  debug(...args: unknown[]): void;
  info(...args: unknown[]): void;
  log(...args: unknown[]): void;
  warn(...args: unknown[]): void;
  error(...args: unknown[]): void;
  child(bindings: TraceState): StructuredLogger;
}

/** Options for {@link Recorder.logger}. */
export type RecorderLoggerOptions = Readonly<{
  /** Optional custom mapper for log records. */
  mapper?: RecordMapper<LogRecord> | undefined;
  /** Optional fixed bindings merged into every log line. */
  bindings?: TraceState | undefined;
}>;

/** Options for {@link captureConsole}. */
export type ConsoleCaptureOptions = Readonly<{
  /** Console methods to intercept. Defaults to `["log", "info", "debug"]`. */
  methods?: readonly ("log" | "info" | "debug" | "warn")[] | undefined;
  /** Custom mapper from structured log objects to `TraceLine`s. Defaults to `defaultRecordMapper`. */
  mapper?: RecordMapper<LogRecord> | undefined;
  /** Optional target to forward lines to instead of (or in addition to) the returned `trace`. */
  target?: TraceTarget | undefined;
  /** Still forward intercepted calls to the original `console` methods. Defaults to `false`. */
  passthrough?: boolean | undefined;
  /** Action-only mode when `false` (emits `{}` states). Defaults to `true`. */
  fields?: boolean | undefined;
}>;

/** Active console capture handle. Call `restore()` (or use `using`) when finished. */
export interface ConsoleCapture {
  readonly trace: Trace;
  restore(): void;
  [Symbol.dispose](): void;
}

/** Minimal structural OpenTelemetry span event shape (zero `@opentelemetry/*` dependency). */
export type OtelSpanEvent = Readonly<{
  name: string;
  attributes?: Readonly<Record<string, unknown>> | undefined;
}>;

/** Minimal structural OpenTelemetry `ReadableSpan` shape (zero `@opentelemetry/*` dependency). */
export type OtelReadableSpan = Readonly<{
  name: string;
  attributes: Readonly<Record<string, unknown>>;
  events?: readonly OtelSpanEvent[] | undefined;
}>;

/** Structural OpenTelemetry `SpanProcessor` compatible with `@opentelemetry/sdk-trace-base`. */
export interface OtelSpanProcessor {
  readonly trace: Trace;
  onStart(span: unknown, parentContext?: unknown): void;
  onEnd(span: OtelReadableSpan): void;
  forceFlush(): Promise<void>;
  shutdown(): Promise<void>;
}

/** Options for {@link createOtelSpanProcessor}. */
export type OtelProcessorOptions = Readonly<{
  /** Custom mapper from a completed OTel span to a `TraceLine` (or `null` to ignore). */
  mapSpan?: RecordMapper<OtelReadableSpan> | undefined;
  /** Custom mapper from a span event (`span.addEvent(...)`) to a `TraceLine`. */
  mapEvent?:
    | ((event: OtelSpanEvent, span: OtelReadableSpan) => TraceLine | null | undefined | void)
    | undefined;
  /** Optional target to forward lines to in addition to the processor's `trace`. */
  target?: TraceTarget | undefined;
  /** Action-only mode when `false` (emits `{}` states). Defaults to `true`. */
  fields?: boolean | undefined;
}>;

/** Destination accepting mapped `TraceLine`s. */
export type TraceTarget =
  | Trace
  | Readonly<{ record(line: TraceLine): unknown }>
  | Readonly<{ push(line: TraceLine): unknown }>
  | ((line: TraceLine) => unknown);

/** Async isolation mode for `diagnostics_channel` subscriptions. */
export type AsyncIsolationMode = "auto" | "strict" | false;

/** Options for creating a {@link Recorder}. */
export type RecorderOptions = Readonly<{
  /** Pre-seed an initial state observation before events fire. */
  init?: TraceState | undefined;
  /** Action-only mode when `false` (emits `{}` states). Defaults to `true`. */
  fields?: boolean | undefined;
  /** Single `node:diagnostics_channel` channel to subscribe to automatically. */
  channel?: string | ChannelSubscription | undefined;
  /**
   * Multiple `node:diagnostics_channel` channels to subscribe to automatically.
   * Accepts either an array of channel names/descriptors OR a map of `{ [channelName]: mapper }`.
   */
  channels?:
    | readonly (string | ChannelSubscription)[]
    | Readonly<Record<string, ChannelMapper>>
    | undefined;
  /** Default mapper applied to string-named `channel`/`channels` subscriptions. */
  channelMapper?: ChannelMapper | undefined;
  /**
   * AsyncLocalStorage isolation mode for `diagnostics_channel` subscriptions:
   * - `"auto"` (default): isolates concurrent tests from each other while still receiving
   *   detached server/timer events outside any active `expectConforms` scope.
   * - `"strict"`: only captures events fired strictly inside this recorder's async context.
   * - `false`: captures all events on subscribed channels without AsyncLocalStorage filtering.
   */
  isolateAsync?: AsyncIsolationMode | undefined;
}>;

/** Options passed to {@link expectConforms}. */
export type ExpectOptions = ConformOptions & RecorderOptions;

/**
 * Lifecycle-managed trace recorder supporting explicit steps AND zero-annotation hooks
 * (`node:diagnostics_channel`, `EventEmitter`/`ObservableV2`/`EventTarget`, structured logger,
 * `console`, and OpenTelemetry `SpanProcessor`).
 */
export interface Recorder {
  readonly trace: Trace;
  readonly length: number;
  readonly closed: boolean;
  /** Record the initial state observation. */
  init(state?: TraceState | undefined): this;
  /** Record a named action and post-state observation. */
  step(action: string, state?: TraceState | undefined, args?: TraceArgs | undefined): this;
  /** Record an unlabeled state observation. */
  observe(state?: TraceState | undefined): this;
  /** Record a `TraceLine` directly (respects `fields: false`). */
  record(line: TraceLine): this;
  /** Subscribe to a `node:diagnostics_channel` channel; unsubscribed automatically on `close()`. */
  subscribeChannel(channelName: string, mapper?: ChannelMapper | undefined): () => void;
  /** Subscribe to multiple `node:diagnostics_channel` channels at once; unsubscribed automatically on `close()`. */
  subscribeChannels(
    channels:
      | readonly (string | ChannelSubscription)[]
      | Readonly<Record<string, ChannelMapper>>,
    defaultMapper?: ChannelMapper | undefined,
  ): () => void;
  /**
   * Observe events on an `EventEmitter`, Yjs `ObservableV2`, or `EventTarget`;
   * unsubscribed automatically on `close()`.
   */
  observeEmitter(
    emitter: EventSourceLike,
    handlers: Readonly<Record<string, EventLineHandler>>,
  ): () => void;
  observeEmitter(
    emitter: EventSourceLike,
    events: readonly string[],
    mapper?: ((event: string, ...args: any[]) => TraceLine | null | undefined | void) | undefined,
  ): () => void;
  /** Create a zero-dep structured logger feeding into this recorder. */
  logger(options?: RecorderLoggerOptions | undefined): StructuredLogger;
  /** Intercept `console` structured logs into this recorder; restored automatically on `close()`. */
  captureConsole(options?: Omit<ConsoleCaptureOptions, "target"> | undefined): ConsoleCapture;
  /** Create a structural OpenTelemetry `SpanProcessor` feeding into this recorder. */
  otelSpanProcessor(options?: Omit<OtelProcessorOptions, "target"> | undefined): OtelSpanProcessor;
  /** Register an arbitrary cleanup callback invoked when `close()` runs. */
  onCleanup(fn: () => void): void;
  /** Stop recording and unsubscribe all attached channels/emitters/hooks. Idempotent. */
  close(): void;
  /** Run `spock trace` against `spec` using the recorded trace. */
  check(
    spec: string,
    options?: ConformOptions | undefined,
  ): Promise<{ report: TraceReport; exitCode: number }>;
  /** Assert that the recorded trace conforms to `spec`. */
  assertConforms(spec: string, options?: ConformOptions | undefined): Promise<TraceReport>;
  [Symbol.dispose](): void;
}

/** Accepted inputs for trace conformance checks. */
export type TraceInput = Trace | Recorder | readonly TraceLine[] | string;

/** Transport, binary, timeout, or JSON protocol failure (not a model verdict). */
export class SpockProtocolError extends Error {
  readonly exitCode: number | null;
  readonly stderr: string;

  constructor(message: string, exitCode: number | null = null, stderr = "") {
    super(message);
    this.name = "SpockProtocolError";
    this.exitCode = exitCode;
    this.stderr = stderr;
  }
}

/** Semantic trace conformance failure (divergence, invariant, step property, coverage, or spec error). */
export class SpockConformanceError extends Error {
  readonly report: TraceReport;
  readonly exitCode: number;

  constructor(message: string, report: TraceReport, exitCode: number) {
    super(message);
    this.name = "SpockConformanceError";
    this.report = report;
    this.exitCode = exitCode;
  }
}
