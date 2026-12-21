#!/usr/bin/env node
// Runs spock's wasm module on one spec, for parity.py, through js/spock.js. Prints the report
// as `spock check --json` or `spock trace --json` would, with as its `text` what `spock check`
// or `spock trace` would print, or what the call threw, and on stderr how long the call took
// and how big the module's memory was after it.
//   run.mjs check PKG SPEC MODEL MAX_DISTINCT
//   run.mjs trace PKG SPEC MODEL TRACE
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [what, pkg, spec, model, arg] = process.argv.slice(2);
const spock = await import(pathToFileURL(resolve(pkg, "spock.js")));
spock.initSync({ module: readFileSync(resolve(pkg, "spock_wasm_bg.wasm")) });
const source = readFileSync(spec, "utf8");
// Provide sibling .spock files via options.files so specs that `use` other modules run in wasm (#27).
function collectFiles(dir, files = {}) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) collectFiles(full, files);
    else if (entry.name.endsWith(".spock") && full !== spec) {
      files[full] = readFileSync(full, "utf8");
    }
  }
  return files;
}
const files = collectFiles(dirname(spec));
// The instance the call runs in. After a call that doesn't return, spock.js replaces it, and
// this still has the memory the call left.
const instance = spock.initSync();
const started = performance.now();
let report;
try {
  report =
    what === "check"
      ? spock.check(source, { path: spec, model, files, maxDistinct: Number(arg), text: true })
      : spock.trace(source, readFileSync(arg, "utf8"), {
          path: spec,
          tracePath: arg,
          model,
          files,
          text: true,
        });
} catch (error) {
  report = { thrown: `${error.name}: ${error.message}` };
}
const ms = performance.now() - started;
console.log(JSON.stringify(report));
// An instance's memory never shrinks, so this is the most the call used.
const memory = instance.memory.buffer.byteLength;
console.error(JSON.stringify({ ms, memory, renewed: spock.initSync() !== instance }));
