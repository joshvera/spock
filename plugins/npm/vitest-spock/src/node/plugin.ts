import { autoVerifyConsole } from "../auto.js";
import { registerSpockMatchers, registerSpockTransport } from "../matcher.js";
import { createNodeTransport, type NodeRunnerOptions } from "./runner.js";

export type SpockPluginOptions = NodeRunnerOptions &
  Readonly<{
    /**
     * When `true` alongside `spec`, automatically installs `autoVerifyConsole` in every
     * Vitest test so existing structured `console.log` JSON logs are checked against `spec`
     * with zero changes to app code or test bodies.
     */
    captureConsole?: boolean | undefined;
    /** `.spock` specification path used when `captureConsole` is enabled. */
    spec?: string | undefined;
    /** Optional model name inside `spec` used when `captureConsole` is enabled. */
    model?: string | undefined;
    /** Require every leaf action reachable from `model.next` across the suite. */
    requireAllActions?: boolean | undefined;
    /** Suite-level required action names checked in `afterAll`. */
    requireActions?: readonly string[] | undefined;
    /** Require every `State` field to be observed across the suite. */
    requireAllFields?: boolean | undefined;
    /** Suite-level required observed field names checked in `afterAll`. */
    requireFields?: readonly string[] | undefined;
    /** Suite-level maximum pure stutter observations checked in `afterAll`. */
    maxStutters?: number | undefined;
  }>;

function parseCsvEnv(value: string | undefined): string[] | undefined {
  if (value === undefined || value.trim().length === 0) return undefined;
  return value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

/**
 * Configure `vitest-spock` for a Node Vitest environment: registers the local `spock` CLI
 * transport and Vitest's `toConformTo` matcher. If `captureConsole` (or
 * `VITEST_SPOCK_CAPTURE_CONSOLE=1` + `VITEST_SPOCK_SPEC`) is set, also hooks `console`
 * automatically via [`autoVerifyConsole`].
 */
export function setupNodeSpock(options?: SpockPluginOptions | undefined): void {
  const rootDir = options?.rootDir ?? process.env["VITEST_SPOCK_ROOT"] ?? process.cwd();
  const spockBin = options?.spockBin ?? process.env["SPOCK_BIN"];
  const rawDaemon = process.env["VITEST_SPOCK_DAEMON"];
  const daemon =
    options?.daemon ??
    (rawDaemon === "1" || rawDaemon === "true"
      ? true
      : rawDaemon === "0" || rawDaemon === "false"
        ? false
        : undefined);
  const socket = options?.socket ?? process.env["VITEST_SPOCK_SOCKET"];
  registerSpockTransport(
    createNodeTransport({
      rootDir,
      root: options?.root,
      maxStates: options?.maxStates,
      spockBin,
      daemon,
      socket,
      onMissingBinary: options?.onMissingBinary,
      timeoutMs: options?.timeoutMs,
    }),
  );
  registerSpockMatchers();

  const autoCapture =
    options?.captureConsole ?? process.env["VITEST_SPOCK_CAPTURE_CONSOLE"] === "1";
  const spec = options?.spec ?? process.env["VITEST_SPOCK_SPEC"];
  if (autoCapture && spec !== undefined && spec.length > 0) {
    const rawMaxStutters = process.env["VITEST_SPOCK_MAX_STUTTERS"];
    const maxStutters =
      options?.maxStutters ??
      (rawMaxStutters !== undefined && rawMaxStutters.length > 0
        ? Number.parseInt(rawMaxStutters, 10)
        : undefined);
    autoVerifyConsole({
      spec,
      model: options?.model ?? process.env["VITEST_SPOCK_MODEL"],
      requireAllActions:
        options?.requireAllActions ?? process.env["VITEST_SPOCK_REQUIRE_ALL_ACTIONS"] === "1",
      requireActions:
        options?.requireActions ?? parseCsvEnv(process.env["VITEST_SPOCK_REQUIRE_ACTIONS"]),
      requireAllFields:
        options?.requireAllFields ?? process.env["VITEST_SPOCK_REQUIRE_ALL_FIELDS"] === "1",
      requireFields:
        options?.requireFields ?? parseCsvEnv(process.env["VITEST_SPOCK_REQUIRE_FIELDS"]),
      maxStutters: Number.isNaN(maxStutters) ? undefined : maxStutters,
      timeoutMs: options?.timeoutMs,
      onMissingBinary: options?.onMissingBinary,
    });
  }
}

/**
 * Minimal Vite/Vitest plugin for Node projects. Exports `VITEST_SPOCK_ROOT` (and `SPOCK_BIN`
 * / auto-capture settings when specified) and registers `vitest-spock/node/setup` in
 * `test.setupFiles`.
 */
export function spock(options?: SpockPluginOptions | undefined): {
  name: string;
  config(): Record<string, unknown>;
} {
  return {
    name: "vitest-spock",
    config() {
      const env: Record<string, string> = {};
      if (options?.rootDir) env["VITEST_SPOCK_ROOT"] = options.rootDir;
      if (options?.spockBin) env["SPOCK_BIN"] = options.spockBin;
      if (options?.daemon === true) env["VITEST_SPOCK_DAEMON"] = "1";
      else if (options?.daemon === false) env["VITEST_SPOCK_DAEMON"] = "0";
      if (options?.socket) env["VITEST_SPOCK_SOCKET"] = options.socket;
      if (options?.captureConsole) env["VITEST_SPOCK_CAPTURE_CONSOLE"] = "1";
      if (options?.spec) env["VITEST_SPOCK_SPEC"] = options.spec;
      if (options?.model) env["VITEST_SPOCK_MODEL"] = options.model;
      if (options?.requireAllActions) env["VITEST_SPOCK_REQUIRE_ALL_ACTIONS"] = "1";
      if (options?.requireActions && options.requireActions.length > 0) {
        env["VITEST_SPOCK_REQUIRE_ACTIONS"] = options.requireActions.join(",");
      }
      if (options?.requireAllFields) env["VITEST_SPOCK_REQUIRE_ALL_FIELDS"] = "1";
      if (options?.requireFields && options.requireFields.length > 0) {
        env["VITEST_SPOCK_REQUIRE_FIELDS"] = options.requireFields.join(",");
      }
      if (options?.maxStutters !== undefined) {
        env["VITEST_SPOCK_MAX_STUTTERS"] = String(options.maxStutters);
      }
      return {
        test: {
          env,
          setupFiles: ["vitest-spock/node/setup"],
        },
      };
    },
  };
}
