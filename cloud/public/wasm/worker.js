// Browser Web Worker running spock.wasm (validate, format, lint, check) off the main thread.
import init, { check, format, initSync, lint, validate } from "./spock.js";

let ready = false;

self.onmessageerror = () => {
  self.postMessage({
    type: "failed",
    message: "Failed to deserialize message sent to spock.wasm worker",
  });
};

self.onmessage = async ({ data }) => {
  if (!data || typeof data !== "object") {
    self.postMessage({
      type: "error",
      id: undefined,
      name: "InvalidMessageError",
      message: "Invalid message payload sent to spock.wasm worker",
      ms: 0,
    });
    return;
  }

  if (data.type === "init") {
    try {
      if (data.module) {
        initSync({ module: data.module });
      } else {
        await init({ module_or_path: new URL("./spock_wasm_bg.wasm", import.meta.url) });
      }
      ready = true;
      self.postMessage({ type: "ready" });
    } catch (error) {
      self.postMessage({ type: "failed", message: String(error?.message ?? error) });
    }
    return;
  }

  if (!ready) {
    self.postMessage({
      type: "error",
      id: data.id,
      name: "NotReadyError",
      message: "spock.wasm is still initializing",
      ms: 0,
    });
    return;
  }

  const started = performance.now();
  try {
    if (data.type === "validate") {
      const report = validate(data.source, { ...(data.options || {}), text: true });
      self.postMessage({ type: "result", id: data.id, result: report, ms: performance.now() - started });
      return;
    }
    if (data.type === "format") {
      const formatted = format(data.source);
      self.postMessage({ type: "result", id: data.id, result: formatted, ms: performance.now() - started });
      return;
    }
    if (data.type === "lint") {
      const report = lint(data.source, data.options || {});
      self.postMessage({ type: "result", id: data.id, result: report, ms: performance.now() - started });
      return;
    }
    if (data.type === "check") {
      const report = check(data.source, { ...(data.options || {}), text: true });
      self.postMessage({ type: "result", id: data.id, result: report, ms: performance.now() - started });
      return;
    }
    self.postMessage({
      type: "error",
      id: data.id,
      name: "UnknownMessageError",
      message: `Unknown worker message type: ${String(data.type)}`,
      ms: performance.now() - started,
    });
  } catch (error) {
    self.postMessage({
      type: "error",
      id: data.id,
      name: String(error?.name ?? "Error"),
      message: String(error?.message ?? error),
      ms: performance.now() - started,
    });
  }
};
