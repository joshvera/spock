// Run by spock-oracle --smt-wasm. Exercise the public package including its JS bindings.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const [pkg, path, model, depth] = process.argv.slice(1);
const { initSync, prove, check } = await import(pathToFileURL(join(pkg, "spock.js")));
initSync({ module: readFileSync(join(pkg, "spock_wasm_bg.wasm")) });

const source = readFileSync(path, "utf8");
const files = {};
// The oracle's ports import sibling specifications, including transitive imports.
if (/^\s*use\s/m.test(source)) {
  for (const entry of readdirSync(dirname(path), { withFileTypes: true })) {
    if (entry.isFile() && entry.name.endsWith(".spock")) {
      const sibling = join(dirname(path), entry.name);
      files[sibling] = readFileSync(sibling, "utf8");
    }
  }
}
console.log(JSON.stringify(prove(source, { path, model, files })));
console.log(JSON.stringify(check(source, { path, model, files, symbolic: true, depth: Number(depth) })));
