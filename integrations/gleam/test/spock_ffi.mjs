import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

export function drop_credit() {
  const value = process.env.LEDGER_DROP_CREDIT ?? "0";
  if (value !== "0" && value !== "1") {
    throw new Error("LEDGER_DROP_CREDIT must be 0 or 1");
  }
  return value === "1";
}

export function run(input) {
  const child = spawnSync(
    process.env.SPOCK_BIN || "spock",
    [
      "trace", resolve("spec/stock_ledger.spock"), "-",
      "--model", "conserved", "--json", "--max-states", "100",
    ],
    {
      input,
      encoding: "utf8",
      shell: false,
      timeout: 5000,
      killSignal: "SIGKILL",
      maxBuffer: 64 * 1024,
    },
  );
  if (child.error) throw child.error;
  if (child.signal !== null || child.status === null) {
    throw new Error("spock did not finish: " + child.signal);
  }
  // JSON.parse is the runtime's JSON parser. Report assertions live in Gleam.
  // Missing/invalid JSON, spawn errors and timeouts cannot pass the bug test.
  return { status: child.status, report: JSON.parse(child.stdout) };
}
