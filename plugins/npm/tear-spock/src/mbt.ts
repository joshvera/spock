import { assertConforms, SpockConformanceError } from "./runner.js";
import { createSpockTrace } from "./trace.js";
import type {
  MappedAction,
  SpockRecorder,
  TearFailurePayload,
  TearTestLike,
  TearWorldLike,
  WithSpockOptions,
} from "./types.js";

type TestFailureCtor = new (failure: TearFailurePayload, phase?: string) => Error;

let cachedTestFailureCtor: TestFailureCtor | null | undefined;

async function loadTearTestFailureCtor(): Promise<TestFailureCtor | null> {
  if (cachedTestFailureCtor !== undefined) return cachedTestFailureCtor;
  try {
    const mod = (await import("@anomaly/tear/mbt")) as { TestFailure?: unknown };
    cachedTestFailureCtor =
      typeof mod.TestFailure === "function" ? (mod.TestFailure as TestFailureCtor) : null;
  } catch {
    cachedTestFailureCtor = null;
  }
  return cachedTestFailureCtor;
}

async function rethrowForTear(err: unknown): Promise<never> {
  if (err instanceof SpockConformanceError && err.failure !== undefined) {
    const TestFailure = await loadTearTestFailureCtor();
    if (TestFailure !== null) {
      const tf = new TestFailure(err.failure, "check");
      Object.assign(tf, {
        report: err.report,
        exitCode: err.exitCode,
        ndjson: err.ndjson,
        cause: err,
      });
      throw tf;
    }
  }
  throw err;
}

function normalizeMappedAction(
  mapped: MappedAction,
): { action: string; args: readonly unknown[] } | undefined {
  if (mapped === undefined) return undefined;
  if (typeof mapped === "string") {
    return { action: mapped, args: [] };
  }
  return { action: mapped.action, args: mapped.args ?? [] };
}

/**
 * Mirror Tear's `defaultAct` dispatch for process-host tests that omit `act` and emit
 * `{ <host>: action }`, `{ <service>: { call, part } }`, or `{ env: ... }`.
 */
function dispatchDefaultAct(w: TearWorldLike<any, any>, action: unknown): void {
  if (typeof action !== "object" || action === null || Array.isArray(action)) {
    throw new Error(
      "tear-spock: test omits `act`, so each chosen action must be an object with one host, service, or `env` key",
    );
  }
  const keys = Object.keys(action);
  if (keys.length !== 1) {
    throw new Error(
      `tear-spock: default act expects an object with one key, got [${keys.join(", ")}]`,
    );
  }
  const key = keys[0]!;
  const value = (action as Record<string, unknown>)[key];
  if (key in w.hosts) {
    w.hosts[key]!.send(value);
    return;
  }
  if (key in w.services) {
    const v = value as { call?: unknown; part?: unknown } | null;
    if (typeof v !== "object" || v === null || typeof v.call !== "string" || !("part" in v)) {
      throw new Error(`tear-spock: service "${key}" action must be { call, part }`);
    }
    w.services[key]!.reply(v.call, v.part);
    return;
  }
  if (key === "env") {
    const envAct = value as Record<string, unknown> | null;
    if (typeof envAct !== "object" || envAct === null || typeof envAct["kind"] !== "string") {
      throw new Error("tear-spock: env action must have a string `kind`");
    }
    switch (envAct["kind"]) {
      case "hold":
        w.env.hold(String(envAct["link"]));
        return;
      case "release":
        w.env.release(String(envAct["link"]));
        return;
      case "cut": {
        const pair = envAct["between"];
        if (Array.isArray(pair) && pair.length === 2) {
          w.env.cut(`${String(pair[0])}>${String(pair[1])}`);
        } else {
          w.env.cut(String(envAct["link"]));
        }
        return;
      }
      case "advance": {
        const by = envAct["by"] as { ms?: unknown } | undefined;
        w.env.advance(Number(by?.ms ?? envAct["ms"]));
        return;
      }
      case "restart":
        w.env.restart(String(envAct["host"]));
        return;
      case "evict":
        w.env.evict(String(envAct["node"]));
        return;
      default:
        throw new Error(`tear-spock: unsupported env action kind "${String(envAct["kind"])}"`);
    }
  }
  throw new Error(`tear-spock: action key "${key}" is neither a host, a service, nor env`);
}

/**
 * Wrap any `@anomaly/tear/mbt` `Test` so every trial's observed post-states are checked against
 * a `.spock` specification using `spock trace`.
 *
 * - Keeps zero extra fields in Tear's serialized `w.state`.
 * - Works with both local `host(...)` tests and process-host tests (`js()`, `cloudflare()`,
 *   `browser()`, `effectHost()`), as well as concurrent rounds (`concurrency >= 2`).
 * - Throws `SpockConformanceError` with a Tear-compatible `failure` payload on divergence or
 *   invariant violation so Tear shrinks the counterexample to the minimal step sequence and
 *   prints an exact `tpbt1_…` replay token.
 */
export function withSpock<
  Act = unknown,
  State = unknown,
  Snapshots = Record<string, unknown>,
  T extends TearTestLike<Act, State, Snapshots> = TearTestLike<Act, State, Snapshots>,
>(target: T, options: WithSpockOptions<Act, State, Snapshots>): T {
  let recorder: SpockRecorder = createSpockTrace();
  let lastObservedStep = -1;
  let pendingStep = -1;
  let pendingActions: Act[] = [];

  const needsActHook = options.action !== undefined || options.step !== undefined;

  const shouldValidate = (w: TearWorldLike<State, Snapshots>): boolean => {
    const mode = options.validate ?? "every-step";
    if (typeof mode === "function") return mode(w);
    if (mode === "end") {
      return target.maxSteps !== undefined ? w.step >= target.maxSteps : true;
    }
    return true;
  };

  const wrappedAct = needsActHook
    ? async (w: TearWorldLike<State, Snapshots>, act: Act): Promise<void> => {
        if (w.step !== pendingStep) {
          pendingStep = w.step;
          pendingActions = [];
        }
        pendingActions.push(act);
        if (target.act !== undefined) {
          await target.act(w, act);
        } else {
          dispatchDefaultAct(w, act);
        }
      }
    : target.act;

  const wrappedCheck = async (w: TearWorldLike<State, Snapshots>): Promise<void> => {
    if (target.check !== undefined) {
      await target.check(w);
    }

    const observed = options.observe(w);

    if (w.step === 0 || w.step <= lastObservedStep) {
      recorder = createSpockTrace();
      recorder.init(observed);
      lastObservedStep = w.step;
      pendingStep = -1;
      pendingActions = [];
    } else {
      const actionsForStep = pendingStep === w.step ? pendingActions : [];
      let label: { action: string; args: readonly unknown[] } | undefined;
      if (options.step !== undefined) {
        label = normalizeMappedAction(options.step(actionsForStep, w));
      } else if (options.action !== undefined && actionsForStep.length === 1) {
        label = normalizeMappedAction(options.action(actionsForStep[0]!, w));
      }

      if (label !== undefined) {
        recorder.step(observed, label.action, label.args);
      } else {
        recorder.step(observed);
      }
      lastObservedStep = w.step;
      pendingActions = [];
    }

    if (shouldValidate(w)) {
      try {
        await assertConforms(recorder, options);
      } catch (err) {
        await rethrowForTear(err);
      }
    }
  };

  return Object.freeze({
    ...target,
    ...(wrappedAct !== undefined ? { act: wrappedAct } : {}),
    check: wrappedCheck,
  }) as T;
}
