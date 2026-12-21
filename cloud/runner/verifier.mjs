#!/usr/bin/env node
// Mechanical 2-Commit Verifier HTTP server executing inside VerifierSandbox Cloudflare Container
// (enableInternet: false, ZERO secrets).
//
// Zero external npm dependencies: uses only Node.js built-in modules.

import { createHash, randomBytes } from "node:crypto";
import { spawn } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { dirname, join, normalize, relative, resolve, sep } from "node:path";
import { gunzipSync } from "node:zlib";

const PORT = Number(process.env.PORT ?? "8080");
const HOST = process.env.HOST ?? "0.0.0.0";
const ARTIFACT_DIR = resolve(process.env.SPOCK_ARTIFACT_DIR ?? "/var/cache/spock-artifacts");
const WORK_DIR = resolve(process.env.SPOCK_WORK_DIR ?? "/tmp/spock-verify");
const VERIFIER_ID = process.env.RUNNER_ID ?? `verifier-${process.pid}`;
const MAX_BODY_BYTES = Number(process.env.MAX_BODY_BYTES ?? String(128 * 1024 * 1024));
const MAX_EXTRACTED_BYTES = Number(process.env.MAX_EXTRACTED_BYTES ?? String(256 * 1024 * 1024));
const MAX_EXTRACTED_FILES = Number(process.env.MAX_EXTRACTED_FILES ?? "20000");
const MAX_EXPLORE_CACHE_ENTRIES = Number(process.env.SPOCK_MAX_EXPLORE_CACHE_ENTRIES ?? "16");
const MAX_TAR_CONSECUTIVE_META_HEADERS = 16;
const MAX_TAR_META_HEADER_BYTES = 64 * 1024;
const KILL_GRACE_MS = Number(process.env.SPOCK_KILL_GRACE_MS ?? "2000");
const DEFAULT_VERIFY_TIMEOUT_MS = Number(process.env.SPOCK_VERIFY_TIMEOUT_MS ?? String(5 * 60 * 1000));

mkdirSync(ARTIFACT_DIR, { recursive: true });
mkdirSync(WORK_DIR, { recursive: true });

const HEX_SHA256 = /^[0-9a-f]{64}$/;
const SAFE_BUG_SLUG = /^[a-z0-9][a-z0-9._-]{0,79}$/;
const RESERVED_BUG_SLUGS = new Set(["main", "base", "repro", "head"]);
const SPOCK_CLOUD_COAUTHOR_TRAILER =
  "Co-Authored-By: Spock Cloud <369865939+SpockCloud@users.noreply.github.com>";
const WORKFLOW_FILE_RE = /^\.github\/workflows\//i;

function isValidBugSlug(slug) {
  if (typeof slug !== "string" || !SAFE_BUG_SLUG.test(slug)) return false;
  if (RESERVED_BUG_SLUGS.has(slug.toLowerCase())) return false;
  if (slug.includes("..") || slug.endsWith(".lock") || slug.endsWith(".")) return false;
  return true;
}

class HttpError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

function artifactPath(hash) {
  if (!HEX_SHA256.test(hash)) {
    throw new HttpError(400, `invalid sha256 hash: ${hash}`);
  }
  return join(ARTIFACT_DIR, hash);
}

function hasArtifact(hash) {
  if (!HEX_SHA256.test(hash)) return false;
  try {
    return statSync(join(ARTIFACT_DIR, hash)).isFile();
  } catch {
    return false;
  }
}

function storeArtifact(expectedHash, buf) {
  const path = artifactPath(expectedHash);
  const actual = createHash("sha256").update(buf).digest("hex");
  if (actual !== expectedHash) {
    throw new HttpError(400, `sha256 mismatch: expected ${expectedHash}, got ${actual}`);
  }
  if (hasArtifact(expectedHash)) {
    return { hash: expectedHash, size: buf.length, existed: true };
  }
  const tmp = join(ARTIFACT_DIR, `${expectedHash}.${process.pid}.${randomBytes(6).toString("hex")}.tmp`);
  writeFileSync(tmp, buf);
  try {
    renameSync(tmp, path);
  } catch (err) {
    rmSync(tmp, { force: true });
    if (!hasArtifact(expectedHash)) throw err;
  }
  return { hash: expectedHash, size: buf.length, existed: false };
}

function safeRelPath(p) {
  if (typeof p !== "string" || p.length === 0 || p.includes("\0")) {
    throw new HttpError(400, `invalid file path: ${String(p)}`);
  }
  const stripped = p.replace(/^\.\//, "");
  const norm = normalize(stripped);
  if (norm.startsWith("/") || norm.startsWith("..") || norm.split(sep).includes("..")) {
    throw new HttpError(400, `path traversal rejected: ${p}`);
  }
  return norm;
}

function parseTarOctal(buf, start, len, fieldName = "octal", maxVal = Number.MAX_SAFE_INTEGER) {
  const slice = buf.subarray(start, start + len).toString("utf8").replace(/\0.*$/, "").trim();
  if (!slice) return 0;
  if (!/^[0-7]+$/.test(slice)) {
    throw new HttpError(400, `invalid tar ${fieldName} octal header: ${slice.slice(0, 32)}`);
  }
  const val = parseInt(slice, 8);
  if (!Number.isSafeInteger(val) || val < 0 || val > maxVal) {
    throw new HttpError(400, `invalid or oversized tar ${fieldName}: ${slice.slice(0, 32)}`);
  }
  return val;
}

/**
 * Safe bounded ustar tar / tar.gz extractor for untrusted repo & vendor archives.
 * - Explicitly rejects devices/FIFOs and safely skips symlinks/hardlinks.
 * - Strips any `.git` directory so untrusted `.git/hooks` or `.git/config` can NEVER execute.
 */
function extractArchiveSafe(
  archivePath,
  targetDir,
  { stripGit = true, stripSingleTopDir = false } = {},
) {
  let buf = readFileSync(archivePath);
  if (buf.length >= 2 && buf[0] === 0x1f && buf[1] === 0x8b) {
    try {
      buf = gunzipSync(buf, { maxOutputLength: MAX_EXTRACTED_BYTES });
    } catch (err) {
      throw new HttpError(400, `gzip decompression failed or exceeded limit: ${err.message}`);
    }
  }
  let offset = 0;
  let paxPath = null;
  let totalBytes = 0;
  let totalFiles = 0;
  let totalMetaHeaders = 0;
  let consecutiveMetaHeaders = 0;
  const maxTotalMetaHeaders = MAX_EXTRACTED_FILES * 2 + 64;
  const entries = [];

  while (offset + 512 <= buf.length) {
    const prevOffset = offset;
    const header = buf.subarray(offset, offset + 512);
    let allZero = true;
    for (let i = 0; i < 512; i++) {
      if (header[i] !== 0) {
        allZero = false;
        break;
      }
    }
    if (allZero) break;

    const rawName = header.subarray(0, 100).toString("utf8").replace(/\0.*$/, "");
    const rawPrefix = header.subarray(345, 500).toString("utf8").replace(/\0.*$/, "");
    const typeFlag = header[156];
    const mode = parseTarOctal(header, 100, 8, "mode", 0o777777) || 0o644;
    const size = parseTarOctal(header, 124, 12, "size", MAX_EXTRACTED_BYTES);
    const dataStart = offset + 512;
    const dataEnd = dataStart + size;
    const paddedSize = Math.ceil(size / 512) * 512;
    const nextOffset = dataStart + paddedSize;
    if (!Number.isSafeInteger(nextOffset) || nextOffset <= prevOffset) {
      throw new HttpError(400, "invalid tar header offset (no forward progress)");
    }
    if (dataEnd > buf.length) {
      throw new HttpError(400, "truncated tar archive");
    }
    offset = nextOffset;

    if (typeFlag === 120 || typeFlag === 103) {
      totalMetaHeaders += 1;
      consecutiveMetaHeaders += 1;
      if (
        consecutiveMetaHeaders > MAX_TAR_CONSECUTIVE_META_HEADERS ||
        totalMetaHeaders > maxTotalMetaHeaders ||
        size > MAX_TAR_META_HEADER_BYTES
      ) {
        throw new HttpError(400, "tar archive exceeds PAX/LongLink metadata header limit");
      }
      if (typeFlag === 120) {
        const paxText = buf.subarray(dataStart, dataEnd).toString("utf8");
        for (const line of paxText.split("\n")) {
          const eq = line.indexOf(" path=");
          if (eq !== -1) paxPath = line.slice(eq + 6);
        }
      }
      continue;
    }
    if (typeFlag === 76) {
      totalMetaHeaders += 1;
      consecutiveMetaHeaders += 1;
      if (
        consecutiveMetaHeaders > MAX_TAR_CONSECUTIVE_META_HEADERS ||
        totalMetaHeaders > maxTotalMetaHeaders ||
        size > MAX_TAR_META_HEADER_BYTES
      ) {
        throw new HttpError(400, "tar archive exceeds PAX/LongLink metadata header limit");
      }
      paxPath = buf.subarray(dataStart, dataEnd).toString("utf8").replace(/\0.*$/, "");
      continue;
    }

    consecutiveMetaHeaders = 0;
    const entryName = paxPath ?? (rawPrefix ? `${rawPrefix}/${rawName}` : rawName);
    paxPath = null;

    // Safely skip symlinks ('2' = 50) and hardlinks ('1' = 49) in upstream repository archives
    // (e.g. docs/_static/favicon.ico in python-websockets/websockets) without creating any link
    // on disk; still reject devices/FIFOs and still strictly forbid symlinks in 01-repro/02-fix patches.
    if (typeFlag === 49 || typeFlag === 50) {
      continue;
    }

    if (typeFlag !== 0 && typeFlag !== 48 && typeFlag !== 53) {
      const label = typeFlag >= 32 && typeFlag < 127 ? String.fromCharCode(typeFlag) : String(typeFlag);
      throw new HttpError(
        400,
        `tar entry '${entryName}' has disallowed type '${label}' (devices/special files are forbidden)`,
      );
    }

    totalFiles += 1;
    if (totalFiles > MAX_EXTRACTED_FILES) {
      throw new HttpError(400, `tar archive exceeds max file count (${MAX_EXTRACTED_FILES})`);
    }

    const cleaned = entryName.replace(/^\.?\//, "").replace(/\/+$/, "");
    if (!cleaned || cleaned === ".") continue;
    const rel = safeRelPath(cleaned);
    if (typeFlag !== 53) {
      totalBytes += size;
      if (totalBytes > MAX_EXTRACTED_BYTES) {
        throw new HttpError(400, `tar archive exceeds max extracted size (${MAX_EXTRACTED_BYTES} bytes)`);
      }
    }
    entries.push({ rel, typeFlag, mode, dataStart, dataEnd, entryName });
  }

  // Strip a single top-level wrapper directory (e.g. GitHub codeload `repo-sha/`).
  let stripPrefix = null;
  if (stripSingleTopDir && entries.length > 0) {
    const roots = new Set();
    let hasTopLevelFile = false;
    for (const e of entries) {
      const slash = e.rel.indexOf("/");
      if (slash === -1) {
        if (e.typeFlag !== 53) hasTopLevelFile = true;
        roots.add(e.rel);
      } else {
        roots.add(e.rel.slice(0, slash));
      }
    }
    if (!hasTopLevelFile && roots.size === 1) {
      const onlyRoot = [...roots][0];
      if (entries.some((e) => e.rel.startsWith(`${onlyRoot}/`))) {
        stripPrefix = `${onlyRoot}/`;
      }
    }
  }

  for (const e of entries) {
    let rel = e.rel;
    if (stripPrefix) {
      if (rel === stripPrefix.slice(0, -1)) continue;
      if (rel.startsWith(stripPrefix)) rel = rel.slice(stripPrefix.length);
    }
    if (!rel || rel === ".") continue;
    rel = safeRelPath(rel);
    if (stripGit && (rel === ".git" || rel.startsWith(".git/") || rel.split("/").includes(".git"))) {
      continue;
    }
    const dest = resolve(targetDir, rel);
    const checkRel = relative(targetDir, dest);
    if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
      throw new HttpError(400, `tar entry escapes workspace: ${e.entryName}`);
    }
    if (e.typeFlag === 53) {
      mkdirSync(dest, { recursive: true });
    } else {
      mkdirSync(dirname(dest), { recursive: true });
      writeFileSync(dest, buf.subarray(e.dataStart, e.dataEnd), {
        mode: e.mode & 0o111 ? 0o755 : 0o644,
      });
    }
  }
}

function killProcessGroup(pid, sig) {
  if (!pid || pid <= 0) return;
  try {
    process.kill(-pid, sig);
  } catch (err) {
    if (err && err.code === "ESRCH") return;
    try {
      process.kill(pid, sig);
    } catch {
      // ignore
    }
  }
}

function withTimeoutSignal(parentSignal, timeoutMs) {
  const ac = new AbortController();
  const onParent = () => ac.abort(parentSignal.reason);
  if (parentSignal) {
    if (parentSignal.aborted) ac.abort(parentSignal.reason);
    else parentSignal.addEventListener("abort", onParent, { once: true });
  }
  const timer = setTimeout(() => ac.abort(new Error(`timed out after ${timeoutMs}ms`)), timeoutMs);
  timer.unref?.();
  return {
    signal: ac.signal,
    cleanup: () => {
      clearTimeout(timer);
      parentSignal?.removeEventListener("abort", onParent);
    },
  };
}

function runSubprocess(bin, args, cwd, signal, env) {
  return new Promise((resolveRun, rejectRun) => {
    const started = Date.now();
    const child = spawn(bin, args, {
      cwd,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: true,
    });
    const stdoutChunks = [];
    const stderrChunks = [];
    const MAX_LOG_BYTES = 512 * 1024;
    let outLen = 0;
    let errLen = 0;
    child.stdout.on("data", (c) => {
      if (outLen < MAX_LOG_BYTES) {
        stdoutChunks.push(c);
        outLen += c.length;
      }
    });
    child.stderr.on("data", (c) => {
      if (errLen < MAX_LOG_BYTES) {
        stderrChunks.push(c);
        errLen += c.length;
      }
    });

    let killTimer = null;
    const clearKillTimer = () => {
      if (killTimer) {
        clearTimeout(killTimer);
        killTimer = null;
      }
    };
    const onAbort = () => {
      if (child.pid) {
        killProcessGroup(child.pid, "SIGTERM");
        clearKillTimer();
        killTimer = setTimeout(() => killProcessGroup(child.pid, "SIGKILL"), KILL_GRACE_MS);
        killTimer.unref?.();
      }
    };
    if (signal) {
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort, { once: true });
    }
    child.on("error", (err) => {
      clearKillTimer();
      signal?.removeEventListener("abort", onAbort);
      rejectRun(new HttpError(500, `failed to spawn ${bin}: ${err.message}`));
    });
    child.on("close", (code, sig) => {
      clearKillTimer();
      signal?.removeEventListener("abort", onAbort);
      resolveRun({
        exit_code: code ?? (sig ? 128 : 1),
        stdout: Buffer.concat(stdoutChunks).toString("utf8"),
        stderr: Buffer.concat(stderrChunks).toString("utf8"),
        elapsed_ms: Date.now() - started,
      });
    });
  });
}

function makeSanitizedEnv(jobDir, vendorDir, phase = "base") {
  const homeDir = join(jobDir, `home-${phase}`);
  const tmpDir = join(jobDir, `tmp-${phase}`);
  mkdirSync(homeDir, { recursive: true });
  mkdirSync(tmpDir, { recursive: true });
  const env = {
    PATH: process.env.PATH ?? "/opt/zig:/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    HOME: homeDir,
    TMPDIR: tmpDir,
    LANG: "C.UTF-8",
    CI: "1",
    GITHUB_ACTIONS: "true",
    NPM_CONFIG_IGNORE_SCRIPTS: "true",
    CARGO_BUILD_JOBS: "2",
    CARGO_INCREMENTAL: "0",
    PYTHONDONTWRITEBYTECODE: "1",
    GIT_TERMINAL_PROMPT: "0",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_AUTHOR_NAME: "Spock",
    GIT_AUTHOR_EMAIL: "spock@spocklang.dev",
    GIT_COMMITTER_NAME: "Spock",
    GIT_COMMITTER_EMAIL: "spock@spocklang.dev",
    GIT_AUTHOR_DATE: "1700000000 +0000",
    GIT_COMMITTER_DATE: "1700000000 +0000",
  };
  mkdirSync(env.TMPDIR, { recursive: true });
  if (vendorDir) {
    env.SPOCK_VENDOR_DIR = vendorDir;
    if (existsSync(join(vendorDir, "cargo"))) env.CARGO_HOME = join(vendorDir, "cargo");
    if (existsSync(join(vendorDir, "go"))) env.GOPATH = join(vendorDir, "go");
    if (existsSync(join(vendorDir, "node_modules"))) env.NODE_PATH = join(vendorDir, "node_modules");
    if (existsSync(join(vendorDir, "python"))) env.PYTHONPATH = join(vendorDir, "python");
  }
  return env;
}

async function readBody(req) {
  const chunks = [];
  let total = 0;
  for await (const chunk of req) {
    total += chunk.length;
    if (total > MAX_BODY_BYTES) {
      throw new HttpError(413, `payload exceeds ${MAX_BODY_BYTES} bytes`);
    }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

async function readJson(req) {
  const raw = await readBody(req);
  try {
    return JSON.parse(raw.toString("utf8"));
  } catch (err) {
    throw new HttpError(400, `invalid JSON body: ${err.message}`);
  }
}

function sendJson(res, status, body) {
  const payload = JSON.stringify(body);
  res.writeHead(status, {
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(payload),
  });
  res.end(payload);
}

// Inline defense-in-depth static patch check (mirrors cloud/src/verifier.ts)
const TEST_DIRS = new Set(["test", "tests", "__tests__", "spec", "specs", "testing", "e2e", "integration_tests", "unit_tests"]);
const SPOCK_RE = /(?:\bspock\b|spock[_.-]|_spock\b|spock\.ctl)/i;

function isTestPath(relPath) {
  const parts = relPath.split("/").filter(Boolean);
  for (let i = 0; i < parts.length - 1; i++) {
    if (TEST_DIRS.has(parts[i].toLowerCase())) return true;
  }
  const f = (parts[parts.length - 1] ?? "").toLowerCase();
  return (
    /^test_/.test(f) ||
    /_test\.[a-z0-9]+$/.test(f) ||
    /_tests\.[a-z0-9]+$/.test(f) ||
    /_spec\.[a-z0-9]+$/.test(f) ||
    /\.test\.[a-z0-9]+$/.test(f) ||
    /\.spec\.[a-z0-9]+$/.test(f) ||
    f === "tests.rs" || f === "test.py" || f === "test.rb" || f === "test.js" || f === "test.mjs" || f === "test.ts"
  );
}

function checkPatchesDefenseInDepth(reproPatch, fixPatch) {
  const parse = (text) => {
    const files = new Set();
    const added = [];
    let oldRemaining = 0;
    let newRemaining = 0;
    for (const line of String(text ?? "").split(/\r?\n/)) {
      if (oldRemaining > 0 || newRemaining > 0) {
        if (line === "\\ No newline at end of file") {
          continue;
        }
        if (line.startsWith("+") && newRemaining > 0) {
          added.push(line.slice(1));
          newRemaining -= 1;
          continue;
        }
        if (line.startsWith("-") && oldRemaining > 0) {
          oldRemaining -= 1;
          continue;
        }
        if (line.startsWith(" ") && oldRemaining > 0 && newRemaining > 0) {
          oldRemaining -= 1;
          newRemaining -= 1;
          continue;
        }
        if (line === "" && oldRemaining > 0 && newRemaining > 0) {
          oldRemaining -= 1;
          newRemaining -= 1;
          continue;
        }
        // Unexpected non-hunk line ends hunk tracking so headers can still be inspected.
        oldRemaining = 0;
        newRemaining = 0;
      }

      const hunkMatch = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
      if (hunkMatch) {
        oldRemaining = hunkMatch[2] !== undefined ? Number(hunkMatch[2]) : 1;
        newRemaining = hunkMatch[4] !== undefined ? Number(hunkMatch[4]) : 1;
        continue;
      }
      if (
        line.startsWith("new file mode 120") ||
        line.startsWith("old mode 120") ||
        line.startsWith("new mode 120")
      ) {
        throw new HttpError(400, "patch may not create symlinks");
      }
      if (line === "GIT binary patch" || /^Binary files .+ differ$/.test(line)) {
        throw new HttpError(400, "patch may not contain binary diffs");
      }
      if (line.startsWith("diff --git ")) {
        const m = /^diff --git\s+(?:"?a\/(.+?)"?)\s+(?:"?b\/(.+?)"?)$/.exec(line);
        if (m) {
          for (const rawP of [m[1], m[2]]) {
            const p = safeRelPath(rawP.replace(/^[ab]\//, ""));
            if (p === ".git" || p.startsWith(".git/") || p.split("/").includes(".git")) {
              throw new HttpError(400, "patch may not edit .git");
            }
            files.add(p);
          }
        }
        continue;
      }
      if (line.startsWith("+++ ") || line.startsWith("--- ")) {
        const raw = (line.slice(4).split("\t")[0] ?? "").trim().replace(/^"|"$/g, "");
        if (raw === "/dev/null") continue;
        const p = safeRelPath(raw.replace(/^[ab]\//, ""));
        if (p === ".git" || p.startsWith(".git/") || p.split("/").includes(".git")) {
          throw new HttpError(400, "patch may not edit .git");
        }
        files.add(p);
      }
    }
    return { files: Array.from(files).sort(), added };
  };
  const r = parse(reproPatch);
  const f = parse(fixPatch);
  if (r.files.length === 0) throw new HttpError(400, "01-repro.patch touched no files");
  const wfRepro = r.files.filter((p) => WORKFLOW_FILE_RE.test(p));
  if (wfRepro.length > 0) {
    throw new HttpError(400, `01-repro.patch may not modify GitHub workflows: ${wfRepro.join(", ")}`);
  }
  const badRepro = r.files.filter((p) => !isTestPath(p));
  if (badRepro.length > 0) {
    throw new HttpError(400, `01-repro.patch must be test-only; disallowed: ${badRepro.join(", ")}`);
  }
  for (const l of r.added) {
    if (SPOCK_RE.test(l)) {
      throw new HttpError(400, `01-repro.patch must have zero Spock dependency: ${l.trim().slice(0, 80)}`);
    }
  }
  if (f.files.length === 0) throw new HttpError(400, "02-fix.patch touched no files");
  const wfFix = f.files.filter((p) => WORKFLOW_FILE_RE.test(p));
  if (wfFix.length > 0) {
    throw new HttpError(400, `02-fix.patch may not modify GitHub workflows: ${wfFix.join(", ")}`);
  }
  for (const l of f.added) {
    if (SPOCK_RE.test(l)) {
      throw new HttpError(400, `02-fix.patch must have zero Spock references: ${l.trim().slice(0, 80)}`);
    }
  }
  const rSet = new Set(r.files);
  const overlap = f.files.filter((p) => rSet.has(p));
  if (overlap.length > 0) {
    throw new HttpError(400, `02-fix.patch must not touch Commit 1 test file(s): ${overlap.join(", ")}`);
  }
  return { reproFiles: r.files, fixFiles: f.files };
}

async function handleVerify(req, signal) {
  const started = Date.now();
  const body = await readJson(req);
  const {
    repo_artifact_hash,
    vendor_artifact_hash = null,
    base_sha = "unknown",
    bug_slug,
    title = "fix bug",
    repro_patch,
    fix_patch,
    repro_cmd,
    suite_cmd = null,
    lint_cmd = null,
    dst_verify_cmd = null,
    timeout_ms = DEFAULT_VERIFY_TIMEOUT_MS,
  } = body;

  if (!HEX_SHA256.test(String(repo_artifact_hash ?? ""))) {
    throw new HttpError(400, "repo_artifact_hash (sha256) is required");
  }
  if (!isValidBugSlug(bug_slug)) {
    throw new HttpError(400, `invalid or reserved bug_slug '${String(bug_slug)}'`);
  }
  if (typeof repro_cmd !== "string" || !repro_cmd.trim()) {
    throw new HttpError(400, "repro_cmd is required");
  }
  if (!hasArtifact(repo_artifact_hash)) {
    throw new HttpError(422, `missing repo artifact ${repo_artifact_hash} in verifier cache`);
  }
  if (vendor_artifact_hash && !hasArtifact(vendor_artifact_hash)) {
    throw new HttpError(422, `missing vendor artifact ${vendor_artifact_hash} in verifier cache`);
  }

  const { reproFiles, fixFiles } = checkPatchesDefenseInDepth(repro_patch, fix_patch);

  const boundedTimeout = Math.min(15 * 60 * 1000, Math.max(5_000, Math.floor(Number(timeout_ms) || DEFAULT_VERIFY_TIMEOUT_MS)));
  const timed = withTimeoutSignal(signal, boundedTimeout);
  const jobDir = join(WORK_DIR, `verify-${Date.now()}-${randomBytes(6).toString("hex")}`);
  const vendorDir = vendor_artifact_hash ? join(jobDir, "vendor") : null;
  mkdirSync(jobDir, { recursive: true });
  if (vendorDir) mkdirSync(vendorDir, { recursive: true });

  const logs = [];
  const log = (line) => logs.push(line);

  const verifyStagedFiles = async (gitFn, allowedFiles, label, disallowedSet = null) => {
    const allowed = new Set(allowedFiles);
    const diffOut = await gitFn(["diff", "--cached", "--name-only", "--no-renames"]);
    if (diffOut.exit_code !== 0) {
      return `${label}: git diff --cached failed: ${diffOut.stderr}`;
    }
    const staged = diffOut.stdout
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (staged.length === 0) {
      return `${label}: staged diff is empty`;
    }
    const unexpected = staged.filter((p) => !allowed.has(p));
    if (unexpected.length > 0) {
      return `${label}: staged files outside static allowlist (rename/header bypass blocked): ${unexpected.join(", ")}`;
    }
    if (disallowedSet) {
      const overlap = staged.filter((p) => disallowedSet.has(p));
      if (overlap.length > 0) {
        return `${label}: staged files overlap Commit 1 test files: ${overlap.join(", ")}`;
      }
    }
    const lsOut = await gitFn(["ls-files", "-s", "--cached"]);
    for (const line of lsOut.stdout.split(/\r?\n/)) {
      if (line.startsWith("120000 ")) {
        return `${label}: symlink staged in git index (forbidden): ${line}`;
      }
    }
    return null;
  };

  try {
    if (vendor_artifact_hash && vendorDir) {
      extractArchiveSafe(artifactPath(vendor_artifact_hash), vendorDir, { stripGit: true });
    }
    const baseEnv = makeSanitizedEnv(jobDir, vendorDir, "base");
    const reproFile = join(jobDir, "01-repro.patch");
    const fixFile = join(jobDir, "02-fix.patch");
    writeFileSync(reproFile, repro_patch, "utf8");
    writeFileSync(fixFile, fix_patch, "utf8");
    const cleanTitle = String(title).replace(/[\r\n]+/g, " ").trim().slice(0, 120) || bug_slug;

    // Always pass `-c core.hooksPath=/dev/null -c core.fsmonitor=false` on EVERY git invocation.
    const makeGit = (dir) => (args) =>
      runSubprocess(
        "git",
        ["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", ...args],
        dir,
        timed.signal,
        baseEnv,
      );
    const shIn = (dir, cmd, env) => runSubprocess("/bin/sh", ["-c", cmd], dir, timed.signal, env);

    // Helper: materialize a fresh git repo from repo_artifact_hash with base + Commit 1 (+ optional Commit 2).
    const prepareFreshRepo = async (dirName, includeFix, recordApplyLogs = false) => {
      const dir = join(jobDir, dirName);
      mkdirSync(dir, { recursive: true });
      extractArchiveSafe(artifactPath(repo_artifact_hash), dir, {
        stripGit: true,
        stripSingleTopDir: true,
      });
      const git = makeGit(dir);
      for (const args of [
        ["init", "-b", "main"],
        ["config", "user.name", "Spock"],
        ["config", "user.email", "spock@spocklang.dev"],
        ["add", "-A"],
        ["commit", "--allow-empty", "-m", `base (${String(base_sha).slice(0, 40)})`],
      ]) {
        const r = await git(args);
        if (r.exit_code !== 0) {
          throw new HttpError(500, `git ${args.join(" ")} failed: ${r.stderr || r.stdout}`);
        }
      }
      const baseRev = (await git(["rev-parse", "HEAD"])).stdout.trim();
      const br = await git(["checkout", "-b", bug_slug]);
      if (br.exit_code !== 0) {
        throw new HttpError(500, `git checkout -b ${bug_slug} failed: ${br.stderr}`);
      }

      const applyRepro = await git(["apply", "--index", reproFile]);
      if (recordApplyLogs) {
        log(`=== APPLY 01-repro.patch (exit ${applyRepro.exit_code}) ===\n${applyRepro.stdout}${applyRepro.stderr}`.trim());
      }
      if (applyRepro.exit_code !== 0) {
        return {
          dir,
          git,
          baseRev,
          rejection: `01-repro.patch failed to apply cleanly: ${(applyRepro.stderr || applyRepro.stdout).trim().slice(0, 400)}`,
        };
      }
      const stagedErr1 = await verifyStagedFiles(git, reproFiles, "01-repro.patch");
      if (stagedErr1) {
        return { dir, git, baseRev, rejection: stagedErr1 };
      }
      const commit1 = await git([
        "commit",
        "-m",
        `test: reproduce ${bug_slug}\n\n${SPOCK_CLOUD_COAUTHOR_TRAILER}`,
      ]);
      if (commit1.exit_code !== 0) {
        return { dir, git, baseRev, rejection: `Commit 1 failed: ${commit1.stderr || commit1.stdout}` };
      }

      if (includeFix) {
        const applyFix = await git(["apply", "--index", fixFile]);
        if (recordApplyLogs) {
          log(`=== APPLY 02-fix.patch (exit ${applyFix.exit_code}) ===\n${applyFix.stdout}${applyFix.stderr}`.trim());
        }
        if (applyFix.exit_code !== 0) {
          return {
            dir,
            git,
            baseRev,
            rejection: `02-fix.patch failed to apply cleanly: ${(applyFix.stderr || applyFix.stdout).trim().slice(0, 400)}`,
          };
        }
        const stagedErr2 = await verifyStagedFiles(git, fixFiles, "02-fix.patch", new Set(reproFiles));
        if (stagedErr2) {
          return { dir, git, baseRev, rejection: stagedErr2 };
        }
        const commit2 = await git([
          "commit",
          "-m",
          `fix: ${cleanTitle}\n\n${SPOCK_CLOUD_COAUTHOR_TRAILER}`,
        ]);
        if (commit2.exit_code !== 0) {
          return { dir, git, baseRev, rejection: `Commit 2 failed: ${commit2.stderr || commit2.stdout}` };
        }
      }

      return { dir, git, baseRev, rejection: null };
    };

    // 1. GATE 1 in its OWN fresh repo directory + isolated HOME/TMPDIR -> MUST FAIL (exit != 0)
    const gate1Prep = await prepareFreshRepo("gate1-repo", false, true);
    if (gate1Prep.rejection) {
      return {
        verified: false,
        rejection_reason: gate1Prep.rejection,
        duration_ms: Date.now() - started,
        verifier_log: logs.join("\n\n"),
        repro_files: reproFiles,
        fix_files: fixFiles,
      };
    }

    const gate1Env = makeSanitizedEnv(jobDir, vendorDir, "gate1");
    let runRepro;
    try {
      runRepro = await shIn(gate1Prep.dir, repro_cmd, gate1Env);
      log(`=== GATE 1: repro_cmd on base_sha + Commit 1 (exit ${runRepro.exit_code}, ${runRepro.elapsed_ms}ms) ===\n${runRepro.stdout}${runRepro.stderr}`.trim());
    } finally {
      // Completely destroy Gate 1's repo directory, .git, HOME, and TMPDIR before Gate 2 starts.
      rmSync(gate1Prep.dir, { recursive: true, force: true });
      rmSync(gate1Env.HOME, { recursive: true, force: true });
      rmSync(gate1Env.TMPDIR, { recursive: true, force: true });
    }

    if (timed.signal.aborted) {
      return {
        verified: false,
        rejection_reason: "Gate 1 timed out or was aborted before completing",
        repro_exit_code: runRepro.exit_code,
        duration_ms: Date.now() - started,
        verifier_log: logs.join("\n\n"),
        repro_files: reproFiles,
        fix_files: fixFiles,
      };
    }

    if (runRepro.exit_code === 0) {
      return {
        verified: false,
        rejection_reason: "Gate 1 failed: repro_cmd unexpectedly PASSED (exit 0) on unmodified base_sha; Commit 1 must FAIL before the fix",
        repro_exit_code: 0,
        duration_ms: Date.now() - started,
        verifier_log: logs.join("\n\n"),
        repro_files: reproFiles,
        fix_files: fixFiles,
      };
    }

    // 2. GATE 2 (+ optional Gates 3/4/5) in a SEPARATE fresh repo directory extracted cleanly from repo_artifact_hash
    const gate2Prep = await prepareFreshRepo("gate2-repo", true, true);
    if (gate2Prep.rejection) {
      return {
        verified: false,
        rejection_reason: gate2Prep.rejection,
        repro_exit_code: runRepro.exit_code,
        duration_ms: Date.now() - started,
        verifier_log: logs.join("\n\n"),
        repro_files: reproFiles,
        fix_files: fixFiles,
      };
    }

    const gate2Env = makeSanitizedEnv(jobDir, vendorDir, "gate2");
    let runFix;
    let suiteExit = null;
    let lintExit = null;
    let dstVerifyExit = null;
    try {
      runFix = await shIn(gate2Prep.dir, repro_cmd, gate2Env);
      log(`=== GATE 2: repro_cmd after Commit 2 (exit ${runFix.exit_code}, ${runFix.elapsed_ms}ms) ===\n${runFix.stdout}${runFix.stderr}`.trim());
      if (timed.signal.aborted) {
        return {
          verified: false,
          rejection_reason: "Gate 2 timed out or was aborted",
          repro_exit_code: runRepro.exit_code,
          fix_exit_code: runFix.exit_code,
          duration_ms: Date.now() - started,
          verifier_log: logs.join("\n\n"),
          repro_files: reproFiles,
          fix_files: fixFiles,
        };
      }
      if (runFix.exit_code !== 0) {
        return {
          verified: false,
          rejection_reason: `Gate 2 failed: repro_cmd still FAILED (exit ${runFix.exit_code}) after applying 02-fix.patch`,
          repro_exit_code: runRepro.exit_code,
          fix_exit_code: runFix.exit_code,
          duration_ms: Date.now() - started,
          verifier_log: logs.join("\n\n"),
          repro_files: reproFiles,
          fix_files: fixFiles,
        };
      }

      // 3. GATE 3 (optional): Run upstream suite_cmd -> MUST PASS (exit 0)
      if (typeof suite_cmd === "string" && suite_cmd.trim()) {
        const runSuite = await shIn(gate2Prep.dir, suite_cmd, gate2Env);
        suiteExit = runSuite.exit_code;
        log(`=== GATE 3: suite_cmd (exit ${runSuite.exit_code}, ${runSuite.elapsed_ms}ms) ===\n${runSuite.stdout}${runSuite.stderr}`.trim());
        if (timed.signal.aborted || runSuite.exit_code !== 0) {
          return {
            verified: false,
            rejection_reason: timed.signal.aborted
              ? "Gate 3 timed out or was aborted"
              : `Gate 3 failed: suite_cmd FAILED (exit ${runSuite.exit_code}) after applying 02-fix.patch`,
            repro_exit_code: runRepro.exit_code,
            fix_exit_code: runFix.exit_code,
            suite_exit_code: runSuite.exit_code,
            duration_ms: Date.now() - started,
            verifier_log: logs.join("\n\n"),
            repro_files: reproFiles,
            fix_files: fixFiles,
          };
        }
      }

      // 4. GATE 4 (optional): Run repo lint / format check -> MUST PASS
      if (typeof lint_cmd === "string" && lint_cmd.trim()) {
        const runLint = await shIn(gate2Prep.dir, lint_cmd, gate2Env);
        lintExit = runLint.exit_code;
        log(`=== GATE 4: lint_cmd (exit ${runLint.exit_code}, ${runLint.elapsed_ms}ms) ===\n${runLint.stdout}${runLint.stderr}`.trim());
        if (timed.signal.aborted || runLint.exit_code !== 0) {
          return {
            verified: false,
            rejection_reason: timed.signal.aborted
              ? "Gate 4 timed out or was aborted"
              : `Gate 4 failed: lint_cmd FAILED (exit ${runLint.exit_code}) after applying 02-fix.patch`,
            repro_exit_code: runRepro.exit_code,
            fix_exit_code: runFix.exit_code,
            ...(suiteExit !== null ? { suite_exit_code: suiteExit } : {}),
            lint_exit_code: runLint.exit_code,
            duration_ms: Date.now() - started,
            verifier_log: logs.join("\n\n"),
            repro_files: reproFiles,
            fix_files: fixFiles,
          };
        }
      }

      // 5. GATE 5 (optional): Re-run Spock DST verification against Commit 2 -> MUST PASS
      if (typeof dst_verify_cmd === "string" && dst_verify_cmd.trim()) {
        const gate5Env = makeSanitizedEnv(jobDir, vendorDir, "gate5");
        let runDst;
        try {
          runDst = await shIn(gate2Prep.dir, dst_verify_cmd, gate5Env);
          dstVerifyExit = runDst.exit_code;
          log(`=== GATE 5: dst_verify_cmd (exit ${runDst.exit_code}, ${runDst.elapsed_ms}ms) ===\n${runDst.stdout}${runDst.stderr}`.trim());
        } finally {
          rmSync(gate5Env.HOME, { recursive: true, force: true });
          rmSync(gate5Env.TMPDIR, { recursive: true, force: true });
        }
        if (timed.signal.aborted || runDst.exit_code !== 0) {
          return {
            verified: false,
            rejection_reason: timed.signal.aborted
              ? "Gate 5 timed out or was aborted"
              : `Gate 5 failed: dst_verify_cmd FAILED (exit ${runDst.exit_code}) after applying 02-fix.patch`,
            repro_exit_code: runRepro.exit_code,
            fix_exit_code: runFix.exit_code,
            ...(suiteExit !== null ? { suite_exit_code: suiteExit } : {}),
            ...(lintExit !== null ? { lint_exit_code: lintExit } : {}),
            dst_verify_exit_code: runDst.exit_code,
            duration_ms: Date.now() - started,
            verifier_log: logs.join("\n\n"),
            repro_files: reproFiles,
            fix_files: fixFiles,
          };
        }
      }
    } finally {
      rmSync(gate2Prep.dir, { recursive: true, force: true });
      rmSync(gate2Env.HOME, { recursive: true, force: true });
      rmSync(gate2Env.TMPDIR, { recursive: true, force: true });
    }

    // 6. Build the final self-contained 3-commit git repo and branch.bundle in a CLEAN staging
    //    directory that NEVER executed any untrusted repro_cmd/suite_cmd/lint_cmd/dst_verify_cmd.
    const bundlePrep = await prepareFreshRepo("bundle-repo", true, false);
    if (bundlePrep.rejection) {
      throw new HttpError(500, `clean bundle staging failed: ${bundlePrep.rejection}`);
    }
    for (const branchArgs of [
      ["branch", "-f", "base", bundlePrep.baseRev],
      ["branch", "-f", "repro", "HEAD~1"],
      ["branch", "-f", "main", "HEAD"],
    ]) {
      const brRes = await bundlePrep.git(branchArgs);
      if (brRes.exit_code !== 0) {
        throw new HttpError(500, `git ${branchArgs.join(" ")} failed: ${brRes.stderr || brRes.stdout}`);
      }
    }
    const bundlePath = join(jobDir, "branch.bundle");
    const bundleRefs = ["refs/heads/base", "refs/heads/repro", "refs/heads/main", `refs/heads/${bug_slug}`];
    const bnd = await bundlePrep.git(["bundle", "create", bundlePath, ...bundleRefs]);
    if (bnd.exit_code !== 0 || !existsSync(bundlePath)) {
      throw new HttpError(500, `git bundle create failed: ${bnd.stderr || bnd.stdout}`);
    }
    const bundleBytes = readFileSync(bundlePath);
    log(`=== BUNDLE: branch.bundle (${bundleBytes.length} bytes, refs: ${bundleRefs.join(", ")}) ===`);

    return {
      verified: true,
      repro_exit_code: runRepro.exit_code,
      fix_exit_code: runFix.exit_code,
      ...(suiteExit !== null ? { suite_exit_code: suiteExit } : {}),
      ...(lintExit !== null ? { lint_exit_code: lintExit } : {}),
      ...(dstVerifyExit !== null ? { dst_verify_exit_code: dstVerifyExit } : {}),
      duration_ms: Date.now() - started,
      verifier_log: logs.join("\n\n"),
      bundle_base64: bundleBytes.toString("base64"),
      repro_files: reproFiles,
      fix_files: fixFiles,
    };
  } finally {
    timed.cleanup();
    rmSync(jobDir, { recursive: true, force: true });
  }
}

const exploreCacheLastAccess = new Map();

function evictExploreCacheLru(cacheRoot, keepHash) {
  let names;
  try {
    names = readdirSync(cacheRoot);
  } catch {
    return;
  }
  const entries = [];
  for (const name of names) {
    if (!HEX_SHA256.test(name)) continue;
    const full = join(cacheRoot, name);
    try {
      const st = statSync(full);
      if (!st.isDirectory()) continue;
      entries.push({
        name,
        full,
        lastUsed: exploreCacheLastAccess.get(name) ?? st.mtimeMs,
      });
    } catch {
      // ignore
    }
  }
  if (entries.length <= MAX_EXPLORE_CACHE_ENTRIES) return;
  entries.sort((a, b) => a.lastUsed - b.lastUsed);
  let remaining = entries.length;
  for (const e of entries) {
    if (remaining <= MAX_EXPLORE_CACHE_ENTRIES) break;
    if (e.name === keepHash) continue;
    try {
      rmSync(e.full, { recursive: true, force: true });
      exploreCacheLastAccess.delete(e.name);
      remaining -= 1;
    } catch {
      // ignore
    }
  }
}

function ensureReadOnlyExploreTree(repoHash) {
  const cacheRoot = join(WORK_DIR, "explore-cache");
  const targetDir = join(cacheRoot, repoHash);
  const doneMarker = join(targetDir, ".spock-extracted");
  if (existsSync(doneMarker)) {
    exploreCacheLastAccess.set(repoHash, Date.now());
    return targetDir;
  }
  mkdirSync(cacheRoot, { recursive: true });
  const stageDir = join(cacheRoot, `${repoHash}.tmp-${randomBytes(4).toString("hex")}`);
  mkdirSync(stageDir, { recursive: true });
  try {
    extractArchiveSafe(artifactPath(repoHash), stageDir, { stripSingleTopDir: true });
    writeFileSync(join(stageDir, ".spock-extracted"), "1\n");
    try {
      renameSync(stageDir, targetDir);
    } catch {
      if (!existsSync(doneMarker)) throw new HttpError(500, "failed to populate explore cache");
      rmSync(stageDir, { recursive: true, force: true });
    }
    exploreCacheLastAccess.set(repoHash, Date.now());
    evictExploreCacheLru(cacheRoot, repoHash);
    return targetDir;
  } catch (err) {
    rmSync(stageDir, { recursive: true, force: true });
    throw err;
  }
}

const EXPLORE_IGNORE_DIRS = new Set([".git", "node_modules", "target", "__pycache__", ".venv", "venv"]);

function walkRepoFiles(baseDir, currentDir, out, maxEntries) {
  if (out.length >= maxEntries) return;
  let entries;
  try {
    entries = readdirSync(currentDir, { withFileTypes: true });
  } catch {
    return;
  }
  entries.sort((a, b) => a.name.localeCompare(b.name));
  for (const ent of entries) {
    if (out.length >= maxEntries) break;
    if (ent.name === ".spock-extracted") continue;
    if (ent.isDirectory()) {
      if (EXPLORE_IGNORE_DIRS.has(ent.name)) continue;
      walkRepoFiles(baseDir, join(currentDir, ent.name), out, maxEntries);
    } else if (ent.isFile()) {
      out.push(relative(baseDir, join(currentDir, ent.name)).split(sep).join("/"));
    }
  }
}

async function handleExplore(req, signal) {
  const started = Date.now();
  const body = await readJson(req);
  const repoHash = body.repo_artifact_hash;
  if (typeof repoHash !== "string" || !HEX_SHA256.test(repoHash)) {
    throw new HttpError(400, "repo_artifact_hash must be 64-char hex sha256");
  }
  if (!hasArtifact(repoHash)) {
    throw new HttpError(409, `missing repo artifact ${repoHash}`);
  }
  const vendorHash = body.vendor_artifact_hash ?? null;
  if (vendorHash !== null) {
    if (typeof vendorHash !== "string" || !HEX_SHA256.test(vendorHash)) {
      throw new HttpError(400, "vendor_artifact_hash must be 64-char hex sha256");
    }
    if (!hasArtifact(vendorHash)) {
      throw new HttpError(409, `missing vendor artifact ${vendorHash}`);
    }
  }

  const action = body.action;
  if (action === "list_files") {
    const repoDir = ensureReadOnlyExploreTree(repoHash);
    const subdir = typeof body.subdir === "string" ? body.subdir.trim().replace(/^\/+/, "") : "";
    const startDir = subdir ? resolve(repoDir, subdir) : repoDir;
    if (startDir !== repoDir && !startDir.startsWith(repoDir + sep)) {
      throw new HttpError(400, "subdir escapes repository root");
    }
    const maxEntries = Math.min(500, Math.max(1, Number(body.max_entries ?? 200) || 200));
    const files = [];
    if (existsSync(startDir)) {
      walkRepoFiles(repoDir, startDir, files, maxEntries);
    }
    return { ok: true, action, files, truncated: files.length >= maxEntries, duration_ms: Date.now() - started };
  }

  if (action === "read_file") {
    const repoDir = ensureReadOnlyExploreTree(repoHash);
    const relPath = typeof body.path === "string" ? body.path.trim().replace(/^\/+/, "") : "";
    if (!relPath) throw new HttpError(400, "path is required");
    const target = resolve(repoDir, relPath);
    if (!target.startsWith(repoDir + sep)) {
      throw new HttpError(400, "path escapes repository root");
    }
    if (!existsSync(target) || !lstatSync(target).isFile()) {
      throw new HttpError(404, `file not found: ${relPath}`);
    }
    const raw = readFileSync(target);
    if (raw.includes(0)) {
      throw new HttpError(400, `binary file cannot be read as text: ${relPath}`);
    }
    const allLines = raw.toString("utf8").split("\n");
    const startLine = Math.max(1, Number(body.start_line ?? 1) || 1);
    const requestedEnd = Number(body.end_line ?? startLine + 249) || startLine + 249;
    const endLine = Math.min(allLines.length, Math.max(startLine, Math.min(requestedEnd, startLine + 399)));
    const slice = allLines
      .slice(startLine - 1, endLine)
      .map((line, i) => `${startLine + i}: ${line}`)
      .join("\n")
      .slice(0, 32 * 1024);
    return {
      ok: true,
      action,
      path: relPath,
      start_line: startLine,
      end_line: endLine,
      total_lines: allLines.length,
      content: slice,
      duration_ms: Date.now() - started,
    };
  }

  if (action === "grep") {
    const repoDir = ensureReadOnlyExploreTree(repoHash);
    const query = typeof body.query === "string" ? body.query.trim() : "";
    if (!query || query.length > 200) throw new HttpError(400, "query must be 1..200 chars");
    const pathPrefix = typeof body.path_prefix === "string" ? body.path_prefix.trim().replace(/^\/+/, "") : "";
    const startDir = pathPrefix ? resolve(repoDir, pathPrefix) : repoDir;
    if (startDir !== repoDir && !startDir.startsWith(repoDir + sep)) {
      throw new HttpError(400, "path_prefix escapes repository root");
    }
    const maxMatches = Math.min(100, Math.max(1, Number(body.max_matches ?? 40) || 40));
    const files = [];
    if (existsSync(startDir)) walkRepoFiles(repoDir, startDir, files, 2000);
    const needle = query.toLowerCase();
    const matches = [];
    for (const f of files) {
      if (matches.length >= maxMatches) break;
      const full = join(repoDir, f);
      try {
        const st = statSync(full);
        if (st.size > 512 * 1024) continue;
        const buf = readFileSync(full);
        if (buf.includes(0)) continue;
        const lines = buf.toString("utf8").split("\n");
        for (let i = 0; i < lines.length; i++) {
          if (lines[i].toLowerCase().includes(needle)) {
            matches.push({ path: f, line: i + 1, text: lines[i].slice(0, 220) });
            if (matches.length >= maxMatches) break;
          }
        }
      } catch {
        // skip unreadable file
      }
    }
    return { ok: true, action, query, matches, truncated: matches.length >= maxMatches, duration_ms: Date.now() - started };
  }

  if (action === "run_cmd") {
    const cmd = typeof body.cmd === "string" ? body.cmd.trim() : "";
    if (!cmd || cmd.length > 4000) throw new HttpError(400, "cmd must be 1..4000 chars");
    const timeoutMs = Math.min(60_000, Math.max(5_000, (Number(body.timeout_sec ?? 45) || 45) * 1000));
    const jobDir = join(WORK_DIR, `explore-${Date.now()}-${randomBytes(4).toString("hex")}`);
    const repoDir = join(jobDir, "repo");
    const vendorDir = join(jobDir, "vendor");
    mkdirSync(repoDir, { recursive: true });
    const timed = withTimeoutSignal(signal, timeoutMs);
    try {
      extractArchiveSafe(artifactPath(repoHash), repoDir, { stripSingleTopDir: true });
      let hasVendor = false;
      if (vendorHash) {
        mkdirSync(vendorDir, { recursive: true });
        extractArchiveSafe(artifactPath(vendorHash), vendorDir);
        hasVendor = true;
      }
      const env = makeSanitizedEnv(jobDir, hasVendor ? vendorDir : null, "explore");
      const out = await runSubprocess("/bin/sh", ["-c", cmd], repoDir, timed.signal, env);
      return {
        ok: out.exit_code === 0,
        action,
        exit_code: out.exit_code,
        stdout: out.stdout.slice(0, 24 * 1024),
        stderr: out.stderr.slice(0, 12 * 1024),
        duration_ms: Date.now() - started,
      };
    } finally {
      timed.cleanup();
      rmSync(jobDir, { recursive: true, force: true });
    }
  }

  throw new HttpError(400, `unknown explore action '${String(action)}'`);
}

export function createVerifierServer() {
  return createServer(async (req, res) => {
    const ac = new AbortController();
    res.on("close", () => {
      if (!res.writableEnded) ac.abort();
    });
    try {
      const url = new URL(req.url ?? "/", `http://${req.headers.host ?? "localhost"}`);
      const pathname = url.pathname;
      const method = req.method ?? "GET";

      if (method === "GET" && pathname === "/health") {
        return sendJson(res, 200, { ok: true, verifier_id: VERIFIER_ID });
      }
      if (method === "POST" && pathname === "/internal/artifacts/check") {
        const body = await readJson(req);
        const hashes = Array.isArray(body.hashes) ? body.hashes : [];
        const present = [];
        const missing = [];
        for (const h of hashes) {
          if (hasArtifact(h)) present.push(h);
          else missing.push(h);
        }
        return sendJson(res, 200, { present, missing });
      }
      const artMatch = /^\/internal\/artifacts\/([0-9a-f]{64})$/.exec(pathname);
      if (artMatch) {
        const hash = artMatch[1];
        if (method === "HEAD") {
          res.writeHead(hasArtifact(hash) ? 200 : 404);
          return res.end();
        }
        if (method === "PUT") {
          const buf = await readBody(req);
          return sendJson(res, 200, storeArtifact(hash, buf));
        }
      }
      if (method === "POST" && pathname === "/internal/verify") {
        const out = await handleVerify(req, ac.signal);
        return sendJson(res, 200, out);
      }
      if (method === "POST" && pathname === "/internal/explore") {
        const out = await handleExplore(req, ac.signal);
        return sendJson(res, 200, out);
      }
      return sendJson(res, 404, { error: `not found: ${method} ${pathname}` });
    } catch (err) {
      if (res.writableEnded) return;
      const status = err instanceof HttpError ? err.status : 500;
      return sendJson(res, status, { error: err?.message ?? String(err) });
    }
  });
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const server = createVerifierServer();
  server.listen(PORT, HOST, () => {
    console.log(JSON.stringify({ event: "listening", host: HOST, port: PORT, verifier_id: VERIFIER_ID }));
  });
}
