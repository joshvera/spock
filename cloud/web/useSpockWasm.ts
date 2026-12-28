import { useCallback, useEffect, useRef, useState } from "react";
import type { WasmCheckOutcome } from "./helpers.ts";

export type { WasmCheckOutcome };

export interface WasmDiagnostic {
  message: string;
  path: string;
  line: number;
  column: number;
  span: [number, number];
}

export interface WasmValidateReport {
  ok: boolean;
  models: string[];
  model?: string | null;
  diagnostics: WasmDiagnostic[];
  text?: string | null;
}

export interface WasmLintFinding {
  code: string;
  severity: string;
  class: string;
  message: string;
  location?: { file?: string; line?: number; column?: number };
  fix: string;
  verify: string;
  breaks: string[];
  measured?: unknown;
}

export interface WasmLintReport {
  ok: boolean;
  version?: number;
  spec?: string;
  model?: string;
  lints: WasmLintFinding[];
  diagnostics?: WasmDiagnostic[];
  text?: string | null;
}

export interface WasmCheckReport {
  ok?: boolean;
  verdict?: string;
  outcome?: WasmCheckOutcome;
  states?: number;
  distinct?: number;
  transitions?: number;
  depth?: number;
  seconds?: number;
  text?: string;
  error?: string;
  [key: string]: unknown;
}

export type WasmStatus = "loading" | "ready" | "error";

interface PendingCall {
  resolve: (value: { result: unknown; ms: number }) => void;
  reject: (err: Error) => void;
}

let cachedModulePromise: Promise<WebAssembly.Module | null> | null = null;

function loadWasmModule(): Promise<WebAssembly.Module | null> {
  if (!cachedModulePromise) {
    cachedModulePromise = (async () => {
      try {
        const res = await fetch("/wasm/spock_wasm_bg.wasm");
        if (!res.ok) {
          cachedModulePromise = null;
          return null;
        }
        if (typeof WebAssembly.compileStreaming === "function") {
          try {
            return await WebAssembly.compileStreaming(res.clone());
          } catch {
            // Fall through to arrayBuffer compile if MIME header differs
          }
        }
        return await WebAssembly.compile(await res.arrayBuffer());
      } catch {
        cachedModulePromise = null;
        return null;
      }
    })();
  }
  return cachedModulePromise;
}

export function useSpockWasm() {
  const [status, setStatus] = useState<WasmStatus>("loading");
  const [initError, setInitError] = useState<string | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const pendingRef = useRef<Map<number, PendingCall>>(new Map());
  const nextIdRef = useRef(1);
  const readyPromiseRef = useRef<Promise<void> | null>(null);
  const readyResolveRef = useRef<(() => void) | null>(null);
  const readyRejectRef = useRef<((e: Error) => void) | null>(null);

  const rejectAllPending = useCallback((err: Error) => {
    for (const [, p] of pendingRef.current) {
      p.reject(err);
    }
    pendingRef.current.clear();
  }, []);

  const spawnWorker = useCallback(() => {
    workerRef.current?.terminate();
    const cancelErr = new Error("cancelled");
    readyRejectRef.current?.(cancelErr);
    rejectAllPending(cancelErr);

    setStatus("loading");
    setInitError(null);
    const readyPromise = new Promise<void>((resolve, reject) => {
      readyResolveRef.current = resolve;
      readyRejectRef.current = reject;
    });
    readyPromise.catch(() => {});
    readyPromiseRef.current = readyPromise;

    const worker = new Worker("/wasm/worker.js", { type: "module" });
    workerRef.current = worker;

    worker.onmessage = (event) => {
      const msg = event.data as
        | { type: "ready" }
        | { type: "failed"; message: string }
        | { type: "result"; id: number; result: unknown; ms: number }
        | { type: "error"; id: number; name: string; message: string; ms: number };

      if (msg.type === "ready") {
        setStatus("ready");
        setInitError(null);
        readyResolveRef.current?.();
        return;
      }
      if (msg.type === "failed") {
        cachedModulePromise = null;
        setStatus("error");
        setInitError(msg.message);
        const err = new Error(msg.message);
        readyRejectRef.current?.(err);
        rejectAllPending(err);
        return;
      }
      const pending = pendingRef.current.get(msg.id);
      if (!pending) return;
      pendingRef.current.delete(msg.id);
      if (msg.type === "result") {
        pending.resolve({ result: msg.result, ms: msg.ms });
      } else {
        const err = new Error(msg.message);
        err.name = msg.name || "Error";
        pending.reject(err);
      }
    };

    worker.onerror = (ev) => {
      const msg = ev.message || "spock.wasm worker crashed";
      cachedModulePromise = null;
      setStatus("error");
      setInitError(msg);
      const err = new Error(msg);
      readyRejectRef.current?.(err);
      rejectAllPending(err);
    };

    worker.onmessageerror = () => {
      const msg = "spock.wasm worker failed to deserialize message";
      cachedModulePromise = null;
      setStatus("error");
      setInitError(msg);
      const err = new Error(msg);
      readyRejectRef.current?.(err);
      rejectAllPending(err);
    };

    void loadWasmModule().then((module) => {
      if (workerRef.current === worker) {
        worker.postMessage({ type: "init", module });
      }
    });
  }, [rejectAllPending]);

  useEffect(() => {
    spawnWorker();
    return () => {
      workerRef.current?.terminate();
      workerRef.current = null;
      const err = new Error("spock.wasm worker unmounted");
      readyRejectRef.current?.(err);
      rejectAllPending(err);
    };
  }, [spawnWorker, rejectAllPending]);

  const call = useCallback(
    async <T,>(
      type: "validate" | "format" | "lint" | "check",
      source: string,
      options?: Record<string, unknown>,
    ): Promise<{ result: T; ms: number }> => {
      if (readyPromiseRef.current) {
        await readyPromiseRef.current;
      }
      const worker = workerRef.current;
      if (!worker) throw new Error("spock.wasm worker is not initialized");
      const id = nextIdRef.current++;
      return new Promise<{ result: T; ms: number }>((resolve, reject) => {
        pendingRef.current.set(id, {
          resolve: resolve as (v: { result: unknown; ms: number }) => void,
          reject,
        });
        worker.postMessage({ type, id, source, options });
      });
    },
    [],
  );

  const validate = useCallback(
    (source: string, options?: { path?: string; model?: string }) =>
      call<WasmValidateReport>("validate", source, options),
    [call],
  );

  const format = useCallback(
    (source: string) => call<string>("format", source),
    [call],
  );

  const lint = useCallback(
    (
      source: string,
      options?: { path?: string; model?: string; noSearch?: boolean; maxDistinct?: number },
    ) => call<WasmLintReport>("lint", source, options),
    [call],
  );

  const check = useCallback(
    (source: string, options?: { path?: string; model?: string; maxDistinct?: number }) =>
      call<WasmCheckReport>("check", source, options),
    [call],
  );

  const cancel = useCallback(() => {
    spawnWorker();
  }, [spawnWorker]);

  return { status, initError, validate, format, lint, check, cancel };
}
