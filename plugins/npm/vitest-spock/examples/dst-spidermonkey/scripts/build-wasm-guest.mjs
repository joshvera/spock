import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const distDir = resolve(root, "dist");
const vendorDir = resolve(distDir, "vendor");
const vitestSpockDst = resolve(root, "../../dist/dst.js");

// 1. Compile TypeScript sources to ESM in `dist/`.
execFileSync("npx", ["tsc", "-p", "tsconfig.json"], { cwd: root, stdio: "inherit" });

// 2. Copy the zero-dependency `vitest-spock/dst` module into `dist/vendor/` so
//    SpiderMonkey (`starling.wasm`) can resolve it directly from `--vfs-dir=dist`.
mkdirSync(vendorDir, { recursive: true });
cpSync(vitestSpockDst, resolve(vendorDir, "vitest-spock-dst.js"));

// 3. Rewrite bare `"vitest-spock/dst"` imports in emitted `dist/*.js` to relative paths.
for (const entry of readdirSync(distDir)) {
  if (!entry.endsWith(".js")) continue;
  const filePath = resolve(distDir, entry);
  const src = readFileSync(filePath, "utf8");
  const rewritten = src.replaceAll('"vitest-spock/dst"', '"./vendor/vitest-spock-dst.js"');
  if (rewritten !== src) {
    writeFileSync(filePath, rewritten);
  }
}
