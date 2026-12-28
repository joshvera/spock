import {
  expectConforms as coreExpectConforms,
  type ExpectOptions,
  type Recorder,
  type TraceReport,
} from "spock-trace";
import { getJestSpockDefaults } from "./matcher.js";

/**
 * Scoped trace expectation for Jest tests, merging defaults from {@link configureJestSpock}.
 *
 * Automatically captures `diagnostics_channel`, `EventEmitter`/`ObservableV2`, structured logs,
 * or explicit recorder steps, cleans up all hooks on exit, and checks conformance with strict
 * coverage defaults (`requireAllActions`, `requireAllFields`, `maxStutters: 0`).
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
export function expectConforms(
  spec: string,
  modelOrOptions: string | ExpectOptions,
  optionsOrFn: ExpectOptions | ((rec: Recorder) => unknown | Promise<unknown>),
  maybeFn?: (rec: Recorder) => unknown | Promise<unknown>,
): Promise<TraceReport> {
  const defaults = getJestSpockDefaults();
  if (typeof modelOrOptions === "string") {
    if (typeof optionsOrFn === "function") {
      return coreExpectConforms(spec, { ...defaults, model: modelOrOptions }, optionsOrFn);
    }
    if (typeof maybeFn === "function") {
      return coreExpectConforms(
        spec,
        { ...defaults, ...optionsOrFn, model: optionsOrFn.model ?? modelOrOptions },
        maybeFn,
      );
    }
    throw new TypeError("jest-spock: expectConforms requires a callback function");
  }
  if (typeof optionsOrFn !== "function") {
    throw new TypeError("jest-spock: expectConforms requires a callback function");
  }
  return coreExpectConforms(spec, { ...defaults, ...modelOrOptions }, optionsOrFn);
}

type JestTestFn = ((name: string, fn: () => Promise<void>, timeout?: number) => void) & {
  only?: ((name: string, fn: () => Promise<void>, timeout?: number) => void) | undefined;
  skip?: ((name: string, fn: () => Promise<void>, timeout?: number) => void) | undefined;
  concurrent?: ((name: string, fn: () => Promise<void>, timeout?: number) => void) | undefined;
};

function resolveJestTest(): JestTestFn {
  const fn = (globalThis as unknown as { test?: JestTestFn | undefined }).test;
  if (typeof fn !== "function") {
    throw new Error("jest-spock: global `test` function is unavailable");
  }
  return fn;
}

function normalizeSpockTestOptions(modelOrOptions: string | ExpectOptions): ExpectOptions {
  return typeof modelOrOptions === "string" ? { model: modelOrOptions } : modelOrOptions;
}

export interface SpockTestFunction {
  (
    name: string,
    spec: string,
    modelOrOptions: string | ExpectOptions,
    fn: (rec: Recorder) => unknown | Promise<unknown>,
  ): void;
  only(
    name: string,
    spec: string,
    modelOrOptions: string | ExpectOptions,
    fn: (rec: Recorder) => unknown | Promise<unknown>,
  ): void;
  skip(
    name: string,
    spec: string,
    modelOrOptions: string | ExpectOptions,
    fn: (rec: Recorder) => unknown | Promise<unknown>,
  ): void;
  concurrent(
    name: string,
    spec: string,
    modelOrOptions: string | ExpectOptions,
    fn: (rec: Recorder) => unknown | Promise<unknown>,
  ): void;
}

/**
 * Convenience Jest test wrapper that creates a scoped Spock {@link Recorder} and verifies
 * conformance automatically at the end of the test with strict coverage defaults.
 */
export const spockTest: SpockTestFunction = Object.assign(
  function spockTestImpl(
    name: string,
    spec: string,
    modelOrOptions: string | ExpectOptions,
    fn: (rec: Recorder) => unknown | Promise<unknown>,
  ): void {
    const testFn = resolveJestTest();
    const opts = normalizeSpockTestOptions(modelOrOptions);
    testFn(name, async () => {
      await expectConforms(spec, opts, fn);
    });
  },
  {
    only(
      name: string,
      spec: string,
      modelOrOptions: string | ExpectOptions,
      fn: (rec: Recorder) => unknown | Promise<unknown>,
    ): void {
      const testFn = resolveJestTest();
      if (typeof testFn.only !== "function") {
        throw new Error("jest-spock: global `test.only` is unavailable");
      }
      const opts = normalizeSpockTestOptions(modelOrOptions);
      testFn.only(name, async () => {
        await expectConforms(spec, opts, fn);
      });
    },
    skip(
      name: string,
      spec: string,
      modelOrOptions: string | ExpectOptions,
      fn: (rec: Recorder) => unknown | Promise<unknown>,
    ): void {
      const testFn = resolveJestTest();
      if (typeof testFn.skip !== "function") {
        throw new Error("jest-spock: global `test.skip` is unavailable");
      }
      const opts = normalizeSpockTestOptions(modelOrOptions);
      testFn.skip(name, async () => {
        await expectConforms(spec, opts, fn);
      });
    },
    concurrent(
      name: string,
      spec: string,
      modelOrOptions: string | ExpectOptions,
      fn: (rec: Recorder) => unknown | Promise<unknown>,
    ): void {
      const testFn = resolveJestTest();
      if (typeof testFn.concurrent !== "function") {
        throw new Error("jest-spock: global `test.concurrent` is unavailable");
      }
      const opts = normalizeSpockTestOptions(modelOrOptions);
      testFn.concurrent(name, async () => {
        await expectConforms(spec, opts, fn);
      });
    },
  },
);
