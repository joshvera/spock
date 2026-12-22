// spock's wasm module in workerd, through the Worker in src/index.js: on every model in specs/,
// its reports must be the native build's, timings aside, as redteam/wasm/parity.py checks them
// in node (RFD0011). Needs the module built (crates/spock_wasm/build.sh) and the native build
// (`cargo gc build --release -p spock-cli`, or SPOCK=path).
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { promisify } from "node:util";
import { createTestHarness } from "wrangler";

/** The repository, where the native build runs, with the spec paths as it takes them. */
const ROOT = new URL("../../../../", import.meta.url).pathname;
const SPOCK = process.env.SPOCK ?? join(ROOT, "target/release/spock");
/**
 * The states a check stops at, `MAX_DISTINCT` if set: few enough that every model checks in
 * about 30 s, both ways, which finds 17 of the 28 counterexamples parity.py's 600,000 do.
 */
const MAX_DISTINCT = Number(process.env.MAX_DISTINCT ?? 2000);
/** What the module says of a spec that uses another, which it can't read. */
const NO_FILES = "the wasm build checks only the file it is given";
/** What differs from run to run, and between the two builds. */
const TIMING = new Set(["elapsed", "seconds", "time", "elapsed_ms", "duration"]);

const CONFIG = new URL("../wrangler.jsonc", import.meta.url).pathname;
const server = createTestHarness({ workers: [{ configPath: CONFIG }] });
before(() => server.listen());
after(() => server.close());

/** The Worker's answer to `body` at `path`: `{report}`, or `{thrown}`. */
async function worker(path, body) {
  const response = await server.getWorker().fetch(path, {
    method: "POST",
    body: JSON.stringify(body),
  });
  return response.json();
}

/** What native `spock args` prints: its stdout, or its stderr where stdout is empty. */
async function native(args) {
  try {
    const options = { cwd: ROOT, maxBuffer: 1 << 28 };
    const { stdout, stderr } = await promisify(execFile)(SPOCK, args, options);
    return stdout || stderr;
  } catch (error) {
    // Exit codes say what a check found (12 for an invariant, 14 for a trace that diverges).
    if (typeof error.code === "number") return error.stdout || error.stderr;
    throw error;
  }
}

/** `value` without its timings. */
function timeless(value) {
  if (Array.isArray(value)) return value.map(timeless);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.entries(value).filter(([k]) => !TIMING.has(k)).map(([k, v]) => [k, timeless(v)]),
  );
}

/** Each `[path, model]` of the specs in specs/, the path as the spock command takes it. */
function models() {
  const specs = readdirSync(join(ROOT, "specs")).filter((f) => f.endsWith(".spock")).sort();
  return specs.flatMap((file) => {
    const source = readFileSync(join(ROOT, "specs", file), "utf8");
    return [...source.matchAll(/^\s*model\s+([A-Za-z_]\w*)/gm)].map((m) => [`specs/${file}`, m[1]]);
  });
}

/** The traces made of a counterexample's steps: as they are, and reversed, as trace_diff.py's. */
function traces(steps) {
  const lines = (order) => order.map((s) => JSON.stringify(s)).join("\n") + "\n";
  return { trace: lines(steps), reversed: lines([...steps].reverse()) };
}

/** Every `.spock` file under `specs/` keyed by repo-relative path for `options.files` (#27). */
function allSpecFiles(dir = "specs", out = {}) {
  for (const entry of readdirSync(join(ROOT, dir), { withFileTypes: true })) {
    const rel = `${dir}/${entry.name}`;
    if (entry.isDirectory()) allSpecFiles(rel, out);
    else if (entry.name.endsWith(".spock")) out[rel] = readFileSync(join(ROOT, rel), "utf8");
  }
  return out;
}

test("every model checks in a Worker as natively, and so do traces of its counterexample", async () => {
  const dir = mkdtempSync(join(tmpdir(), "spock-workers-"));
  const specFiles = allSpecFiles();
  const counts = { same: 0, uses: 0, traces: 0 };
  for (const [path, model] of models()) {
    const source = readFileSync(join(ROOT, path), "utf8");
    const flags = ["--model", model, "--json", "--no-cache", "--workers", "1"];
    const capped = [...flags, "--max-distinct", `${MAX_DISTINCT}`];
    const want = JSON.parse(await native(["check", path, ...capped]));
    const options = { path, model, files: specFiles, maxDistinct: MAX_DISTINCT };
    const got = await worker("/check", { source, options });
    assert.ok(got.report, `${path} ${model} threw ${JSON.stringify(got.thrown)}`);
    const { outcome } = got.report;
    if (outcome.kind === "error" && outcome.message.includes(NO_FILES)) {
      counts.uses++;
      continue;
    }
    assert.deepEqual(timeless(got.report), timeless(want), `${path} --model ${model}`);
    counts.same++;
    for (const [kind, lines] of Object.entries(want.trace?.length ? traces(want.trace) : {})) {
      const file = join(dir, `${model}.${kind}.jsonl`);
      writeFileSync(file, lines);
      const wantTrace = JSON.parse(await native(["trace", path, file, "--model", model, "--json"]));
      const traceOptions = { path, tracePath: file, model, files: specFiles };
      const gotTrace = await worker("/trace", { source, trace: lines, options: traceOptions });
      const threw = JSON.stringify(gotTrace.thrown);
      assert.ok(gotTrace.report, `${path} ${model} ${kind} threw ${threw}`);
      assert.deepEqual(timeless(gotTrace.report), timeless(wantTrace), `${path} ${model} ${kind}`);
      counts.traces++;
    }
  }
  // Every model in specs/ (including those that `use` sibling modules via `options.files`)
  // must match the native build's report.
  assert.ok(counts.same > 130 && counts.uses === 0 && counts.traces > 20, JSON.stringify(counts));
  console.log(`# ${JSON.stringify(counts)}`);
  rmSync(dir, { recursive: true });
});

test("text is what the spock command prints, and options it can't read are a SpockError", async () => {
  const path = "specs/die_hard.spock";
  const source = readFileSync(join(ROOT, path), "utf8");
  const printed = await native(["check", path, "--no-cache", "--workers", "1"]);
  const got = await worker("/check", { source, options: { path, text: true } });
  const generated = (text) => text.replace(/generated in \S+ s/, "generated in T s");
  assert.equal(generated(got.report.text), generated(printed));
  const refused = await worker("/check", { source, options: { maxStates: 10 } });
  assert.equal(refused.thrown?.name, "SpockError");
  assert.match(refused.thrown.message, /unknown field `maxStates`/);
  // The instance stays: the next check answers.
  const again = await worker("/check", { source, options: { path } });
  assert.equal(again.report.outcome.kind, "invariant");
});
