// Run from the repository root with Node on Linux. Build the CLI and Wasm package first.
// Usage: node redteam/wasm/timing.mjs PATH_TO_SPOCK PKG_DIR OUTPUT.json
import { readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { loadavg, cpus } from "node:os";
import { strict as assert } from "node:assert";
import { pathToFileURL } from "node:url";

const [native, pkg, output] = process.argv.slice(2);
const { check, initSync } = await import(pathToFileURL(pkg + "/spock.js"));
const module = readFileSync(pkg + "/spock_wasm_bg.wasm");
initSync({ module });
const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");
const read = (file) => readFileSync(file, "utf8").trim();
const models = [
  ["token_ring", "six"],
  ["acp_sb", "valid"],
  ["dijkstra_mutex", "three"],
  ["huang", "five"],
  ["simple_regular", "eight"],
  ["multi_paxos", "small"],
  ["btree", "mc"],
];

// Sample the allowed logical CPUs and select the least busy physical core.
function ranges(list) {
  return list.split(",").flatMap((part) => {
    const [lo, hi = lo] = part.split("-").map(Number);
    return Array.from({ length: hi - lo + 1 }, (_, i) => lo + i);
  });
}

function busy() {
  const result = new Map();
  for (const row of read("/proc/stat").split("\n")) {
    const m = row.match(/^cpu(\d+) +(.*)$/);
    if (!m) continue;
    const [user, nice, system, , , irq, soft, steal] = m[2].split(/ +/).map(Number);
    result.set(Number(m[1]), user + nice + system + irq + soft + steal);
  }
  return result;
}

const allowed = ranges(read("/proc/self/status").match(/Cpus_allowed_list:\s*(\S+)/)[1]);
const before = busy();
await new Promise((resolve) => setTimeout(resolve, 2200));
const after = busy();
const candidates = allowed.map((cpu) => {
  const threads = ranges(read(`/sys/devices/system/cpu/cpu${cpu}/topology/thread_siblings_list`));
  const cost = threads.reduce((n, t) => n + after.get(t) - before.get(t), 0);
  return { cpu, threads, cost };
});
const { cpu, threads } = candidates.sort((a, b) => a.cost - b.cost)[0];
execFileSync("taskset", ["-apc", String(cpu), String(process.pid)]);
const data = {
  revision: execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim(),
  cpu, threads, model: cpus()[0].model, node: process.version, load: loadavg(),
  hz: Number(execFileSync("getconf", ["CLK_TCK"])),
  sha256: digest(module), nativeSha256: digest(readFileSync(native)), runs: [],
};

for (const [spec, model] of models) {
  const path = `specs/${spec}.spock`;
  const source = readFileSync(path, "utf8");
  let reference;
  function run(mode) {
    const startTicks = busy();
    const start = performance.now();
    const report = mode === "v8"
      ? check(source, { model, path })
      : JSON.parse(execFileSync(native, [
        "check", path, "--model", model, "--workers", "1", "--json",
        "--no-cache", "--no-config", "--ignore-expect",
      ], { env: { ...process.env, SPOCK_VM: mode === "vm" ? "1" : "0" }, encoding: "utf8" }));
    const wallMs = performance.now() - start;
    const stopTicks = busy();
    const elapsed = (i) => stopTicks.get(i) - startTicks.get(i);
    const { seconds, expected, expectation_matched, passed, ...result } = report;
    reference ??= result;
    assert.deepEqual(result, reference);
    assert.equal(result.outcome.kind, "ok");
    assert.ok(seconds > 0);
    return {
      mode, seconds, wallMs, cpuTicks: elapsed(cpu),
      siblingTicks: threads.reduce((n, i) => i === cpu ? n : n + elapsed(i), 0),
      load1: loadavg()[0],
    };
  }

  const order = ["jit", "vm", "v8"];
  for (const mode of order) run(mode);
  const { distinct, generated, depth } = reference;
  const measurements = [];
  for (let round = 0; round < 3; round++) {
    for (const mode of order) measurements.push(run(mode));
    order.push(order.shift());
  }
  data.runs.push({ path, model, distinct, generated, depth, measurements });
  data.loadEnd = loadavg();
  writeFileSync(output, JSON.stringify(data, null, 2) + "\n");
  console.log(path, model, distinct, data.loadEnd[0]);
}
