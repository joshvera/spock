import { AsyncLocalStorage } from "node:async_hooks";
import * as diagnosticsChannel from "node:diagnostics_channel";
import {
  captureConsole as rawCaptureConsole,
  createOtelSpanProcessor as rawCreateOtelSpanProcessor,
  defaultRecordMapper,
  tryExtractLogObject,
} from "./adapters.js";
import { assertConforms as runAssertConforms, checkTrace as runCheckTrace } from "./runner.js";
import { isPlainObject, sanitizeState } from "./sanitize.js";
import { createTrace } from "./trace.js";
import type {
  AsyncIsolationMode,
  ChannelMapper,
  ChannelSubscription,
  ConformOptions,
  ConsoleCapture,
  ConsoleCaptureOptions,
  EventLineHandler,
  EventSourceLike,
  ExpectOptions,
  OtelProcessorOptions,
  OtelSpanProcessor,
  Recorder,
  RecorderLoggerOptions,
  RecorderOptions,
  StructuredLogger,
  Trace,
  TraceArgs,
  TraceLine,
  TraceReport,
  TraceState,
} from "./types.js";

const recorderStorage = new AsyncLocalStorage<Recorder>();

/** Return the active {@link Recorder} for the current async execution context, if any. */
export function getActiveRecorder(): Recorder | undefined {
  return recorderStorage.getStore();
}

function attachEvent(
  emitter: EventSourceLike,
  event: string,
  listener: (...args: any[]) => void,
): () => void {
  if ("on" in emitter && typeof emitter.on === "function" && "off" in emitter && typeof emitter.off === "function") {
    emitter.on(event, listener);
    return () => {
      emitter.off(event, listener);
    };
  }
  if (
    "addListener" in emitter &&
    typeof emitter.addListener === "function" &&
    "removeListener" in emitter &&
    typeof emitter.removeListener === "function"
  ) {
    emitter.addListener(event, listener);
    return () => {
      emitter.removeListener(event, listener);
    };
  }
  if (
    "addEventListener" in emitter &&
    typeof emitter.addEventListener === "function" &&
    "removeEventListener" in emitter &&
    typeof emitter.removeEventListener === "function"
  ) {
    emitter.addEventListener(event, listener);
    return () => {
      emitter.removeEventListener(event, listener);
    };
  }
  throw new TypeError(
    "spock-trace: emitter must implement on/off, addListener/removeListener, or addEventListener/removeEventListener",
  );
}

class SpockRecorder implements Recorder {
  readonly trace: Trace;
  readonly #actionsOnly: boolean;
  readonly #isolateAsync: AsyncIsolationMode;
  readonly #cleanups: Array<() => void> = [];
  #closed = false;

  constructor(options?: RecorderOptions | undefined) {
    this.trace = createTrace();
    this.#actionsOnly = options?.fields === false;
    this.#isolateAsync = options?.isolateAsync ?? "auto";

    if (options?.init !== undefined) {
      this.init(options.init);
    }

    if (options?.channel !== undefined) {
      if (typeof options.channel === "string") {
        this.subscribeChannel(options.channel, options.channelMapper);
      } else {
        this.subscribeChannel(options.channel.name, options.channel.map ?? options.channelMapper);
      }
    }
    if (options?.channels !== undefined) {
      this.subscribeChannels(options.channels, options.channelMapper);
    }
  }

  get length(): number {
    return this.trace.length;
  }

  get closed(): boolean {
    return this.#closed;
  }

  #normalizeState(state: TraceState | undefined): TraceState {
    if (this.#actionsOnly || state === undefined) return {};
    return state;
  }

  init(state?: TraceState | undefined): this {
    if (this.#closed) return this;
    this.trace.init(this.#normalizeState(state));
    return this;
  }

  step(action: string, state?: TraceState | undefined, args?: TraceArgs | undefined): this {
    if (this.#closed) return this;
    this.trace.step(action, this.#normalizeState(state), args);
    return this;
  }

  observe(state?: TraceState | undefined): this {
    if (this.#closed) return this;
    this.trace.observe(this.#normalizeState(state));
    return this;
  }

  record(line: TraceLine): this {
    if (this.#closed) return this;
    if (this.#actionsOnly) {
      const next: { action?: string; args?: TraceArgs; state: TraceState } = { state: {} };
      if (line.action !== undefined) next.action = line.action;
      if (line.args !== undefined) next.args = line.args;
      this.trace.push(next);
    } else {
      this.trace.push(line);
    }
    return this;
  }

  #shouldAcceptChannelEvent(): boolean {
    if (this.#closed) return false;
    if (this.#isolateAsync === false) return true;
    const active = recorderStorage.getStore();
    if (this.#isolateAsync === "strict") {
      return active === this;
    }
    // "auto": isolate from other active recorders, while still capturing detached
    // server/timer callbacks fired outside any expectConforms async context.
    return active === undefined || active === this;
  }

  subscribeChannel(channelName: string, mapper?: ChannelMapper | undefined): () => void {
    const handler = (message: unknown, name: string | symbol): void => {
      if (!this.#shouldAcceptChannelEvent()) return;
      const nameStr = typeof name === "string" ? name : String(name);
      if (mapper !== undefined) {
        const mapped = mapper(message, nameStr);
        if (mapped !== null && mapped !== undefined) {
          this.record(mapped);
        }
        return;
      }
      if (isPlainObject(message)) {
        const mapped = defaultRecordMapper(message, { fields: !this.#actionsOnly });
        if (mapped !== null) {
          this.record(mapped);
        }
      }
    };

    diagnosticsChannel.subscribe(channelName, handler);
    let active = true;
    const unsubscribe = (): void => {
      if (!active) return;
      active = false;
      diagnosticsChannel.unsubscribe(channelName, handler);
    };
    this.#cleanups.push(unsubscribe);
    return unsubscribe;
  }

  subscribeChannels(
    channels:
      | readonly (string | ChannelSubscription)[]
      | Readonly<Record<string, ChannelMapper>>,
    defaultMapper?: ChannelMapper | undefined,
  ): () => void {
    const unsubs: Array<() => void> = [];
    if (Array.isArray(channels)) {
      for (const sub of channels) {
        if (typeof sub === "string") {
          unsubs.push(this.subscribeChannel(sub, defaultMapper));
        } else {
          unsubs.push(this.subscribeChannel(sub.name, sub.map ?? defaultMapper));
        }
      }
    } else {
      for (const [name, mapper] of Object.entries(channels)) {
        unsubs.push(this.subscribeChannel(name, mapper));
      }
    }
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      for (const fn of unsubs) fn();
    };
  }

  observeEmitter(
    emitter: EventSourceLike,
    handlers: Readonly<Record<string, EventLineHandler>>,
  ): () => void;
  observeEmitter(
    emitter: EventSourceLike,
    events: readonly string[],
    mapper?: ((event: string, ...args: any[]) => TraceLine | null | undefined | void) | undefined,
  ): () => void;
  observeEmitter(
    emitter: EventSourceLike,
    handlersOrEvents: Readonly<Record<string, EventLineHandler>> | readonly string[],
    mapper?: ((event: string, ...args: any[]) => TraceLine | null | undefined | void) | undefined,
  ): () => void {
    const unsubs: Array<() => void> = [];

    if (Array.isArray(handlersOrEvents)) {
      for (const event of handlersOrEvents) {
        const listener = (...args: unknown[]): void => {
          if (this.#closed) return;
          if (mapper !== undefined) {
            const mapped = mapper(event, ...args);
            if (mapped !== null && mapped !== undefined) {
              this.record(mapped);
            }
            return;
          }
          // Default convention: event name is the action (or "init" / "observe"),
          // and the first object argument carries the observed state.
          const firstObj = args.find((a) => typeof a === "object" && a !== null && !Array.isArray(a));
          const state = this.#actionsOnly
            ? {}
            : firstObj !== undefined
              ? sanitizeState(firstObj)
              : {};
          if (event === "init") {
            if (this.trace.length === 0) {
              this.init(state);
            } else {
              this.observe(state);
            }
          } else if (event === "observe") {
            this.observe(state);
          } else {
            this.step(event, state);
          }
        };
        unsubs.push(attachEvent(emitter, event, listener));
      }
    } else {
      for (const [event, handler] of Object.entries(handlersOrEvents)) {
        const listener = (...args: unknown[]): void => {
          if (this.#closed) return;
          const mapped = handler(...args);
          if (mapped !== null && mapped !== undefined) {
            this.record(mapped);
          }
        };
        unsubs.push(attachEvent(emitter, event, listener));
      }
    }

    let active = true;
    const unsubscribe = (): void => {
      if (!active) return;
      active = false;
      for (const fn of unsubs) fn();
    };
    this.#cleanups.push(unsubscribe);
    return unsubscribe;
  }

  logger(options?: RecorderLoggerOptions | undefined): StructuredLogger {
    const makeLogger = (bindings: TraceState): StructuredLogger => {
      const emit = (...args: unknown[]): void => {
        if (this.#closed) return;
        const extracted = tryExtractLogObject(args);
        if (extracted === null) {
          // Support bare `log.info("reserve")` when bindings hold state or action-only mode is used
          if (typeof args[0] === "string" && args[0].length > 0) {
            const merged = { action: args[0], ...bindings };
            const mapped = options?.mapper
              ? options.mapper(merged)
              : defaultRecordMapper(merged, { fields: !this.#actionsOnly });
            if (mapped !== null && mapped !== undefined) {
              this.record(mapped);
            }
          }
          return;
        }
        const merged = { ...bindings, ...extracted };
        const mapped = options?.mapper
          ? options.mapper(merged)
          : defaultRecordMapper(merged, { fields: !this.#actionsOnly });
        if (mapped !== null && mapped !== undefined) {
          this.record(mapped);
        }
      };

      return {
        debug: emit,
        info: emit,
        log: emit,
        warn: emit,
        error: emit,
        child(extra: TraceState): StructuredLogger {
          return makeLogger({ ...bindings, ...sanitizeState(extra) });
        },
      };
    };

    return makeLogger(options?.bindings ? sanitizeState(options.bindings) : {});
  }

  captureConsole(options?: Omit<ConsoleCaptureOptions, "target"> | undefined): ConsoleCapture {
    const cap = rawCaptureConsole({
      ...options,
      fields: options?.fields ?? !this.#actionsOnly,
      target: this,
    });
    this.#cleanups.push(() => cap.restore());
    return cap;
  }

  otelSpanProcessor(options?: Omit<OtelProcessorOptions, "target"> | undefined): OtelSpanProcessor {
    return rawCreateOtelSpanProcessor({
      ...options,
      fields: options?.fields ?? !this.#actionsOnly,
      target: this,
    });
  }

  onCleanup(fn: () => void): void {
    this.#cleanups.push(fn);
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    const cleanups = this.#cleanups.splice(0, this.#cleanups.length);
    for (let i = cleanups.length - 1; i >= 0; i -= 1) {
      cleanups[i]?.();
    }
  }

  async check(
    spec: string,
    options?: ConformOptions | undefined,
  ): Promise<{ report: TraceReport; exitCode: number }> {
    const merged: ConformOptions =
      this.#actionsOnly && options?.fields === undefined
        ? { ...options, fields: false }
        : (options ?? {});
    return runCheckTrace(this.trace, spec, merged);
  }

  async assertConforms(
    spec: string,
    options?: ConformOptions | undefined,
  ): Promise<TraceReport> {
    const merged: ConformOptions =
      this.#actionsOnly && options?.fields === undefined
        ? { ...options, fields: false }
        : (options ?? {});
    return runAssertConforms(this.trace, spec, merged);
  }

  [Symbol.dispose](): void {
    this.close();
  }
}

/** Create a lifecycle-managed {@link Recorder} for collecting traces via hooks or explicit calls. */
export function createRecorder(options?: RecorderOptions | undefined): Recorder {
  return new SpockRecorder(options);
}

/**
 * Run `fn(rec)` inside an `AsyncLocalStorage`-isolated Spock recording scope, clean up all
 * attached channels/emitters/hooks automatically, and verify the resulting trace against `spec`
 * with strict coverage defaults (`requireAllActions`, `requireAllFields`, `maxStutters: 0`).
 *
 * If `fn` throws, cleanup still runs and the original error is rethrown without running Spock.
 */
export function expectConforms(
  spec: string,
  options: ExpectOptions,
  fn: (rec: Recorder) => unknown | Promise<unknown>,
): Promise<TraceReport>;
export function expectConforms(
  spec: string,
  model: string,
  fn: (rec: Recorder) => unknown | Promise<unknown>,
): Promise<TraceReport>;
export function expectConforms(
  spec: string,
  model: string,
  options: ExpectOptions,
  fn: (rec: Recorder) => unknown | Promise<unknown>,
): Promise<TraceReport>;
export async function expectConforms(
  spec: string,
  modelOrOptions: string | ExpectOptions,
  optionsOrFn: ExpectOptions | ((rec: Recorder) => unknown | Promise<unknown>),
  maybeFn?: (rec: Recorder) => unknown | Promise<unknown>,
): Promise<TraceReport> {
  let opts: ExpectOptions;
  let fn: (rec: Recorder) => unknown | Promise<unknown>;

  if (typeof modelOrOptions === "string") {
    if (typeof optionsOrFn === "function") {
      opts = { model: modelOrOptions };
      fn = optionsOrFn;
    } else if (typeof maybeFn === "function") {
      opts = { ...optionsOrFn, model: optionsOrFn.model ?? modelOrOptions };
      fn = maybeFn;
    } else {
      throw new TypeError("spock-trace: expectConforms requires a callback function");
    }
  } else {
    if (typeof optionsOrFn !== "function") {
      throw new TypeError("spock-trace: expectConforms requires a callback function");
    }
    opts = modelOrOptions;
    fn = optionsOrFn;
  }

  const rec = createRecorder(opts);
  let bodyFailed = false;
  try {
    await recorderStorage.run(rec, async () => {
      await fn(rec);
    });
  } catch (err) {
    bodyFailed = true;
    throw err;
  } finally {
    rec.close();
  }

  if (bodyFailed) {
    // Unreachable (re-thrown above), kept for clarity.
    throw new Error("spock-trace: unexpected control flow");
  }

  return rec.assertConforms(spec, opts);
}
