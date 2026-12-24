/** Positional arguments for an action step, matching `spock trace` JSON encoding. */
export type TraceArgs = readonly unknown[];

/** Plain JSON object representing an observed `State` (partial or complete). */
export type TraceState = Readonly<Record<string, unknown>>;

/** One NDJSON line accepted by `spock trace`. */
export type TraceLine = Readonly<{
  /** Optional action name (omitted on the initial state or for wildcard/concurrent steps). */
  action?: string | undefined;
  /** Optional positional arguments to `action`. */
  args?: TraceArgs | undefined;
  /** Observed state fields (missing fields or `null` act as wildcards in `spock trace`). */
  state?: TraceState | undefined;
}>;

/** Source location reported by `spock` diagnostics. */
export type SpockLocation = Readonly<{
  file: string;
  line: number;
  column: number;
  end_line?: number | undefined;
  end_column?: number | undefined;
}>;

/** A single state step in a `spock` JSON trace or matched behavior. */
export type SpockStep = Readonly<{
  line?: number | null | undefined;
  action: string | null;
  args: readonly unknown[];
  state: Readonly<Record<string, unknown>>;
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
      step: SpockStep | null;
      differences: readonly TraceDifference[];
    }>;

/** One reachable-state failure explanation when a trace diverges. */
export type TraceMiss = Readonly<{
  from: SpockStep | null;
  why: TraceWhy;
}>;

/** Coverage summary emitted by `spock trace --json`. */
export type TraceCoverageSummary = Readonly<{
  actions: readonly string[];
  leaf_actions: readonly string[];
  missing_actions: readonly string[];
  observed_fields: readonly string[];
  spec_fields: readonly string[];
  missing_fields: readonly string[];
  stutters: number;
}>;

/** Outcome union emitted by `spock trace --json` (version 1). */
export type TraceOutcome =
  | Readonly<{ kind: "matches" }>
  | Readonly<{ kind: "diverges"; line: number; misses?: readonly TraceMiss[] | undefined }>
  | Readonly<{ kind: "invariant"; name: string; line: number }>
  | Readonly<{ kind: "step_property"; name: string; line: number }>
  | Readonly<{
      kind: "coverage";
      line?: number | null | undefined;
      message?: string | undefined;
      errors?: readonly string[] | undefined;
    }>
  | Readonly<{
      kind: "error";
      message: string;
      line: number | null;
      location: SpockLocation | null;
      cause?: "budget" | undefined;
    }>;

/** JSON report emitted by `spock trace --json` (version 1). */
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
  behavior: readonly SpockStep[];
  coverage?: TraceCoverageSummary | undefined;
}>;

/** Input accepted by `checkTrace` / `assertConforms`. */
export type TraceInput = SpockRecorder | readonly TraceLine[] | string;

/** Lightweight in-memory recorder for observed post-states. */
export interface SpockRecorder {
  /** Record the initial observed state (must be the first observation in a trace). */
  init(state: TraceState): SpockRecorder;
  /** Record a subsequent step with optional action name, args, and observed post-state. */
  step(
    state: TraceState,
    action?: string | undefined,
    args?: TraceArgs | undefined,
  ): SpockRecorder;
  /** Append a raw `TraceLine` directly. */
  push(line: TraceLine): SpockRecorder;
  /** Snapshot the recorded lines. */
  lines(): readonly TraceLine[];
  /** Serialize to NDJSON (validating every value for strict JSON faithfulness). */
  toNdjson(): string;
  /** Number of recorded lines. */
  readonly length: number;
}

/** Tear-compatible assertion failure payload (`FailureWire` in `@anomaly/tear`). */
export type TearFailurePayload = Readonly<{
  name?: string | undefined;
  message: string;
  expected?: unknown;
  observed?: unknown;
}>;

/** Options for locating the `spock` CLI executable. */
export type FindBinaryOptions = Readonly<{
  /** Explicit path to a native `spock` executable. */
  spockBin?: string | undefined;
  /** Directory `spock-cli` is resolved from. Defaults to `process.cwd()`. */
  rootDir?: string | undefined;
}>;

/** Options for running `spock trace` conformance validation. */
export type CheckTraceOptions = Readonly<{
  /** Path to the `.spock` specification file (resolved relative to `rootDir` if relative). */
  spec: string;
  /** Model name inside `spec` (optional when `spec` defines a single model). */
  model?: string | undefined;
  /** Maximum active candidate states tracked per line (`--max-states`). */
  maxStates?: number | undefined;
  /** Explicit import root (`--root`). */
  root?: string | undefined;
  /** Base directory for resolving relative `spec` / `root` paths. Defaults to `process.cwd()`. */
  rootDir?: string | undefined;
  /** Explicit path to the `spock` executable. */
  spockBin?: string | undefined;
  /** Per-invocation timeout in milliseconds. Defaults to `15_000`. */
  timeoutMs?: number | undefined;
  /** Require every reachable leaf action to be exercised (`--require-all-actions`). */
  requireAllActions?: boolean | undefined;
  /** Require specific action names (`--require-actions`). */
  requireActions?: readonly string[] | undefined;
  /** Require every `State` field to be observed (`--require-all-fields`). */
  requireAllFields?: boolean | undefined;
  /** Require specific `State` field names (`--require-fields`). */
  requireFields?: readonly string[] | undefined;
  /** Maximum allowed pure-stutter observations (`--max-stutters`). */
  maxStutters?: number | null | undefined;
  /**
   * Control `spockd` daemon usage:
   * - `true`: pass `--daemon` (auto-starting `spockd` for warm JIT reuse).
   * - `false`: pass `--no-daemon` (force local execution).
   * - `undefined`: use `spock`'s default behavior.
   */
  daemon?: boolean | undefined;
  /** Override the `spockd` Unix domain socket path (`--socket`). */
  socket?: string | undefined;
}>;

/** Structural view of `@anomaly/tear/mbt`'s `World` passed to `act` and `check`. */
export interface TearWorldLike<State = unknown, Snapshots = Record<string, unknown>> {
  state: State;
  readonly step: number;
  readonly seed: bigint;
  readonly bug?: string | undefined;
  readonly nowNs: bigint;
  readonly snapshots: Snapshots;
  readonly hosts: Record<string, { send(action: unknown): unknown }>;
  readonly services: Record<string, { reply(call: string, part: unknown): void }>;
  readonly env: {
    hold(link: string): void;
    release(link: string): void;
    advance(ms: number): void;
    cut(link: string): void;
    restart(host: string): void;
    evict(node: string): void;
  };
}

/** Structural view of a `@anomaly/tear/mbt` `Test` object returned by `test({...})`. */
export interface TearTestLike<
  Act = unknown,
  State = unknown,
  Snapshots = Record<string, unknown>,
> {
  readonly kind?: "tear-test" | undefined;
  readonly id: string;
  readonly description?: string | undefined;
  readonly maxSteps?: number | undefined;
  readonly bug?: string | undefined;
  readonly services?: readonly string[] | undefined;
  readonly links?: Record<string, readonly string[]> | undefined;
  readonly horizonMs?: number | undefined;
  readonly concurrency?: number | undefined;
  readonly allowPending?: boolean | undefined;
  readonly hosts: Record<string, unknown>;
  readonly state?: (() => State) | undefined;
  readonly choices: (w: TearWorldLike<State, Snapshots>) => unknown;
  readonly act?: ((w: TearWorldLike<State, Snapshots>, action: Act) => void | Promise<void>) | undefined;
  readonly reply?:
    | ((w: TearWorldLike<State, Snapshots>, sent: unknown, reply: unknown) => void | Promise<void>)
    | undefined;
  readonly check?: ((w: TearWorldLike<State, Snapshots>) => void | Promise<void>) | undefined;
}

/** Mapped Spock step label returned by `WithSpockOptions.action` or `WithSpockOptions.step`. */
export type MappedAction =
  | string
  | Readonly<{ action: string; args?: TraceArgs | undefined }>
  | undefined;

/** Options for wrapping a Tear MBT `Test` with `withSpock(test, options)`. */
export type WithSpockOptions<
  Act = unknown,
  State = unknown,
  Snapshots = Record<string, unknown>,
> = CheckTraceOptions &
  Readonly<{
    /**
     * Extract the observed Spock `State` fields from Tear's quiet world (`w.snapshots`, etc.).
     * Must read real post-state from the implementation, never model predictions.
     */
    observe: (w: TearWorldLike<State, Snapshots>) => TraceState;
    /**
     * Optional mapper from a single Tear action to a Spock action name (and optional args).
     * Omit (or return `undefined`) to let `spock trace` match any action or hidden steps.
     * Ignored when a concurrent step (`concurrency >= 2`) executes multiple actions in one tick
     * unless `step` is provided.
     */
    action?: ((act: Act, w: TearWorldLike<State, Snapshots>) => MappedAction) | undefined;
    /**
     * Optional mapper for an entire step's action list (supports `concurrency >= 2`).
     * Takes precedence over `action` when provided.
     */
    step?:
      | ((actions: readonly Act[], w: TearWorldLike<State, Snapshots>) => MappedAction)
      | undefined;
    /**
     * When to invoke `spock trace` during a trial:
     * - `"every-step"` (default): validates after boot and every step so failures stop at the
     *   exact offending step and Tear shrinks to the minimal failing sequence.
     * - `"end"`: validates only when `w.step === test.maxSteps` (or on boot if `maxSteps` is unset).
     * - Predicate `(w) => boolean`: custom validation schedule.
     */
    validate?:
      | "every-step"
      | "end"
      | ((w: TearWorldLike<State, Snapshots>) => boolean)
      | undefined;
  }>;

/** Context passed to {@link DriveDriver.reset} on each `mode = drive` run. */
export type DriveResetContext = Readonly<{
  run: number;
  seed: number;
  faults: Readonly<Record<string, number>>;
}>;

/** Incoming JSON command on stdin for `spock test` (`mode = drive`) / `spock trace drive`. */
export type DriveCommand =
  | Readonly<{ op: "reset"; run?: number; seed?: number; faults?: Readonly<Record<string, number>> }>
  | Readonly<{ op: "step"; action: string; args?: TraceArgs }>
  | Readonly<{ op: "quit" }>;

/** Outgoing JSON response on stdout for `spock test` (`mode = drive`) / `spock trace drive`. */
export type DriveResponse = Readonly<{ state: TraceState }> | Readonly<{ error: string }>;

/** Implementation callbacks for a `mode = drive` stdio driver. */
export interface DriveDriver {
  /** Reset the system under test and return the initial observed state. */
  reset(ctx: DriveResetContext): TraceState | Promise<TraceState>;
  /**
   * Execute one model-driven action and return the observed post-state.
   * `action` has any `"State::"` prefix stripped unless `stripActionPrefix: false`.
   * `rawAction` is always the original qualified action string from Spock.
   */
  step(action: string, args: TraceArgs, rawAction: string): TraceState | Promise<TraceState>;
  /** Optional cleanup callback invoked on `{"op":"quit"}`. */
  quit?(): void | Promise<void>;
}

/** Options for {@link createDriveHandler}. */
export type DriveHandlerOptions = Readonly<{
  /** Strip leading `"Type::"` prefix from `action` before calling `driver.step`. Defaults to `true`. */
  stripActionPrefix?: boolean | undefined;
}>;

/** Options for {@link runDrive}. */
export type DriveStdioOptions = DriveHandlerOptions &
  Readonly<{
    /** Input stream to read NDJSON commands from. Defaults to `process.stdin`. */
    input?: import("node:stream").Readable | undefined;
    /** Output stream to write NDJSON responses to. Defaults to `process.stdout`. */
    output?: import("node:stream").Writable | undefined;
    /** Call `process.exit(0)` after handling `{"op":"quit"}`. Defaults to `false`. */
    exitOnQuit?: boolean | undefined;
  }>;

/** Structural view of `@anomaly/tear`'s `HostCtx`. */
export interface TearHostCtxLike {
  readonly seed: bigint;
  readonly bug?: string | undefined;
  readonly services: Readonly<Record<string, string>>;
  readonly dataDir: string;
}

/** Structural view of a `@anomaly/tear/mbt` local `host({...})`. */
export interface TearHostLike<App = unknown, Action = unknown, Reply = unknown, Snap = unknown> {
  open(ctx: TearHostCtxLike): App | Promise<App>;
  act(app: App, action: Action, ctx: TearHostCtxLike): Reply | Promise<Reply>;
  observe?(app: App, ctx: TearHostCtxLike): Snap | Promise<Snap>;
  settle?(app: App, ctx: TearHostCtxLike): void | Promise<void>;
  close?(app: App, ctx: TearHostCtxLike): void | Promise<void>;
}

/** Options for {@link hostToDriveDriver} / {@link runHostDrive}. */
export type DriveHostOptions<App = unknown, Action = unknown, Snap = TraceState> = Readonly<{
  /** Optional bug name passed in `ctx.bug` (mirrors Tear's `--plant-bug`). */
  bug?: string | undefined;
  /** Map a Spock action name + args into the host's `Action` type. Defaults to the action string. */
  mapAction?: ((action: string, args: TraceArgs, rawAction: string) => Action) | undefined;
  /** Override state observation (defaults to `host.observe(app, ctx)`). */
  observe?: ((app: App, ctx: TearHostCtxLike) => TraceState | Promise<TraceState>) | undefined;
  /** Unused type anchor preserving Snap inference. */
  readonly _snap?: Snap | undefined;
}>;
