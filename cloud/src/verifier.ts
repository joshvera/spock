// Pure mechanical 2-commit patch policy validator (zero cloudflare:workers imports;
// shared across Worker, MCP, VerifierSandbox container, and Node regression tests).

import { sha256Hex } from "./protocol.ts";

export const MAX_REPRO_PATCH_BYTES = 2 * 1024 * 1024;
export const MAX_FIX_PATCH_BYTES = 4 * 1024 * 1024;
export const MAX_CMD_LENGTH = 2048;

export const SAFE_BUG_SLUG = /^[a-z0-9][a-z0-9._-]{0,79}$/;

export interface ParsedDiff {
  readonly files: string[];
  readonly addedLines: string[];
  readonly hasSymlinkMode: boolean;
  readonly hasBinaryPatch: boolean;
  readonly invalidPath?: string;
}

function normalizeDiffPath(raw: string, stripPrefix: boolean): string | null {
  const trimmed = raw.trim().replace(/^"|"$/g, "");
  if (trimmed === "/dev/null") return null;
  const stripped = stripPrefix ? trimmed.replace(/^[ab]\//, "") : trimmed;
  if (
    !stripped ||
    stripped.startsWith("/") ||
    stripped.endsWith("/") ||
    stripped.includes("\0") ||
    stripped.includes("\\")
  ) {
    return "__INVALID__:" + raw;
  }
  const parts = stripped.split("/");
  if (parts.some((p) => p.length === 0 || p === "." || p === ".." || p.toLowerCase() === ".git")) {
    return "__INVALID__:" + raw;
  }
  return stripped;
}

export function parseUnifiedDiff(patchText: string): ParsedDiff {
  const files = new Set<string>();
  const addedLines: string[] = [];
  let hasSymlinkMode = false;
  let hasBinaryPatch = false;
  let invalidPath: string | undefined;

  let oldRemaining = 0;
  let newRemaining = 0;
  const lines = patchText.split(/\r?\n/);
  for (const line of lines) {
    if (oldRemaining > 0 || newRemaining > 0) {
      if (line === "\\ No newline at end of file") {
        continue;
      }
      if (line.startsWith("+") && newRemaining > 0) {
        addedLines.push(line.slice(1));
        newRemaining -= 1;
        continue;
      }
      if (line.startsWith("-") && oldRemaining > 0) {
        oldRemaining -= 1;
        continue;
      }
      if ((line.startsWith(" ") || line === "") && oldRemaining > 0 && newRemaining > 0) {
        oldRemaining -= 1;
        newRemaining -= 1;
        continue;
      }
      // Unexpected non-hunk line terminates current hunk so subsequent headers are parsed.
      oldRemaining = 0;
      newRemaining = 0;
    }

    const hunkMatch = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
    if (hunkMatch) {
      oldRemaining = hunkMatch[2] !== undefined ? Number(hunkMatch[2]) : 1;
      newRemaining = hunkMatch[4] !== undefined ? Number(hunkMatch[4]) : 1;
      continue;
    }
    if (line.startsWith("diff --git ")) {
      const m = /^diff --git\s+(?:"?a\/(.+?)"?)\s+(?:"?b\/(.+?)"?)$/.exec(line);
      if (!m) {
        invalidPath = line;
        continue;
      }
      for (const p of [m[1], m[2]]) {
        const norm = normalizeDiffPath(p, false);
        if (norm?.startsWith("__INVALID__:")) {
          invalidPath = norm.slice("__INVALID__:".length);
        } else if (norm) {
          files.add(norm);
        }
      }
      continue;
    }
    if (
      line.startsWith("rename from ") ||
      line.startsWith("rename to ") ||
      line.startsWith("copy from ") ||
      line.startsWith("copy to ")
    ) {
      const rawPath = line.replace(/^(?:rename|copy) (?:from|to) /, "");
      const norm = normalizeDiffPath(rawPath, false);
      if (norm?.startsWith("__INVALID__:")) {
        invalidPath = norm.slice("__INVALID__:".length);
      } else if (norm) {
        files.add(norm);
      }
      continue;
    }
    if (line.startsWith("new file mode 120") || line.startsWith("old mode 120") || line.startsWith("new mode 120")) {
      hasSymlinkMode = true;
      continue;
    }
    if (line === "GIT binary patch" || /^Binary files .+ differ$/.test(line)) {
      hasBinaryPatch = true;
      continue;
    }
    if (line.startsWith("+++ ") || line.startsWith("--- ")) {
      const rawPath = line.slice(4).split("\t")[0] ?? "";
      const norm = normalizeDiffPath(rawPath, true);
      if (norm?.startsWith("__INVALID__:")) {
        invalidPath = norm.slice("__INVALID__:".length);
      } else if (norm) {
        files.add(norm);
      }
      continue;
    }
  }

  return {
    files: Array.from(files).sort(),
    addedLines,
    hasSymlinkMode,
    hasBinaryPatch,
    ...(invalidPath ? { invalidPath } : {}),
  };
}

const TEST_DIR_SEGMENTS = new Set([
  "test",
  "tests",
  "__tests__",
  "spec",
  "specs",
  "testing",
  "e2e",
  "integration_tests",
  "unit_tests",
]);

/**
 * Determine whether a repository-relative path is a test file (across Rust, Go, JS/TS, Python, Ruby, BEAM).
 */
export function isTestFilePath(relPath: string): boolean {
  const parts = relPath.split("/").filter(Boolean);
  if (parts.length === 0) return false;
  for (let i = 0; i < parts.length - 1; i++) {
    if (TEST_DIR_SEGMENTS.has(parts[i].toLowerCase())) return true;
  }
  const file = parts[parts.length - 1].toLowerCase();
  return (
    /^test_/.test(file) ||
    /_test\.[a-z0-9]+$/.test(file) ||
    /_tests\.[a-z0-9]+$/.test(file) ||
    /_spec\.[a-z0-9]+$/.test(file) ||
    /\.test\.[a-z0-9]+$/.test(file) ||
    /\.spec\.[a-z0-9]+$/.test(file) ||
    file === "tests.rs" ||
    file === "test.py" ||
    file === "test.rb" ||
    file === "test.js" ||
    file === "test.mjs" ||
    file === "test.ts"
  );
}

const SPOCK_REF_RE = /(?:\bspock\b|spock[_.-]|_spock\b|spock\.ctl)/i;

export function findSpockReferenceInAddedLines(addedLines: readonly string[]): string | null {
  for (const line of addedLines) {
    if (SPOCK_REF_RE.test(line)) {
      return line.trim().slice(0, 120);
    }
  }
  return null;
}

export type PatchPolicyResult =
  | { readonly ok: true; readonly reproFiles: string[]; readonly fixFiles: string[] }
  | { readonly ok: false; readonly reason: string };

const WORKFLOW_FILE_RE = /^\.github\/workflows\//i;

/**
 * Mechanical static policy gate for 2-commit findings:
 * 1. `01-repro.patch` must be a valid non-empty unified diff touching ONLY test files with ZERO Spock references.
 * 2. `02-fix.patch` must be a valid non-empty unified diff touching ZERO files modified by `01-repro.patch` and ZERO Spock references.
 * 3. Neither patch may contain path traversal, `.git` edits, `.github/workflows/` edits, symlinks, or binary payloads.
 */
export function validateTwoCommitPatches(
  reproPatch: string,
  fixPatch: string,
  reproCmd: string,
  suiteCmd?: string | null,
  lintCmd?: string | null,
  dstVerifyCmd?: string | null,
): PatchPolicyResult {
  if (typeof reproPatch !== "string" || !reproPatch.trim()) {
    return { ok: false, reason: "01-repro.patch must be non-empty" };
  }
  if (reproPatch.length > MAX_REPRO_PATCH_BYTES) {
    return { ok: false, reason: `01-repro.patch exceeds ${MAX_REPRO_PATCH_BYTES} bytes` };
  }
  if (typeof fixPatch !== "string" || !fixPatch.trim()) {
    return { ok: false, reason: "02-fix.patch must be non-empty" };
  }
  if (fixPatch.length > MAX_FIX_PATCH_BYTES) {
    return { ok: false, reason: `02-fix.patch exceeds ${MAX_FIX_PATCH_BYTES} bytes` };
  }
  if (typeof reproCmd !== "string" || !reproCmd.trim() || reproCmd.length > MAX_CMD_LENGTH) {
    return { ok: false, reason: `repro_cmd must be 1..${MAX_CMD_LENGTH} characters` };
  }
  if (suiteCmd !== undefined && suiteCmd !== null) {
    if (typeof suiteCmd !== "string") {
      return { ok: false, reason: "suite_cmd must be a string" };
    }
    if (suiteCmd.length > MAX_CMD_LENGTH) {
      return { ok: false, reason: `suite_cmd exceeds ${MAX_CMD_LENGTH} characters` };
    }
  }
  if (lintCmd !== undefined && lintCmd !== null) {
    if (typeof lintCmd !== "string") {
      return { ok: false, reason: "lint_cmd must be a string" };
    }
    if (lintCmd.length > MAX_CMD_LENGTH) {
      return { ok: false, reason: `lint_cmd exceeds ${MAX_CMD_LENGTH} characters` };
    }
  }
  if (dstVerifyCmd !== undefined && dstVerifyCmd !== null) {
    if (typeof dstVerifyCmd !== "string") {
      return { ok: false, reason: "dst_verify_cmd must be a string" };
    }
    if (dstVerifyCmd.length > MAX_CMD_LENGTH) {
      return { ok: false, reason: `dst_verify_cmd exceeds ${MAX_CMD_LENGTH} characters` };
    }
  }

  const repro = parseUnifiedDiff(reproPatch);
  if (repro.invalidPath) {
    return { ok: false, reason: `01-repro.patch contains disallowed path: ${repro.invalidPath}` };
  }
  if (repro.hasSymlinkMode) {
    return { ok: false, reason: "01-repro.patch may not create or modify symlinks (mode 120000)" };
  }
  if (repro.hasBinaryPatch) {
    return { ok: false, reason: "01-repro.patch may not contain binary diffs" };
  }
  if (repro.files.length === 0) {
    return { ok: false, reason: "01-repro.patch did not touch any files (invalid unified diff)" };
  }
  const wfRepro = repro.files.filter((f) => WORKFLOW_FILE_RE.test(f));
  if (wfRepro.length > 0) {
    return {
      ok: false,
      reason: `01-repro.patch may not modify GitHub workflows: ${wfRepro.join(", ")}`,
    };
  }
  const nonTestRepro = repro.files.filter((f) => !isTestFilePath(f));
  if (nonTestRepro.length > 0) {
    return {
      ok: false,
      reason: `01-repro.patch must be test-only; disallowed non-test file(s): ${nonTestRepro.join(", ")}`,
    };
  }
  const spockHit = findSpockReferenceInAddedLines(repro.addedLines);
  if (spockHit) {
    return {
      ok: false,
      reason: `01-repro.patch must be standalone with zero Spock dependency; found reference in: ${spockHit}`,
    };
  }

  const fix = parseUnifiedDiff(fixPatch);
  if (fix.invalidPath) {
    return { ok: false, reason: `02-fix.patch contains disallowed path: ${fix.invalidPath}` };
  }
  if (fix.hasSymlinkMode) {
    return { ok: false, reason: "02-fix.patch may not create or modify symlinks (mode 120000)" };
  }
  if (fix.hasBinaryPatch) {
    return { ok: false, reason: "02-fix.patch may not contain binary diffs" };
  }
  if (fix.files.length === 0) {
    return { ok: false, reason: "02-fix.patch did not touch any files (invalid unified diff)" };
  }
  const wfFix = fix.files.filter((f) => WORKFLOW_FILE_RE.test(f));
  if (wfFix.length > 0) {
    return {
      ok: false,
      reason: `02-fix.patch may not modify GitHub workflows: ${wfFix.join(", ")}`,
    };
  }
  const fixSpockHit = findSpockReferenceInAddedLines(fix.addedLines);
  if (fixSpockHit) {
    return {
      ok: false,
      reason: `02-fix.patch must have zero Spock references; found reference in: ${fixSpockHit}`,
    };
  }

  const reproSet = new Set(repro.files);
  const overlap = fix.files.filter((f) => reproSet.has(f));
  if (overlap.length > 0) {
    return {
      ok: false,
      reason: `02-fix.patch must not modify or delete test file(s) from 01-repro.patch: ${overlap.join(", ")}`,
    };
  }

  return { ok: true, reproFiles: repro.files, fixFiles: fix.files };
}

export async function computeFindingDedupKey(
  repo: string,
  baseSha: string,
  bugSlug: string,
  fixFiles: readonly string[],
): Promise<string> {
  const normRepo = repo.trim().toLowerCase().replace(/\.git$/, "");
  const canonical = `${normRepo}@${baseSha.trim().toLowerCase()}::${bugSlug.trim().toLowerCase()}::${[...fixFiles].sort().join(",")}`;
  return sha256Hex(new TextEncoder().encode(canonical));
}
