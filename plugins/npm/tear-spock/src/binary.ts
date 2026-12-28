import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { delimiter, dirname, join, resolve } from "node:path";
import type { FindBinaryOptions } from "./types.js";

const BUNDLED_TARGETS: Readonly<Record<string, string>> = {
  "darwin:arm64": "darwin-arm64/spock",
  "darwin:x64": "darwin-x64/spock",
  "linux:x64": "linux-x64/spock",
  "linux:arm64": "linux-arm64/spock",
  "win32:x64": "win32-x64/spock.exe",
};

/** Locate the native binary vendored inside `spock-cli` (not its Node wrapper). */
function bundledBinary(rootDir: string): string | null {
  const target = BUNDLED_TARGETS[`${process.platform}:${process.arch}`];
  if (target === undefined) return null;
  try {
    const pkg = createRequire(join(resolve(rootDir), "package.json")).resolve(
      "spock-cli/package.json",
    );
    const bin = join(dirname(pkg), "vendor", target);
    return existsSync(bin) ? bin : null;
  } catch {
    return null;
  }
}

function onPath(): string | null {
  const exe = process.platform === "win32" ? "spock.exe" : "spock";
  for (const dir of (process.env["PATH"] ?? "").split(delimiter)) {
    if (dir.length > 0 && existsSync(join(dir, exe))) return join(dir, exe);
  }
  return null;
}

/**
 * Locate the `spock` executable without executing it.
 *
 * Resolution order:
 * 1. `options.spockBin`
 * 2. `process.env.SPOCK_BIN`
 * 3. Native binary vendored inside `spock-cli` (resolved from `options.rootDir` / `process.cwd()`)
 * 4. `spock` on `PATH`
 */
export function findSpockBinary(options?: FindBinaryOptions | undefined): string | null {
  const explicit = options?.spockBin || process.env["SPOCK_BIN"];
  if (explicit) return existsSync(explicit) ? explicit : null;
  return bundledBinary(options?.rootDir ?? process.cwd()) ?? onPath();
}
