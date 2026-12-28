// spock in wasm, for JavaScript (RFD0011): check and trace, on an instance of the module that
// is replaced after any call that stops in a way the module didn't choose.
//
// A trap, or V8 running out of its own stack (a RangeError, as when a caller with little of
// it left calls the module), unwinds the module's frames without their epilogues, and leaves
// its memory as it was in the middle of the call: its stack pointer, its allocator, whatever
// else the call was changing. A later call on it could fail, or answer wrong. So after any
// exception but the module's own, a SpockError, which it throws having returned as it should,
// this makes a new instance before it rethrows, and no call runs until it has one. The
// bindings in spock_wasm.js refuse every call into an instance that wasn't replaced, until
// it is.
import init, {
  __wbg_reset_state as reset,
  TraceSession as RawTraceSession,
  check as checkText,
  format as formatText,
  initSync,
  lint as lintText,
  prove as proveText,
  trace as traceText,
  validate as validateText,
} from "./spock_wasm.js";

export { init as default, initSync };

/**
 * Checks a model of `source`, a `.spock` file's text, and returns the report
 * `spock check --json` prints. `options`: `path`, the spec's path in the report
 * (`spec.spock` unless given), `model`, which a spec with one model needn't name,
 * `maxDistinct`, and `text`, to add what `spock check` prints to the report as its `text`.
 * Use `{ symbolic: true, depth: 10 }` for bounded SMT checking instead of state exploration.
 */
export function check(source, options = {}) {
  return JSON.parse(guarded(() => checkText(source, JSON.stringify(options))));
}

/** Proves inductive safety properties with the built-in solver, as `spock prove --json`. */
export function prove(source, options = {}) {
  return JSON.parse(guarded(() => proveText(source, JSON.stringify(options))));
}

/**
 * Checks `trace`, JSON lines as `spock trace` reads them, against a model of `source`
 * (RFD0008), and returns the report `spock trace --json` prints. `options`: `path`,
 * `tracePath` (`trace.jsonl` unless given), `model`, `maxStates` and `text`.
 */
export function trace(source, trace, options = {}) {
  return JSON.parse(guarded(() => traceText(source, trace, JSON.stringify(options))));
}

/** Format a complete file as `spock fmt` does; invalid syntax throws a SpockError. */
export function format(source) {
  return guarded(() => formatText(source));
}

/** Parse and type-check `source` without exploring states; returns diagnostics and model names. */
export function validate(source, options = {}) {
  return JSON.parse(guarded(() => validateText(source, JSON.stringify(options))));
}

/** Run `spock lint` on a model of `source` (static or bounded state-space lints). */
export function lint(source, options = {}) {
  return JSON.parse(guarded(() => lintText(source, JSON.stringify(options))));
}

/**
 * Incremental trace-checking session for Durable Objects and long-lived workers (RFD0008, RFD0011).
 * Keeps the compiled model warm across `push` calls and supports `frontier()` / `TraceSession.reopen()`
 * so a Durable Object can survive isolate eviction in O(|frontier|) space and time.
 */
export class TraceSession {
  #inner;

  constructor(inner) {
    this.#inner = inner;
  }

  static open(source, options = {}) {
    const inner = guarded(() => RawTraceSession.open(source, JSON.stringify(options)));
    return new TraceSession(inner);
  }

  static reopen(source, snapshot, options = {}) {
    const snapText = typeof snapshot === "string" ? snapshot : JSON.stringify(snapshot);
    const inner = guarded(() => RawTraceSession.reopen(source, snapText, JSON.stringify(options)));
    return new TraceSession(inner);
  }

  push(event) {
    const line = typeof event === "string" ? event : JSON.stringify(event);
    return JSON.parse(guarded(() => this.#inner.push(line)));
  }

  behavior() {
    return JSON.parse(guarded(() => this.#inner.behavior()));
  }

  frontier() {
    return JSON.parse(guarded(() => this.#inner.frontier()));
  }

  matched() {
    return guarded(() => this.#inner.matched());
  }

  reset() {
    return guarded(() => this.#inner.reset());
  }

  free() {
    if (this.#inner) {
      this.#inner.free();
      this.#inner = null;
    }
  }
}

/** Whether the instance is one a call didn't return from: making a new one failed. */
let stale = false;

function guarded(call) {
  if (stale) renew();
  try {
    return call();
  } catch (error) {
    if (error?.name === "SpockError") throw error;
    stale = true;
    try {
      renew();
    } catch {
      // Out of stack or memory for a new instance, or not initialized: the next call
      // tries again before it runs, and throws if it can't.
    }
    throw explained(error);
  }
}

/**
 * What a call that ran out of the JavaScript engine's stack throws. The front end limits
 * nesting to 512 levels in wasm, which V8's and SpiderMonkey's stacks hold, and
 * JavaScriptCore's in a Worker doesn't: there calls nested 150 deep, and parentheses 300
 * deep, run out of it (RFD0011; the audit's P2-AZ).
 */
const OUT_OF_STACK =
  "spock ran out of the JavaScript engine's stack: the spec nests deeper than this engine " +
  "allows here (Safari's Workers allow less than Chrome's and Firefox's), or the caller had " +
  "used most of the stack. The module's instance has been replaced, so the next call can run " +
  "(RFD0011).";

/**
 * How the module's error for a check that ran out of its memory starts. The module's memory
 * stops at 2 GiB, and the module throws a plain Error from a message in its data, since it
 * can't allocate to make any other (RFD0011).
 */
const OUT_OF_MEMORY = "spock ran out of memory";

/**
 * `error`, or for the engine's own for running out of its stack, V8's and JavaScriptCore's
 * RangeError or SpiderMonkey's InternalError, a RangeError that says what spock was doing,
 * with `error` as its cause, and for the module's for running out of its memory, a RangeError
 * with its message, as JavaScript's own are. Near the end of the stack making one can throw
 * too: then `error`.
 */
function explained(error) {
  try {
    const outOfStack =
      (error instanceof RangeError || error?.name === "InternalError") &&
      /call stack|too much recursion/i.test(String(error.message));
    if (outOfStack) return new RangeError(OUT_OF_STACK, { cause: error });
    const outOfMemory = String(error?.message).startsWith(OUT_OF_MEMORY);
    return outOfMemory ? new RangeError(error.message, { cause: error }) : error;
  } catch {
    return error;
  }
}

function renew() {
  reset();
  stale = false;
}
