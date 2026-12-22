import { writeFileSync } from "node:fs";
import { resolve } from "node:path";

writeFileSync(resolve("dist/esm/package.json"), JSON.stringify({ type: "module" }, null, 2) + "\n");
writeFileSync(resolve("dist/cjs/package.json"), JSON.stringify({ type: "commonjs" }, null, 2) + "\n");
