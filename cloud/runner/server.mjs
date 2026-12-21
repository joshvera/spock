#!/usr/bin/env node
// Lightweight HTTP runner server executing inside each Cloudflare Container instance
// (and runnable directly on macOS/Linux for local integration tests).
//
// Zero external npm dependencies: uses only Node.js built-in modules.

import { createHash, randomBytes } from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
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

const PORT = Number(process.env.PORT ?? "8080");
const HOST = process.env.HOST ?? "0.0.0.0";
const SPOCK_BIN = process.env.SPOCK_BIN ?? "spock";
const SPOCK_DST_WASM_BIN = process.env.SPOCK_DST_WASM_BIN ?? "spock-dst-wasm";
const ARTIFACT_DIR = resolve(process.env.SPOCK_ARTIFACT_DIR ?? "/var/cache/spock-artifacts");
const SNAPSHOT_DIR = resolve(process.env.SPOCK_SNAPSHOT_DIR ?? join(ARTIFACT_DIR, ".snapshots"));
const CWASM_DIR = resolve(process.env.SPOCK_CWASM_DIR ?? join(SNAPSHOT_DIR, ".cwasm-trusted"));
const WORK_DIR = resolve(process.env.SPOCK_WORK_DIR ?? "/tmp/spock-jobs");
const RUNNER_ID = process.env.RUNNER_ID ?? `local-${process.pid}`;
const MAX_BODY_BYTES = Number(process.env.MAX_BODY_BYTES ?? String(128 * 1024 * 1024));
const MAX_EXTRACTED_BYTES = Number(process.env.MAX_EXTRACTED_BYTES ?? String(256 * 1024 * 1024));
const MAX_EXTRACTED_FILES = Number(process.env.MAX_EXTRACTED_FILES ?? "10000");
const MAX_SUBPROCESS_OUTPUT_BYTES = Number(
  process.env.SPOCK_MAX_OUTPUT_BYTES ?? String(16 * 1024 * 1024),
);
const DEFAULT_CMD_TIMEOUT_MS = Number(process.env.SPOCK_CMD_TIMEOUT_MS ?? String(5 * 60 * 1000));
const MAX_ARTIFACT_CACHE_ENTRIES = Number(process.env.SPOCK_MAX_ARTIFACT_CACHE_ENTRIES ?? "2000");
const MAX_ARTIFACT_CACHE_BYTES = Number(
  process.env.SPOCK_MAX_ARTIFACT_CACHE_BYTES ?? String(2 * 1024 * 1024 * 1024),
);
const MAX_SNAPSHOT_CACHE_ENTRIES = Number(process.env.SPOCK_MAX_SNAPSHOT_CACHE_ENTRIES ?? "500");
const MAX_SNAPSHOT_CACHE_BYTES = Number(
  process.env.SPOCK_MAX_SNAPSHOT_CACHE_BYTES ?? String(1 * 1024 * 1024 * 1024),
);
const MAX_TAR_CONSECUTIVE_META_HEADERS = 16;
const MAX_TAR_META_HEADER_BYTES = 64 * 1024;
const KILL_GRACE_MS = Number(process.env.SPOCK_KILL_GRACE_MS ?? "2000");

mkdirSync(ARTIFACT_DIR, { recursive: true });
mkdirSync(SNAPSHOT_DIR, { recursive: true });
mkdirSync(CWASM_DIR, { recursive: true });
mkdirSync(WORK_DIR, { recursive: true });

const HEX_SHA256 = /^[0-9a-f]{64}$/;
// Reject ".", "..", leading ".", and any non-safe characters.
const SAFE_SNAPSHOT_ID = /^(?!\.\.?$)[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const SAFE_IDENTIFIER = /^[A-Za-z_][A-Za-z0-9_.:-]{0,127}$/;
const SAFE_MODEL_NAME = /^[A-Za-z_][A-Za-z0-9_.:=\[\],-]{0,255}$/;
const SAFE_MAX_MEMORY = /^[0-9]{1,9}(?:[KMGTP]i?B?|B)?$/i;
const ALLOWED_SOLVERS = new Set(["native", "z3", "cvc5"]);

const artifactLastAccess = new Map();
const snapshotLastAccess = new Map();
const cwasmLastAccess = new Map();

function isValidSnapshotId(id) {
  return typeof id === "string" && SAFE_SNAPSHOT_ID.test(id) && id !== "." && id !== ".." && !id.includes("..");
}

function evictLruDir(dir, accessMap, maxEntries, maxBytes, keepName = null, sidecarSuffix = null) {
  let names;
  try {
    names = readdirSync(dir);
  } catch {
    return;
  }
  const entries = [];
  let totalBytes = 0;
  for (const name of names) {
    if (name.startsWith(".") || name.endsWith(".tmp")) continue;
    if (sidecarSuffix && name.endsWith(sidecarSuffix)) continue;
    const full = join(dir, name);
    try {
      const st = statSync(full);
      if (!st.isFile()) continue;
      totalBytes += st.size;
      const lastUsed = accessMap.get(name) ?? st.mtimeMs;
      entries.push({ name, full, size: st.size, lastUsed });
    } catch {
      // ignore concurrent unlink
    }
  }
  if (entries.length <= maxEntries && totalBytes <= maxBytes) return;
  entries.sort((a, b) => a.lastUsed - b.lastUsed);
  let remaining = entries.length;
  for (const e of entries) {
    if (remaining <= maxEntries && totalBytes <= maxBytes) break;
    if (e.name === keepName) continue;
    try {
      rmSync(e.full, { force: true });
      if (sidecarSuffix) {
        rmSync(`${e.full}${sidecarSuffix}`, { force: true });
      }
      accessMap.delete(e.name);
      remaining -= 1;
      totalBytes -= e.size;
    } catch {
      // ignore
    }
  }
}

function snapshotPath(id) {
  if (!isValidSnapshotId(id)) {
    throw new HttpError(400, `invalid snapshot id: ${String(id)}`);
  }
  return join(SNAPSHOT_DIR, id);
}

function hasSnapshot(id) {
  if (!isValidSnapshotId(id)) return false;
  try {
    const ok = statSync(join(SNAPSHOT_DIR, id)).isFile();
    if (ok) snapshotLastAccess.set(id, Date.now());
    return ok;
  } catch {
    return false;
  }
}

function storeSnapshot(id, buf) {
  const path = snapshotPath(id);
  if (hasSnapshot(id)) {
    snapshotLastAccess.set(id, Date.now());
    return { id, size: buf.length, existed: true };
  }
  const tmp = join(SNAPSHOT_DIR, `${id}.${process.pid}.${randomBytes(6).toString("hex")}.tmp`);
  writeFileSync(tmp, buf);
  try {
    renameSync(tmp, path);
  } catch (err) {
    rmSync(tmp, { force: true });
    if (!hasSnapshot(id)) throw err;
  }
  snapshotLastAccess.set(id, Date.now());
  evictLruDir(SNAPSHOT_DIR, snapshotLastAccess, MAX_SNAPSHOT_CACHE_ENTRIES, MAX_SNAPSHOT_CACHE_BYTES, id);
  return { id, size: buf.length, existed: false };
}

function trustedCwasmPath(id) {
  if (!isValidSnapshotId(id)) {
    throw new HttpError(400, `invalid cwasm snapshot id: ${String(id)}`);
  }
  return join(CWASM_DIR, id);
}

function trustedCwasmMetaPath(id) {
  return `${trustedCwasmPath(id)}.meta.json`;
}

function hasTrustedCwasm(id) {
  if (!isValidSnapshotId(id)) return false;
  const binPath = join(CWASM_DIR, id);
  const metaPath = `${binPath}.meta.json`;
  try {
    if (!statSync(binPath).isFile() || !statSync(metaPath).isFile()) return false;
    const meta = JSON.parse(readFileSync(metaPath, "utf8"));
    if (!meta || meta.precompiled !== true || typeof meta.sha256 !== "string") return false;
    const actualSha = createHash("sha256").update(readFileSync(binPath)).digest("hex");
    if (actualSha !== meta.sha256) return false;
    cwasmLastAccess.set(id, Date.now());
    return true;
  } catch {
    return false;
  }
}

function storeTrustedCwasm(id, buf, wasmHash = null) {
  const binPath = trustedCwasmPath(id);
  const metaPath = trustedCwasmMetaPath(id);
  const sha256 = createHash("sha256").update(buf).digest("hex");
  const suffix = `${process.pid}.${randomBytes(6).toString("hex")}.tmp`;
  const tmpBin = join(CWASM_DIR, `${id}.${suffix}`);
  const tmpMeta = join(CWASM_DIR, `${id}.meta.${suffix}`);
  writeFileSync(tmpBin, buf);
  writeFileSync(
    tmpMeta,
    JSON.stringify({
      precompiled: true,
      sha256,
      ...(wasmHash ? { wasm_hash: wasmHash } : {}),
      created_at: Date.now(),
    }),
  );
  try {
    renameSync(tmpBin, binPath);
    renameSync(tmpMeta, metaPath);
  } catch (err) {
    rmSync(tmpBin, { force: true });
    rmSync(tmpMeta, { force: true });
    throw err;
  }
  cwasmLastAccess.set(id, Date.now());
  evictLruDir(
    CWASM_DIR,
    cwasmLastAccess,
    MAX_SNAPSHOT_CACHE_ENTRIES,
    MAX_SNAPSHOT_CACHE_BYTES,
    id,
    ".meta.json",
  );
  return { id, size: buf.length, sha256 };
}

function hasExecutable(bin) {
  if (bin.includes("/") || bin.includes("\\")) {
    return existsSync(bin);
  }
  const probe = spawnSync("which", [bin], { stdio: "ignore" });
  return probe.status === 0;
}

function detectVersion() {
  const res = spawnSync(SPOCK_BIN, ["--version"], { encoding: "utf8", timeout: 5000 });
  if (res.status === 0) {
    return res.stdout.trim();
  }
  return "spock unknown";
}

function detectRuntimes() {
  const runtimes = ["check", "prove"];
  if (hasExecutable(SPOCK_DST_WASM_BIN)) {
    runtimes.unshift("wasm");
  }
  if (hasExecutable("node")) {
    runtimes.push("js");
  }
  if (hasExecutable("python3")) {
    runtimes.push("python");
  }
  return runtimes;
}

const SPOCK_VERSION = detectVersion();
const RUNTIMES = detectRuntimes();

function artifactPath(hash) {
  if (!HEX_SHA256.test(hash)) {
    throw new HttpError(400, `invalid sha256 hash: ${hash}`);
  }
  return join(ARTIFACT_DIR, hash);
}

function hasArtifact(hash) {
  if (!HEX_SHA256.test(hash)) return false;
  try {
    const ok = statSync(join(ARTIFACT_DIR, hash)).isFile();
    if (ok) artifactLastAccess.set(hash, Date.now());
    return ok;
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
  // Keep existing file untouched so mtime stays stable for spock-dst-wasm .cwasm cache.
  if (hasArtifact(expectedHash)) {
    artifactLastAccess.set(expectedHash, Date.now());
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
  artifactLastAccess.set(expectedHash, Date.now());
  evictLruDir(ARTIFACT_DIR, artifactLastAccess, MAX_ARTIFACT_CACHE_ENTRIES, MAX_ARTIFACT_CACHE_BYTES, expectedHash);
  return { hash: expectedHash, size: buf.length, existed: false };
}

function safeRelPath(p, { allowDot = false } = {}) {
  if (typeof p !== "string" || p.length === 0 || p.includes("\0")) {
    throw new HttpError(400, `invalid file path: ${String(p)}`);
  }
  const stripped = p.replace(/^(?:\.\/)+/, "");
  const norm = normalize(stripped);
  if (allowDot && (p === "." || p === "./" || norm === ".")) {
    return ".";
  }
  if (
    !norm ||
    norm === "." ||
    norm.startsWith("/") ||
    norm.startsWith("..") ||
    norm.startsWith("-")
  ) {
    throw new HttpError(400, `path traversal or flag-like path rejected: ${p}`);
  }
  const segments = norm.split(/[\\/]/);
  for (const seg of segments) {
    if (seg === ".." || seg.startsWith("-")) {
      throw new HttpError(400, `disallowed path segment rejected: ${p}`);
    }
  }
  return norm;
}

function validateIdentifier(val, fieldName) {
  if (typeof val !== "string" || !SAFE_IDENTIFIER.test(val) || val.startsWith("-")) {
    throw new HttpError(400, `invalid ${fieldName}: ${String(val)}`);
  }
  return val;
}

function validateModelName(val) {
  if (typeof val !== "string" || !SAFE_MODEL_NAME.test(val) || val.startsWith("-")) {
    throw new HttpError(400, `invalid model: ${String(val)}`);
  }
  return val;
}

function validateMaxMemory(val) {
  if (typeof val !== "string" || !SAFE_MAX_MEMORY.test(val)) {
    throw new HttpError(400, `invalid max_memory: ${String(val)}`);
  }
  return val;
}

function stripSpockLineComments(src) {
  let out = "";
  let inStr = false;
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (inStr) {
      out += ch;
      if (ch === "\\" && i + 1 < src.length) {
        out += src[++i];
      } else if (ch === '"') {
        inStr = false;
      }
      continue;
    }
    if (ch === '"') {
      inStr = true;
      out += ch;
    } else if (ch === "/" && src[i + 1] === "/") {
      while (i < src.length && src[i] !== "\n") i++;
      if (i < src.length && src[i] === "\n") out += "\n";
    } else {
      out += ch;
    }
  }
  return out;
}

function extractTestBlockExecEntry(specSource, testName) {
  const clean = stripSpockLineComments(specSource);
  const blocks = new Map();
  const re = /\btest\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{/g;
  let m;
  while ((m = re.exec(clean)) !== null) {
    const name = m[1];
    let depth = 1;
    let i = m.index + m[0].length;
    const bodyStart = i;
    let inStr = false;
    while (i < clean.length && depth > 0) {
      const ch = clean[i];
      if (ch === '"' && clean[i - 1] !== "\\") {
        inStr = !inStr;
      } else if (!inStr) {
        if (ch === "{") depth += 1;
        else if (ch === "}") depth -= 1;
      }
      i += 1;
    }
    if (depth === 0) {
      blocks.set(name, clean.slice(bodyStart, i - 1));
    }
  }
  if (!blocks.has(testName)) return null;
  const visited = new Set();
  const resolveBlock = (name) => {
    if (visited.has(name)) return { runtime: undefined, entry: undefined };
    visited.add(name);
    const body = blocks.get(name) ?? "";
    let base = { runtime: undefined, entry: undefined };
    const inherit = /\.\.([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body);
    if (inherit && blocks.has(inherit[1])) {
      base = resolveBlock(inherit[1]);
    }
    const runtime = /\bruntime\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body)?.[1] ?? base.runtime;
    const entry = /\bentry\s*=\s*"([^"]+)"\s*;/.exec(body)?.[1] ?? base.entry;
    return { runtime, entry };
  };
  const resolved = resolveBlock(testName);
  return resolved.runtime === "exec" && resolved.entry ? resolved.entry : null;
}

function chmodIfInsideJobDir(jobDir, dest) {
  const checkRel = relative(jobDir, dest);
  if (checkRel.startsWith("..") || checkRel.startsWith("/") || checkRel === "") {
    return;
  }
  try {
    if (existsSync(dest) && statSync(dest).isFile()) {
      chmodSync(dest, 0o755);
    }
  } catch {
    // ignore
  }
}

function validateFilter(val) {
  if (
    typeof val !== "string" ||
    val.length === 0 ||
    val.length > 128 ||
    val.startsWith("-") ||
    /[\x00-\x1f\x7f]/.test(val)
  ) {
    throw new HttpError(400, `invalid filter: ${String(val)}`);
  }
  return val;
}

function validateSolver(val) {
  if (typeof val !== "string" || !ALLOWED_SOLVERS.has(val)) {
    throw new HttpError(400, `invalid solver '${String(val)}' (expected native, z3, or cvc5)`);
  }
  return val;
}

function validateIntFlag(val, fieldName, min, max) {
  const n = typeof val === "number" ? val : typeof val === "string" && /^\d+$/.test(val) ? Number(val) : NaN;
  if (!Number.isSafeInteger(n) || n < min || n > max) {
    throw new HttpError(400, `invalid ${fieldName}: ${String(val)}`);
  }
  return String(n);
}

function validatePositiveNumberFlag(val, fieldName, min, max) {
  const n =
    typeof val === "number"
      ? val
      : typeof val === "string" && /^\d+(?:\.\d+)?$/.test(val)
        ? Number(val)
        : NaN;
  if (!Number.isFinite(n) || n < min || n > max) {
    throw new HttpError(400, `invalid ${fieldName}: ${String(val)}`);
  }
  return String(n);
}

// Host-only spock-dst-wasm flags that must never be accepted via guest extra_args (R2-BE-04).
const DISALLOWED_WASM_HOST_FLAGS = [
  "--vfs-dir",
  "--vfs-mount",
  "--warm",
  "--snapshot-save",
  "--snapshot-load",
  "--precompile",
];

function validateExtraArgs(extraArgs) {
  if (extraArgs === undefined || extraArgs === null) return [];
  if (!Array.isArray(extraArgs) || extraArgs.length > 64) {
    throw new HttpError(400, "extra_args must be an array of at most 64 strings");
  }
  const out = [];
  for (const a of extraArgs) {
    if (typeof a !== "string" || a.length > 1024 || a.includes("\0")) {
      throw new HttpError(400, "invalid element in extra_args");
    }
    for (const flag of DISALLOWED_WASM_HOST_FLAGS) {
      if (a === flag || a.startsWith(`${flag}=`)) {
        throw new HttpError(400, `disallowed host flag in extra_args: ${flag}`);
      }
    }
    out.push(a);
  }
  return out;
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

/** Safe zero-dep POSIX ustar tar extractor: regular files + dirs only, explicit 400 on links/devices, bounded size & file count. */
function extractTarArchive(tarPath, targetDir, limits = {}) {
  const maxBytes = limits.maxBytes ?? MAX_EXTRACTED_BYTES;
  const maxFiles = limits.maxFiles ?? MAX_EXTRACTED_FILES;
  const maxTotalMetaHeaders = maxFiles * 2 + 64;
  const buf = readFileSync(tarPath);
  let offset = 0;
  let paxPath = null;
  let totalBytes = 0;
  let totalFiles = 0;
  let totalMetaHeaders = 0;
  let consecutiveMetaHeaders = 0;
  while (offset + 512 <= buf.length) {
    const prevOffset = offset;
    const header = buf.subarray(offset, offset + 512);
    // Two consecutive zero blocks mark end-of-archive.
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
    const size = parseTarOctal(header, 124, 12, "size", maxBytes);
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

    // PAX extended header ('x' = 120) or PAX global header ('g' = 103)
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
    // GNU LongLink ('L' = 76)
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

    // Explicitly reject symlinks ('2'), hardlinks ('1'), devices ('3','4'), FIFOs ('6'), and any other non-regular/non-dir entry.
    if (typeFlag !== 0 && typeFlag !== 48 && typeFlag !== 53) {
      const label = typeFlag >= 32 && typeFlag < 127 ? String.fromCharCode(typeFlag) : String(typeFlag);
      throw new HttpError(
        400,
        `tar entry '${entryName}' has disallowed type '${label}' (symlinks/hardlinks/devices are forbidden)`,
      );
    }

    totalFiles += 1;
    if (totalFiles > maxFiles) {
      throw new HttpError(400, `tar archive exceeds max file count (${maxFiles})`);
    }

    const cleaned = entryName.replace(/^\.?\//, "").replace(/\/+$/, "");
    if (!cleaned || cleaned === ".") continue;
    const rel = safeRelPath(cleaned);
    const dest = resolve(targetDir, rel);
    const checkRel = relative(targetDir, dest);
    if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
      throw new HttpError(400, `tar entry escapes workspace: ${entryName}`);
    }
    if (typeFlag === 53) {
      mkdirSync(dest, { recursive: true });
    } else {
      totalBytes += size;
      if (totalBytes > maxBytes) {
        throw new HttpError(400, `tar archive exceeds max extracted size (${maxBytes} bytes)`);
      }
      mkdirSync(dirname(dest), { recursive: true });
      writeFileSync(dest, buf.subarray(dataStart, dataEnd));
    }
  }
}

function materializeWorkspace(files) {
  if (!Array.isArray(files) || files.length === 0) {
    throw new HttpError(400, "files array must be non-empty");
  }
  const jobDir = join(WORK_DIR, `job-${Date.now()}-${randomBytes(6).toString("hex")}`);
  mkdirSync(jobDir, { recursive: true });
  try {
    for (const file of files) {
      const src = artifactPath(file.hash);
      if (!existsSync(src)) {
        throw new HttpError(422, `missing artifact ${file.hash} for ${file.path}`);
      }
      artifactLastAccess.set(file.hash, Date.now());
      if (file.extract === true) {
        const targetSub =
          !file.path || file.path === "." || file.path === "./"
            ? jobDir
            : resolve(jobDir, safeRelPath(file.path));
        const checkRel = relative(jobDir, targetSub);
        if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
          throw new HttpError(400, `bundle path escapes workspace: ${file.path}`);
        }
        mkdirSync(targetSub, { recursive: true });
        extractTarArchive(src, targetSub);
        continue;
      }
      const rel = safeRelPath(file.path);
      const dest = resolve(jobDir, rel);
      const checkRel = relative(jobDir, dest);
      if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
        throw new HttpError(400, `path escapes workspace: ${file.path}`);
      }
      mkdirSync(dirname(dest), { recursive: true });
      copyFileSync(src, dest);
    }
    return jobDir;
  } catch (err) {
    rmSync(jobDir, { recursive: true, force: true });
    throw err;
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
      // ignore ESRCH / already exited
    }
  }
}

/**
 * Spawn a detached process group so aborting `signal` kills the entire subtree
 * (parent + any child `spock-dst-wasm` workers) via `-pid` SIGTERM -> SIGKILL escalation.
 */
function runSubprocess(bin, args, cwd, signal, extraEnv = {}) {
  return new Promise((resolveRun, rejectRun) => {
    const started = Date.now();
    const env = { ...process.env, ...extraEnv };
    if (SPOCK_DST_WASM_BIN.includes("/")) {
      const dir = dirname(SPOCK_DST_WASM_BIN);
      env.PATH = `${dir}:${env.PATH ?? ""}`;
    }
    const child = spawn(bin, args, {
      cwd,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: true,
    });

    const stdoutChunks = [];
    const stderrChunks = [];
    let stdoutBytes = 0;
    let stderrBytes = 0;
    child.stdout.on("data", (c) => {
      if (stdoutBytes >= MAX_SUBPROCESS_OUTPUT_BYTES) return;
      const rem = MAX_SUBPROCESS_OUTPUT_BYTES - stdoutBytes;
      const slice = c.length <= rem ? c : c.subarray(0, rem);
      stdoutChunks.push(slice);
      stdoutBytes += slice.length;
    });
    child.stderr.on("data", (c) => {
      if (stderrBytes >= MAX_SUBPROCESS_OUTPUT_BYTES) return;
      const rem = MAX_SUBPROCESS_OUTPUT_BYTES - stderrBytes;
      const slice = c.length <= rem ? c : c.subarray(0, rem);
      stderrChunks.push(slice);
      stderrBytes += slice.length;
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
        killTimer = setTimeout(() => {
          killProcessGroup(child.pid, "SIGKILL");
        }, KILL_GRACE_MS);
        killTimer.unref?.();
      }
    };

    if (signal) {
      if (signal.aborted) {
        onAbort();
      } else {
        signal.addEventListener("abort", onAbort, { once: true });
      }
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
        runner_id: RUNNER_ID,
      });
    });
  });
}

function withTimeoutSignal(parentSignal, timeoutMs) {
  if (timeoutMs === null || timeoutMs === undefined) {
    return { signal: parentSignal, cleanup: () => {} };
  }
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

function runSpock(args, cwd, signal, extraEnv = {}) {
  return runSubprocess(SPOCK_BIN, args, cwd, signal, extraEnv);
}

class HttpError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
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

async function handleTest(req, signal) {
  const body = await readJson(req);
  const {
    files,
    spec,
    test_name,
    seed_start = 0,
    seed_end = 1,
    steps,
    root,
    single_seed = false,
    snapshot_id = null,
    cwasm_snapshot_id = null,
    entry_bins = [],
    runtime_cmds = [],
    shard_timeout_ms = null,
  } = body;

  if (typeof spec !== "string" || typeof test_name !== "string") {
    throw new HttpError(400, "spec and test_name are required");
  }
  const safeSpec = safeRelPath(spec);
  const safeTestName = validateIdentifier(test_name, "test_name");
  const start = Number(seed_start);
  const end = Number(seed_end);
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end <= start) {
    throw new HttpError(400, `invalid seed range [${seed_start}, ${seed_end})`);
  }

  const jobDir = materializeWorkspace(files);
  try {
    const cliArgs = ["test", "--local", "--json", "--test", safeTestName];
    if (single_seed && end - start === 1) {
      cliArgs.push("--seed", String(start));
    } else {
      cliArgs.push("--seed-start", String(start), "--seeds", String(end - start));
    }
    if (steps !== undefined && steps !== null) {
      cliArgs.push("--steps", validateIntFlag(steps, "steps", 1, 10_000_000));
    }
    if (typeof root === "string" && root.length > 0) {
      cliArgs.push("--root", safeRelPath(root, { allowDot: true }));
    }
    if (Array.isArray(runtime_cmds) && runtime_cmds.length > 0) {
      throw new HttpError(
        400,
        "runtime_cmds overrides are disabled in cloud runner for security; use built-in runtimes",
      );
    }
    if (Array.isArray(entry_bins)) {
      for (const eb of entry_bins) {
        if (typeof eb !== "string" || !eb.includes("=")) {
          throw new HttpError(400, `invalid entry_bin '${String(eb)}'`);
        }
        const eq = eb.indexOf("=");
        const name = eb.slice(0, eq).trim();
        const rel = safeRelPath(eb.slice(eq + 1).trim());
        if (!/^[A-Za-z0-9_.-]{1,64}$/.test(name) || name.startsWith("-")) {
          throw new HttpError(400, `invalid entry_bin name '${name}'`);
        }
        const dest = resolve(jobDir, rel);
        const checkRel = relative(jobDir, dest);
        if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
          throw new HttpError(400, `entry_bin escapes workspace: ${eb}`);
        }
        chmodIfInsideJobDir(jobDir, dest);
        cliArgs.push("--entry-bin", `${name}=${rel}`);
      }
    }
    // Restore executable bit on `runtime = exec` entry files materialized from content-addressed artifacts.
    if (Array.isArray(files)) {
      for (const f of files) {
        if (!f || f.extract === true || typeof f.path !== "string") continue;
        if (f.kind === "exec" || f.kind === "bin" || f.executable === true) {
          chmodIfInsideJobDir(jobDir, resolve(jobDir, safeRelPath(f.path)));
        }
      }
    }
    const specAbs = resolve(jobDir, safeSpec);
    try {
      if (existsSync(specAbs) && statSync(specAbs).size <= 2 * 1024 * 1024) {
        const execEntry = extractTestBlockExecEntry(readFileSync(specAbs, "utf8"), safeTestName);
        if (execEntry && !execEntry.startsWith("/") && !execEntry.includes("\0")) {
          chmodIfInsideJobDir(jobDir, resolve(jobDir, execEntry));
          chmodIfInsideJobDir(jobDir, resolve(dirname(specAbs), execEntry));
        }
      }
    } catch {
      // non-fatal; spock itself reports spec parse issues
    }
    cliArgs.push("--", safeSpec);

    const extraEnv = {};
    if (typeof snapshot_id === "string" && snapshot_id.length > 0) {
      const sp = snapshotPath(snapshot_id);
      if (!existsSync(sp)) {
        throw new HttpError(422, `missing snapshot ${snapshot_id} in container cache`);
      }
      extraEnv.SPOCK_WASI_SNAPSHOT = sp;
    }
    // RUN-01: NEVER load user-uploaded .cwasm from SNAPSHOT_DIR into SPOCK_CWASM_FILE.
    // Only load server-precompiled snapshots stored in trusted CWASM_DIR with verified metadata.
    if (typeof cwasm_snapshot_id === "string" && cwasm_snapshot_id.length > 0) {
      const cp = trustedCwasmPath(cwasm_snapshot_id);
      if (hasTrustedCwasm(cwasm_snapshot_id)) {
        extraEnv.SPOCK_CWASM_FILE = cp;
      }
    }

    const timeoutMs =
      typeof shard_timeout_ms === "number" && Number.isFinite(shard_timeout_ms)
        ? Math.min(3_600_000, Math.max(10_000, Math.floor(shard_timeout_ms)))
        : null;
    const timed = withTimeoutSignal(signal, timeoutMs);
    let res;
    try {
      res = await runSpock(cliArgs, jobDir, timed.signal, extraEnv);
    } finally {
      timed.cleanup();
    }
    let results;
    try {
      results = JSON.parse(res.stdout);
    } catch {
      throw new HttpError(
        500,
        `spock test returned non-JSON output (exit ${res.exit_code}): ${res.stderr || res.stdout}`,
      );
    }
    if (!Array.isArray(results) || results.length === 0) {
      throw new HttpError(404, `test '${test_name}' not found in ${spec}`);
    }
    // Select exact test_name match when filter matches multiple names.
    const matched = results.find((r) => r.name === test_name) ?? results[0];
    return {
      result: matched,
      seed_start: start,
      seed_end: end,
      elapsed_ms: res.elapsed_ms,
      runner_id: RUNNER_ID,
      exit_code: res.exit_code,
    };
  } finally {
    rmSync(jobDir, { recursive: true, force: true });
  }
}

async function handleCheck(req, signal) {
  const body = await readJson(req);
  const cliArgs = ["check", "--local"];
  if (body.model !== undefined && body.model !== null && body.model !== "") {
    cliArgs.push("--model", validateModelName(body.model));
  }
  if (body.filter !== undefined && body.filter !== null && body.filter !== "") {
    cliArgs.push("--filter", validateFilter(body.filter));
  }
  if (body.root !== undefined && body.root !== null && body.root !== "") {
    cliArgs.push("--root", safeRelPath(body.root, { allowDot: true }));
  }
  if (body.json) cliArgs.push("--json");
  if (body.quiet) cliArgs.push("--quiet");
  if (body.ignore_expect) cliArgs.push("--ignore-expect");
  if (body.no_cache) cliArgs.push("--no-cache");
  if (body.workers != null) {
    cliArgs.push("--workers", validateIntFlag(body.workers, "workers", 1, 256));
  }
  if (body.max_distinct != null) {
    cliArgs.push("--max-distinct", validateIntFlag(body.max_distinct, "max_distinct", 0, 1_000_000_000));
  }
  if (body.max_memory !== undefined && body.max_memory !== null && body.max_memory !== "") {
    cliArgs.push("--max-memory", validateMaxMemory(body.max_memory));
  }
  if (body.symbolic) {
    cliArgs.push("--symbolic");
    if (body.depth != null) {
      cliArgs.push("--depth", validateIntFlag(body.depth, "depth", 1, 100_000));
    }
    if (body.solver !== undefined && body.solver !== null && body.solver !== "") {
      cliArgs.push("--solver", validateSolver(body.solver));
    }
    if (body.timeout != null) {
      cliArgs.push("--timeout", validatePositiveNumberFlag(body.timeout, "timeout", 0.1, 3600));
    }
    if (body.dump_smt) cliArgs.push("--dump-smt");
  } else {
    if (body.exact) {
      cliArgs.push("--exact");
    } else {
      if (body.no_coi) cliArgs.push("--no-coi");
      if (body.no_por) cliArgs.push("--no-por");
      if (body.auto_symmetry) cliArgs.push("--auto-symmetry");
    }
  }
  const safePaths = [];
  if (Array.isArray(body.paths)) {
    for (const p of body.paths) {
      safePaths.push(safeRelPath(p, { allowDot: true }));
    }
  }
  if (safePaths.length > 0) {
    cliArgs.push("--", ...safePaths);
  }

  const jobDir = materializeWorkspace(body.files);
  const timeoutMs =
    typeof body.timeout_ms === "number" && Number.isFinite(body.timeout_ms)
      ? Math.min(3_600_000, Math.max(5_000, Math.floor(body.timeout_ms)))
      : DEFAULT_CMD_TIMEOUT_MS;
  const timed = withTimeoutSignal(signal, timeoutMs);
  try {
    return await runSpock(cliArgs, jobDir, timed.signal);
  } finally {
    timed.cleanup();
    rmSync(jobDir, { recursive: true, force: true });
  }
}

async function handleProve(req, signal) {
  const body = await readJson(req);
  const cliArgs = ["prove", "--local"];
  if (body.model !== undefined && body.model !== null && body.model !== "") {
    cliArgs.push("--model", validateModelName(body.model));
  }
  if (body.filter !== undefined && body.filter !== null && body.filter !== "") {
    cliArgs.push("--filter", validateFilter(body.filter));
  }
  if (body.root !== undefined && body.root !== null && body.root !== "") {
    cliArgs.push("--root", safeRelPath(body.root, { allowDot: true }));
  }
  if (body.json) cliArgs.push("--json");
  if (body.quiet) cliArgs.push("--quiet");
  if (body.ignore_expect) cliArgs.push("--ignore-expect");
  if (body.no_cache) cliArgs.push("--no-cache");
  if (body.workers != null) {
    cliArgs.push("--workers", validateIntFlag(body.workers, "workers", 1, 256));
  }
  if (body.solver !== undefined && body.solver !== null && body.solver !== "") {
    cliArgs.push("--solver", validateSolver(body.solver));
  }
  if (body.timeout != null) {
    cliArgs.push("--timeout", validatePositiveNumberFlag(body.timeout, "timeout", 0.1, 3600));
  }
  if (body.no_vacuity) cliArgs.push("--no-vacuity");
  if (body.dump_smt) cliArgs.push("--dump-smt");
  if (body.triage_depth != null) {
    cliArgs.push("--triage-depth", validateIntFlag(body.triage_depth, "triage_depth", 0, 100_000));
  }
  const safePaths = [];
  if (Array.isArray(body.paths)) {
    for (const p of body.paths) {
      safePaths.push(safeRelPath(p, { allowDot: true }));
    }
  }
  if (safePaths.length > 0) {
    cliArgs.push("--", ...safePaths);
  }

  const jobDir = materializeWorkspace(body.files);
  const timeoutMs =
    typeof body.timeout_ms === "number" && Number.isFinite(body.timeout_ms)
      ? Math.min(3_600_000, Math.max(5_000, Math.floor(body.timeout_ms)))
      : DEFAULT_CMD_TIMEOUT_MS;
  const timed = withTimeoutSignal(signal, timeoutMs);
  try {
    return await runSpock(cliArgs, jobDir, timed.signal);
  } finally {
    timed.cleanup();
    rmSync(jobDir, { recursive: true, force: true });
  }
}

export function createRunnerServer() {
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
        return sendJson(res, 200, {
          ok: true,
          runner_id: RUNNER_ID,
          spock_version: SPOCK_VERSION,
          runtimes: RUNTIMES,
        });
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
          const stored = storeArtifact(hash, buf);
          return sendJson(res, 200, stored);
        }
      }

      if (method === "POST" && pathname === "/internal/snapshots/check") {
        const body = await readJson(req);
        const ids = Array.isArray(body.ids) ? body.ids : [];
        const present = [];
        const missing = [];
        for (const id of ids) {
          if (hasSnapshot(id)) present.push(id);
          else missing.push(id);
        }
        return sendJson(res, 200, { present, missing });
      }

      if (method === "POST" && pathname === "/internal/snapshots/capture") {
        const body = await readJson(req);
        const isCwasm = body.kind === "cwasm" || body.precompile === true;
        const kind = isCwasm ? "cwasm" : "wasi-state";
        const files =
          Array.isArray(body.files) && body.files.length > 0
            ? body.files
            : body.wasm_hash
              ? [{ path: body.wasm_path || "module.wasm", hash: body.wasm_hash }]
              : [];
        const safeExtraArgs = isCwasm ? [] : validateExtraArgs(body.extra_args);
        const capSeed = isCwasm ? "0" : validateIntFlag(body.seed ?? 0, "seed", 0, Number.MAX_SAFE_INTEGER);
        const capSteps = isCwasm ? "0" : validateIntFlag(body.steps ?? 20, "steps", 0, 10_000_000);
        const jobDir = materializeWorkspace(files);
        const outFile = join(jobDir, kind === "cwasm" ? "out.cwasm" : "out.snap");
        try {
          const wasmRel = safeRelPath(body.wasm_path || files[0]?.path || "module.wasm");
          const wasmAbs = resolve(jobDir, wasmRel);
          // Insert "--" before guest extra_args so spock-dst-wasm never parses them as host flags.
          const wasmArgs =
            kind === "cwasm"
              ? ["--precompile", wasmAbs, outFile]
              : [
                  "--snapshot-save",
                  wasmAbs,
                  outFile,
                  capSeed,
                  capSteps,
                  ...(safeExtraArgs.length > 0 ? ["--", ...safeExtraArgs] : []),
                ];
          const capTimeoutMs =
            typeof body.timeout_ms === "number" && Number.isFinite(body.timeout_ms)
              ? Math.min(1_800_000, Math.max(5_000, Math.floor(body.timeout_ms)))
              : 600_000;
          const timedCap = withTimeoutSignal(ac.signal, capTimeoutMs);
          let run;
          try {
            run = await runSubprocess(SPOCK_DST_WASM_BIN, wasmArgs, jobDir, timedCap.signal);
          } finally {
            timedCap.cleanup();
          }
          if (run.exit_code !== 0) {
            throw new HttpError(500, `spock-dst-wasm snapshot failed: ${run.stderr || run.stdout}`);
          }
          const meta = JSON.parse((run.stdout || "{}").trim());
          const bytes = readFileSync(outFile);
          // Populate trusted CWASM_DIR strictly from server-side precompilation.
          let trustedId = null;
          if (kind === "cwasm") {
            const wasmHash = typeof body.wasm_hash === "string" && HEX_SHA256.test(body.wasm_hash)
              ? body.wasm_hash
              : null;
            const requestedId =
              typeof body.snapshot_id === "string" && body.snapshot_id.length > 0
                ? body.snapshot_id
                : null;
            if (requestedId) {
              storeTrustedCwasm(requestedId, bytes, wasmHash);
              trustedId = requestedId;
            }
            if (wasmHash) {
              const canonicalId = `cwasm-${wasmHash.slice(0, 32)}`;
              storeTrustedCwasm(canonicalId, bytes, wasmHash);
              if (!trustedId) trustedId = canonicalId;
            }
          }
          res.writeHead(200, {
            "content-type": "application/octet-stream",
            "content-length": bytes.length,
            "x-spock-snapshot-meta": JSON.stringify(meta),
            ...(trustedId ? { "x-spock-cwasm-id": trustedId } : {}),
          });
          return res.end(bytes);
        } finally {
          rmSync(jobDir, { recursive: true, force: true });
        }
      }

      if (method === "POST" && pathname === "/internal/cwasm/check") {
        const body = await readJson(req);
        const ids = Array.isArray(body.ids) ? body.ids : [];
        const present = [];
        const missing = [];
        for (const id of ids) {
          if (hasTrustedCwasm(id)) present.push(id);
          else missing.push(id);
        }
        return sendJson(res, 200, { present, missing });
      }

      const cwasmMatch = /^\/internal\/cwasm\/([^/]+)$/.exec(pathname);
      if (cwasmMatch) {
        let id;
        try {
          id = decodeURIComponent(cwasmMatch[1]);
        } catch {
          throw new HttpError(400, "invalid cwasm id encoding");
        }
        if (!isValidSnapshotId(id)) {
          throw new HttpError(400, `invalid cwasm id: ${id}`);
        }
        if (method === "HEAD") {
          res.writeHead(hasTrustedCwasm(id) ? 200 : 404);
          return res.end();
        }
        if (method === "PUT") {
          const buf = await readBody(req);
          const rawWasmHash =
            typeof req.headers["x-spock-wasm-hash"] === "string"
              ? req.headers["x-spock-wasm-hash"].trim()
              : "";
          let wasmHash = null;
          if (rawWasmHash.length > 0) {
            if (!HEX_SHA256.test(rawWasmHash)) {
              throw new HttpError(400, `invalid x-spock-wasm-hash header: ${rawWasmHash}`);
            }
            wasmHash = rawWasmHash;
          }
          return sendJson(res, 200, storeTrustedCwasm(id, buf, wasmHash));
        }
      }

      const snapMatch = /^\/internal\/snapshots\/([^/]+)$/.exec(pathname);
      if (snapMatch) {
        let id;
        try {
          id = decodeURIComponent(snapMatch[1]);
        } catch {
          throw new HttpError(400, "invalid snapshot id encoding");
        }
        if (!isValidSnapshotId(id)) {
          throw new HttpError(400, `invalid snapshot id: ${id}`);
        }
        if (method === "HEAD") {
          res.writeHead(hasSnapshot(id) ? 200 : 404);
          return res.end();
        }
        if (method === "PUT") {
          const buf = await readBody(req);
          return sendJson(res, 200, storeSnapshot(id, buf));
        }
      }

      if (method === "POST" && pathname === "/internal/test") {
        const out = await handleTest(req, ac.signal);
        return sendJson(res, 200, out);
      }

      if (method === "POST" && pathname === "/internal/check") {
        const out = await handleCheck(req, ac.signal);
        return sendJson(res, 200, out);
      }

      if (method === "POST" && pathname === "/internal/prove") {
        const out = await handleProve(req, ac.signal);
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
  const server = createRunnerServer();
  server.listen(PORT, HOST, () => {
    console.log(JSON.stringify({ event: "listening", host: HOST, port: PORT, runner_id: RUNNER_ID, runtimes: RUNTIMES }));
  });
}
