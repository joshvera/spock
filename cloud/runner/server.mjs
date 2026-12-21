#!/usr/bin/env node
// Lightweight HTTP runner server executing inside each Cloudflare Container instance
// (and runnable directly on macOS/Linux for local integration tests).
//
// Zero external npm dependencies: uses only Node.js built-in modules.

import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  chownSync,
  copyFileSync,
  existsSync,
  lchownSync,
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

// Optional privilege drop when the controller runs as root inside the runner container
// (SPOCK_SANDBOX_UID / SPOCK_SANDBOX_GID set to the dedicated unprivileged `sandbox` user).
// Local non-root test runs skip uid/gid dropping automatically while retaining all other isolation.
const RAW_SANDBOX_UID = process.env.SPOCK_SANDBOX_UID;
const RAW_SANDBOX_GID = process.env.SPOCK_SANDBOX_GID;
const PARSED_SANDBOX_UID =
  RAW_SANDBOX_UID !== undefined && /^\d+$/.test(RAW_SANDBOX_UID) ? Number(RAW_SANDBOX_UID) : null;
const PARSED_SANDBOX_GID =
  RAW_SANDBOX_GID !== undefined && /^\d+$/.test(RAW_SANDBOX_GID) ? Number(RAW_SANDBOX_GID) : null;
const IS_ROOT = typeof process.getuid === "function" && process.getuid() === 0;
const CAN_DROP_PRIVILEGES =
  IS_ROOT &&
  PARSED_SANDBOX_UID !== null &&
  PARSED_SANDBOX_UID > 0 &&
  (PARSED_SANDBOX_GID === null || PARSED_SANDBOX_GID > 0);
const SANDBOX_UID = CAN_DROP_PRIVILEGES ? PARSED_SANDBOX_UID : null;
const SANDBOX_GID = CAN_DROP_PRIVILEGES ? (PARSED_SANDBOX_GID ?? PARSED_SANDBOX_UID) : null;

mkdirSync(ARTIFACT_DIR, { recursive: true, mode: 0o700 });
mkdirSync(SNAPSHOT_DIR, { recursive: true, mode: 0o700 });
mkdirSync(CWASM_DIR, { recursive: true, mode: 0o700 });
mkdirSync(WORK_DIR, { recursive: true, mode: 0o711 });
try {
  chmodSync(ARTIFACT_DIR, 0o700);
  chmodSync(SNAPSHOT_DIR, 0o700);
  chmodSync(CWASM_DIR, 0o700);
  chmodSync(WORK_DIR, 0o711);
} catch {
  // ignore in restricted environments
}

function isValidBearerToken(authHeader, expectedToken) {
  if (!expectedToken) return true;
  if (typeof authHeader !== "string") return false;
  const match = /^Bearer\s+(.+)$/i.exec(authHeader);
  if (!match) return false;
  const provided = Buffer.from(match[1], "utf8");
  const expected = Buffer.from(expectedToken, "utf8");
  if (provided.length !== expected.length) return false;
  return timingSafeEqual(provided, expected);
}

class HttpError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

export const SANDBOX_SHARED_TMP_DIRS = ["/tmp", "/var/tmp", "/dev/shm", "/run/lock"];
const PROTECTED_SANDBOX_PATHS = [WORK_DIR, ARTIFACT_DIR, SNAPSHOT_DIR, CWASM_DIR];

/**
 * FIFO async mutex serializing untrusted sandboxed runs (`/internal/test`,
 * `/internal/check`, `/internal/prove`, `/internal/snapshots/capture`) so concurrent
 * requests sharing `SANDBOX_UID` cannot inspect or mutate each other's workspaces,
 * processes, shared temp dirs, or SysV IPC objects.
 */
export function createAsyncMutex() {
  let tail = Promise.resolve();
  return async function withLock(signal, fn) {
    if (signal?.aborted) {
      throw new HttpError(499, "request aborted while waiting for sandbox lock");
    }
    const prev = tail;
    let release;
    tail = new Promise((r) => {
      release = r;
    });
    let acquired = false;
    try {
      if (signal) {
        await new Promise((resolveWait, rejectWait) => {
          const onAbort = () => {
            rejectWait(new HttpError(499, "request aborted while waiting for sandbox lock"));
          };
          if (signal.aborted) {
            onAbort();
            return;
          }
          signal.addEventListener("abort", onAbort, { once: true });
          prev.then(() => {
            signal.removeEventListener("abort", onAbort);
            resolveWait();
          });
        });
      } else {
        await prev;
      }
      acquired = true;
      if (signal?.aborted) {
        throw new HttpError(499, "request aborted while waiting for sandbox lock");
      }
      return await fn();
    } finally {
      if (acquired) {
        release();
      } else {
        prev.then(() => release());
      }
    }
  };
}

const withSandboxLock = createAsyncMutex();

/**
 * Scan Linux `/proc/<pid>/status` and terminate every live non-zombie process whose real,
 * effective, saved, or filesystem UID matches `uid` (defeating `setsid()` / `setpgid()`
 * survivors and fork-bombs that escape `-child.pid` process-group signaling).
 * Sends `SIGSTOP` before `SIGKILL` across up to `maxPasses` passes, optionally invoking a
 * short-lived `uid`-dropped helper executing `kill(-1, SIGKILL)` when running as root.
 */
export function killAllSandboxProcesses(
  uid = SANDBOX_UID,
  {
    procRoot = "/proc",
    killFn = (pid, sig) => process.kill(pid, sig),
    maxPasses = 10,
    stopFirst = maxPasses > 1,
    selfPid = process.pid,
    gid = uid === SANDBOX_UID ? SANDBOX_GID : null,
    useUidKillAll = procRoot === "/proc" && IS_ROOT && CAN_DROP_PRIVILEGES && uid === SANDBOX_UID,
    killAllAsUidFn = null,
  } = {},
) {
  if (typeof uid !== "number" || !Number.isInteger(uid) || uid <= 0) return [];
  const invokeUidKillAll = () => {
    if (typeof killAllAsUidFn === "function") {
      try {
        killAllAsUidFn(uid);
      } catch {
        // best-effort
      }
      return;
    }
    if (useUidKillAll && typeof gid === "number" && Number.isInteger(gid) && gid > 0) {
      try {
        spawnSync(process.execPath, ["-e", 'try { process.kill(-1, "SIGKILL"); } catch {}'], {
          uid,
          gid,
          stdio: "ignore",
          timeout: 5000,
        });
      } catch {
        // best-effort
      }
    }
  };

  const killed = new Set();
  for (let pass = 0; pass < maxPasses; pass++) {
    let entries;
    try {
      entries = readdirSync(procRoot);
    } catch {
      break;
    }
    const livePids = [];
    for (const name of entries) {
      if (!/^\d+$/.test(name)) continue;
      const pid = Number(name);
      if (!Number.isSafeInteger(pid) || pid <= 1 || pid === selfPid) continue;
      let statusText;
      try {
        statusText = readFileSync(join(procRoot, name, "status"), "utf8");
      } catch {
        continue;
      }
      // Skip zombies (already dead, awaiting reap by tini/init).
      if (/^State:\s*Z\b/m.test(statusText)) continue;
      const m = /^Uid:\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)/m.exec(statusText);
      if (!m) continue;
      const matchesUid =
        Number(m[1]) === uid ||
        Number(m[2]) === uid ||
        Number(m[3]) === uid ||
        Number(m[4]) === uid;
      if (!matchesUid) continue;
      livePids.push(pid);
    }
    if (livePids.length === 0) break;
    // Freeze all live matching PIDs first so fork-bombing parents cannot spawn more children.
    if (stopFirst) {
      for (const pid of livePids) {
        try {
          killFn(pid, "SIGSTOP");
        } catch {
          // already exited or inaccessible
        }
      }
    }
    // Optional kernel-atomic kill(-1, SIGKILL) as SANDBOX_UID when running as root.
    invokeUidKillAll();
    // Now SIGKILL every frozen PID.
    for (const pid of livePids) {
      try {
        killFn(pid, "SIGKILL");
        killed.add(pid);
      } catch {
        // already exited or inaccessible
      }
    }
  }
  return Array.from(killed);
}

function isProtectedPath(entryPath, protectedPaths) {
  const resolvedEntry = resolve(entryPath);
  for (const p of protectedPaths) {
    if (!p) continue;
    const rp = resolve(p);
    if (
      resolvedEntry === rp ||
      rp.startsWith(resolvedEntry + sep) ||
      resolvedEntry.startsWith(rp + sep)
    ) {
      return true;
    }
  }
  return false;
}

/**
 * Remove any files, symlinks, or directories owned by `uid` in shared world-writable
 * directories (`/tmp`, `/var/tmp`, `/dev/shm`, `/run/lock`) while strictly skipping
 * `WORK_DIR`, `ARTIFACT_DIR`, `SNAPSHOT_DIR`, and `CWASM_DIR`.
 */
export function purgeSandboxWritableDirs(
  uid = SANDBOX_UID,
  { dirs = SANDBOX_SHARED_TMP_DIRS, protectedPaths = PROTECTED_SANDBOX_PATHS } = {},
) {
  if (typeof uid !== "number" || !Number.isInteger(uid) || uid <= 0) return [];
  const removed = [];
  for (const dir of dirs) {
    if (!dir) continue;
    let names;
    try {
      names = readdirSync(dir);
    } catch {
      continue;
    }
    for (const name of names) {
      const full = join(dir, name);
      if (isProtectedPath(full, protectedPaths)) continue;
      let st;
      try {
        st = lstatSync(full);
      } catch {
        continue;
      }
      if (st.uid !== uid) continue;
      rmDirForce(full);
      removed.push(full);
    }
  }
  return removed;
}

const SYSVIPC_KINDS = [
  { file: "shm", idCol: "shmid", flag: "-m" },
  { file: "sem", idCol: "semid", flag: "-s" },
  { file: "msg", idCol: "msqid", flag: "-q" },
];

/**
 * Parse Linux `/proc/sysvipc/{shm,sem,msg}` for SysV IPC objects whose `uid` or `cuid`
 * equals `uid` and remove them via `ipcrm -m/-s/-q <id>` (best-effort when `/proc/sysvipc`
 * exists on Linux).
 */
export function purgeSandboxSysvIpc(
  uid = SANDBOX_UID,
  {
    gid = SANDBOX_GID,
    procSysvIpcRoot = "/proc/sysvipc",
    ipcrmFn = (flag, id, ownerUid, ownerGid) => {
      // In unprivileged Linux containers without CAP_SYS_ADMIN, root gets EPERM on
      // IPC_RMID for segments owned by another UID; dropping to the owner's uid/gid
      // satisfies Linux ipc_check_perms (euid == ipc.uid || euid == ipc.cuid).
      const dropOpts =
        CAN_DROP_PRIVILEGES && typeof ownerUid === "number" && ownerUid > 0
          ? { uid: ownerUid, gid: typeof ownerGid === "number" && ownerGid > 0 ? ownerGid : ownerUid }
          : {};
      const res = spawnSync("ipcrm", [flag, String(id)], {
        stdio: "ignore",
        timeout: 5000,
        ...dropOpts,
      });
      if (res.status === 0) return true;
      if (dropOpts.uid !== undefined) {
        const fallback = spawnSync("ipcrm", [flag, String(id)], { stdio: "ignore", timeout: 5000 });
        return fallback.status === 0;
      }
      return false;
    },
  } = {},
) {
  if (typeof uid !== "number" || !Number.isInteger(uid) || uid <= 0) return [];
  const removed = [];
  for (const { file, idCol, flag } of SYSVIPC_KINDS) {
    let text;
    try {
      text = readFileSync(join(procSysvIpcRoot, file), "utf8");
    } catch {
      continue;
    }
    const lines = text
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean);
    if (lines.length < 2) continue;
    const headers = lines[0].split(/\s+/);
    const idIdx = headers.indexOf(idCol);
    const uidIdx = headers.indexOf("uid");
    const cuidIdx = headers.indexOf("cuid");
    if (idIdx < 0 || (uidIdx < 0 && cuidIdx < 0)) continue;
    for (let i = 1; i < lines.length; i++) {
      const cols = lines[i].split(/\s+/);
      const rawId = cols[idIdx];
      if (!rawId || !/^\d+$/.test(rawId)) continue;
      const rowUid = uidIdx >= 0 && /^\d+$/.test(cols[uidIdx] ?? "") ? Number(cols[uidIdx]) : -1;
      const rowCuid = cuidIdx >= 0 && /^\d+$/.test(cols[cuidIdx] ?? "") ? Number(cols[cuidIdx]) : -1;
      if (rowUid !== uid && rowCuid !== uid) continue;
      const id = Number(rawId);
      if (!Number.isSafeInteger(id) || id < 0) continue;
      try {
        const ok = ipcrmFn(flag, id, uid, gid);
        if (ok !== false) {
          removed.push({ kind: file, flag, id });
        }
      } catch {
        // best-effort
      }
    }
  }
  return removed;
}

function scrubSandboxEnvironment() {
  if (!CAN_DROP_PRIVILEGES || SANDBOX_UID === null) return;
  killAllSandboxProcesses(SANDBOX_UID);
  purgeSandboxWritableDirs(SANDBOX_UID);
  purgeSandboxSysvIpc(SANDBOX_UID);
}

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

function readTrustedCwasmMeta(id) {
  if (!isValidSnapshotId(id)) return null;
  const binPath = join(CWASM_DIR, id);
  const metaPath = `${binPath}.meta.json`;
  try {
    if (!statSync(binPath).isFile() || !statSync(metaPath).isFile()) return null;
    const meta = JSON.parse(readFileSync(metaPath, "utf8"));
    if (
      !meta ||
      meta.precompiled !== true ||
      typeof meta.sha256 !== "string" ||
      typeof meta.wasm_hash !== "string" ||
      !HEX_SHA256.test(meta.wasm_hash)
    ) {
      return null;
    }
    const actualSha = createHash("sha256").update(readFileSync(binPath)).digest("hex");
    if (actualSha !== meta.sha256) return null;
    cwasmLastAccess.set(id, Date.now());
    return meta;
  } catch {
    return null;
  }
}

function hasTrustedCwasm(id) {
  return readTrustedCwasmMeta(id) !== null;
}

function storeTrustedCwasm(id, buf, wasmHash) {
  if (typeof wasmHash !== "string" || !HEX_SHA256.test(wasmHash)) {
    throw new HttpError(400, `invalid wasm_hash for trusted cwasm: ${String(wasmHash)}`);
  }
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
      wasm_hash: wasmHash,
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

function rmDirForce(target) {
  if (!target) return;
  try {
    rmSync(target, { recursive: true, force: true });
    return;
  } catch {
    // Untrusted code may have chmod'd subdirectories to 0500/0000; restore owner rwx without following symlinks.
  }
  const makeWritable = (p) => {
    let st;
    try {
      st = lstatSync(p);
    } catch {
      return;
    }
    if (st.isSymbolicLink()) return;
    if (st.isDirectory()) {
      try {
        chmodSync(p, 0o700);
      } catch {
        // ignore
      }
      let names;
      try {
        names = readdirSync(p);
      } catch {
        return;
      }
      for (const name of names) {
        makeWritable(join(p, name));
      }
    }
  };
  makeWritable(target);
  try {
    rmSync(target, { recursive: true, force: true });
  } catch {
    // best effort
  }
}

function chownTree(target, uid, gid) {
  if (!CAN_DROP_PRIVILEGES || uid === null || gid === null) return;
  let st;
  try {
    st = lstatSync(target);
  } catch {
    return;
  }
  if (st.isSymbolicLink()) {
    try {
      lchownSync(target, uid, gid);
    } catch {
      // ignore
    }
    return;
  }
  chownSync(target, uid, gid);
  if (st.isDirectory()) {
    for (const name of readdirSync(target)) {
      chownTree(join(target, name), uid, gid);
    }
  }
}

function readVerifiedArtifact(hash, label = "") {
  const path = artifactPath(hash);
  let buf;
  try {
    buf = readFileSync(path);
  } catch {
    throw new HttpError(422, `missing artifact ${hash}${label ? ` for ${label}` : ""}`);
  }
  const actual = createHash("sha256").update(buf).digest("hex");
  if (actual !== hash) {
    // Evict tampered/corrupted blob so subsequent uploads can restore clean content.
    try {
      rmSync(path, { force: true });
    } catch {
      // ignore
    }
    throw new HttpError(
      500,
      `cached artifact integrity mismatch for ${hash}: actual sha256 ${actual}`,
    );
  }
  artifactLastAccess.set(hash, Date.now());
  return buf;
}

/** Safe zero-dep POSIX ustar tar extractor: regular files + dirs only, explicit 400 on links/devices, bounded size & file count. */
function extractTarArchive(tarPathOrBuf, targetDir, limits = {}) {
  const maxBytes = limits.maxBytes ?? MAX_EXTRACTED_BYTES;
  const maxFiles = limits.maxFiles ?? MAX_EXTRACTED_FILES;
  const maxTotalMetaHeaders = maxFiles * 2 + 64;
  const buf = Buffer.isBuffer(tarPathOrBuf) ? tarPathOrBuf : readFileSync(tarPathOrBuf);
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
  const jobId = `${Date.now()}-${randomBytes(6).toString("hex")}`;
  const jobRoot = join(WORK_DIR, `job-${jobId}`);
  const jobDir = join(jobRoot, "work");
  const homeDir = join(jobRoot, "home");
  const tmpDir = join(jobRoot, "tmp");
  mkdirSync(jobRoot, { recursive: true, mode: 0o700 });
  mkdirSync(jobDir, { recursive: true, mode: 0o700 });
  mkdirSync(join(homeDir, ".cache"), { recursive: true, mode: 0o700 });
  mkdirSync(tmpDir, { recursive: true, mode: 0o700 });
  try {
    for (const file of files) {
      const buf = readVerifiedArtifact(file.hash, file.path);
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
        extractTarArchive(buf, targetSub);
        continue;
      }
      const rel = safeRelPath(file.path);
      const dest = resolve(jobDir, rel);
      const checkRel = relative(jobDir, dest);
      if (checkRel.startsWith("..") || checkRel.startsWith("/")) {
        throw new HttpError(400, `path escapes workspace: ${file.path}`);
      }
      mkdirSync(dirname(dest), { recursive: true });
      writeFileSync(dest, buf);
    }
    return { jobRoot, jobDir, homeDir, tmpDir };
  } catch (err) {
    rmDirForce(jobRoot);
    throw err;
  }
}

function makeChildEnv(homeDir, tmpDir, extraEnv = {}) {
  const env = {
    PATH: process.env.PATH ?? "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    HOME: homeDir,
    TMPDIR: tmpDir,
    XDG_CACHE_HOME: join(homeDir, ".cache"),
    LANG: process.env.LANG ?? "C.UTF-8",
  };
  for (const key of [
    "LC_ALL",
    "TZ",
    "NO_COLOR",
    "TERM",
    "SPOCK_VM",
    "SPOCK_DST_WASM_BIN",
    "RUST_LOG",
    "RUST_BACKTRACE",
  ]) {
    if (process.env[key] !== undefined) {
      env[key] = process.env[key];
    }
  }
  if (SPOCK_DST_WASM_BIN.includes("/")) {
    const dir = dirname(SPOCK_DST_WASM_BIN);
    env.PATH = `${dir}:${env.PATH}`;
  }
  Object.assign(env, extraEnv);
  // Defense-in-depth: never expose controller bearer tokens to untrusted children.
  delete env.SPOCK_RUNNER_TOKEN;
  delete env.SPOCK_VERIFIER_TOKEN;
  return env;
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
function runSubprocess(bin, args, cwd, signal, extraEnv = {}, { sandboxed = true, homeDir = null, tmpDir = null } = {}) {
  return new Promise((resolveRun, rejectRun) => {
    const started = Date.now();
    const env =
      homeDir && tmpDir
        ? makeChildEnv(homeDir, tmpDir, extraEnv)
        : makeChildEnv(cwd, cwd, extraEnv);
    const child = spawn(bin, args, {
      cwd,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: true,
      ...(sandboxed && CAN_DROP_PRIVILEGES ? { uid: SANDBOX_UID, gid: SANDBOX_GID } : {}),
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
      if (child.pid) killProcessGroup(child.pid, "SIGKILL");
      rejectRun(new HttpError(500, `failed to spawn ${bin}: ${err.message}`));
    });

    child.on("exit", () => {
      if (child.pid) killProcessGroup(child.pid, "SIGKILL");
    });

    child.on("close", (code, sig) => {
      clearKillTimer();
      signal?.removeEventListener("abort", onAbort);
      if (child.pid) killProcessGroup(child.pid, "SIGKILL");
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

function runSpock(args, ws, signal, extraEnv = {}) {
  chownTree(ws.jobRoot, SANDBOX_UID, SANDBOX_GID);
  return runSubprocess(SPOCK_BIN, args, ws.jobDir, signal, extraEnv, {
    sandboxed: true,
    homeDir: ws.homeDir,
    tmpDir: ws.tmpDir,
  });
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

  return withSandboxLock(signal, async () => {
    scrubSandboxEnvironment();
    const ws = materializeWorkspace(files);
    const { jobRoot, jobDir } = ws;
    let stageDir = null;
    const stageReadOnlyIfSandboxed = (srcPath, filename) => {
      if (!CAN_DROP_PRIVILEGES) return srcPath;
      if (!stageDir) {
        stageDir = join(WORK_DIR, `stage-${Date.now()}-${randomBytes(6).toString("hex")}`);
        mkdirSync(stageDir, { recursive: true, mode: 0o711 });
      }
      const dest = join(stageDir, filename);
      copyFileSync(srcPath, dest);
      chmodSync(dest, 0o444);
      return dest;
    };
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

      const extraEnv = {
        SPOCK_DST_DISABLE_HOST_FLAGS: "1",
      };
      if (typeof snapshot_id === "string" && snapshot_id.length > 0) {
        const sp = snapshotPath(snapshot_id);
        if (!existsSync(sp)) {
          throw new HttpError(422, `missing snapshot ${snapshot_id} in container cache`);
        }
        extraEnv.SPOCK_WASI_SNAPSHOT = stageReadOnlyIfSandboxed(sp, `${snapshot_id}.snap`);
      }
      // RUN-01 & R4-B-11: NEVER load user-uploaded .cwasm from SNAPSHOT_DIR into SPOCK_CWASM_FILE.
      // Only load server-precompiled snapshots stored in trusted CWASM_DIR with verified metadata
      // AND an explicit 64-char hex wasm_hash bound via SPOCK_CWASM_SHA256.
      if (typeof cwasm_snapshot_id === "string" && cwasm_snapshot_id.length > 0) {
        const cp = trustedCwasmPath(cwasm_snapshot_id);
        const cwasmMeta = readTrustedCwasmMeta(cwasm_snapshot_id);
        if (
          cwasmMeta &&
          typeof cwasmMeta.wasm_hash === "string" &&
          HEX_SHA256.test(cwasmMeta.wasm_hash)
        ) {
          extraEnv.SPOCK_CWASM_FILE = stageReadOnlyIfSandboxed(cp, `${cwasm_snapshot_id}.cwasm`);
          extraEnv.SPOCK_CWASM_SHA256 = cwasmMeta.wasm_hash;
        }
      }

      const timeoutMs =
        typeof shard_timeout_ms === "number" && Number.isFinite(shard_timeout_ms)
          ? Math.min(3_600_000, Math.max(10_000, Math.floor(shard_timeout_ms)))
          : null;
      const timed = withTimeoutSignal(signal, timeoutMs);
      let res;
      try {
        res = await runSpock(cliArgs, ws, timed.signal, extraEnv);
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
      scrubSandboxEnvironment();
      rmDirForce(jobRoot);
      if (stageDir) rmDirForce(stageDir);
      scrubSandboxEnvironment();
    }
  });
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

  return withSandboxLock(signal, async () => {
    scrubSandboxEnvironment();
    const ws = materializeWorkspace(body.files);
    const timeoutMs =
      typeof body.timeout_ms === "number" && Number.isFinite(body.timeout_ms)
        ? Math.min(3_600_000, Math.max(5_000, Math.floor(body.timeout_ms)))
        : DEFAULT_CMD_TIMEOUT_MS;
    const timed = withTimeoutSignal(signal, timeoutMs);
    try {
      return await runSpock(cliArgs, ws, timed.signal);
    } finally {
      timed.cleanup();
      scrubSandboxEnvironment();
      rmDirForce(ws.jobRoot);
      scrubSandboxEnvironment();
    }
  });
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

  return withSandboxLock(signal, async () => {
    scrubSandboxEnvironment();
    const ws = materializeWorkspace(body.files);
    const timeoutMs =
      typeof body.timeout_ms === "number" && Number.isFinite(body.timeout_ms)
        ? Math.min(3_600_000, Math.max(5_000, Math.floor(body.timeout_ms)))
        : DEFAULT_CMD_TIMEOUT_MS;
    const timed = withTimeoutSignal(signal, timeoutMs);
    try {
      return await runSpock(cliArgs, ws, timed.signal);
    } finally {
      timed.cleanup();
      scrubSandboxEnvironment();
      rmDirForce(ws.jobRoot);
      scrubSandboxEnvironment();
    }
  });
}

export function createRunnerServer() {
  const runnerToken = process.env.SPOCK_RUNNER_TOKEN || "";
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

      if (pathname.startsWith("/internal/")) {
        if (runnerToken && !isValidBearerToken(req.headers.authorization, runnerToken)) {
          if (method === "HEAD") {
            res.writeHead(401);
            return res.end();
          }
          return sendJson(res, 401, { error: "unauthorized" });
        }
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
        const wasmRel = safeRelPath(body.wasm_path || files[0]?.path || "module.wasm");
        const captured = await withSandboxLock(ac.signal, async () => {
          scrubSandboxEnvironment();
          const ws = materializeWorkspace(files);
          const { jobRoot, jobDir, homeDir, tmpDir } = ws;
          const outFile = join(jobDir, kind === "cwasm" ? "out.cwasm" : "out.snap");
          try {
            const wasmAbs = resolve(jobDir, wasmRel);
            const wasmCheckRel = relative(jobDir, wasmAbs);
            if (wasmCheckRel.startsWith("..") || wasmCheckRel.startsWith("/")) {
              throw new HttpError(400, `wasm_path escapes workspace: ${wasmRel}`);
            }
            let actualWasmHash = null;
            if (kind === "cwasm") {
              let wasmBytes;
              try {
                wasmBytes = readFileSync(wasmAbs);
              } catch {
                throw new HttpError(400, `missing wasm file for precompile: ${wasmRel}`);
              }
              actualWasmHash = createHash("sha256").update(wasmBytes).digest("hex");
              if (body.wasm_hash !== undefined && body.wasm_hash !== null && body.wasm_hash !== "") {
                if (typeof body.wasm_hash !== "string" || !HEX_SHA256.test(body.wasm_hash)) {
                  throw new HttpError(400, `invalid wasm_hash: ${String(body.wasm_hash)}`);
                }
                if (body.wasm_hash !== actualWasmHash) {
                  throw new HttpError(
                    400,
                    `wasm_hash mismatch: body.wasm_hash=${body.wasm_hash} does not match actual sha256(${wasmRel})=${actualWasmHash}`,
                  );
                }
              }
            }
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
            chownTree(jobRoot, SANDBOX_UID, SANDBOX_GID);
            let run;
            try {
              run = await runSubprocess(SPOCK_DST_WASM_BIN, wasmArgs, jobDir, timedCap.signal, {}, {
                sandboxed: true,
                homeDir,
                tmpDir,
              });
            } finally {
              timedCap.cleanup();
            }
            if (run.exit_code !== 0) {
              throw new HttpError(500, `spock-dst-wasm snapshot failed: ${run.stderr || run.stdout}`);
            }
            const meta = JSON.parse((run.stdout || "{}").trim());
            const bytes = readFileSync(outFile);
            // Populate trusted CWASM_DIR strictly from server-side precompilation, always keyed by actualWasmHash.
            let trustedId = null;
            if (kind === "cwasm") {
              const requestedId =
                typeof body.snapshot_id === "string" && body.snapshot_id.length > 0
                  ? body.snapshot_id
                  : null;
              if (requestedId) {
                storeTrustedCwasm(requestedId, bytes, actualWasmHash);
                trustedId = requestedId;
              }
              const canonicalId = `cwasm-${actualWasmHash.slice(0, 32)}`;
              storeTrustedCwasm(canonicalId, bytes, actualWasmHash);
              if (!trustedId) trustedId = canonicalId;
            }
            return { bytes, meta, trustedId };
          } finally {
            scrubSandboxEnvironment();
            rmDirForce(jobRoot);
            scrubSandboxEnvironment();
          }
        });
        res.writeHead(200, {
          "content-type": "application/octet-stream",
          "content-length": captured.bytes.length,
          "x-spock-snapshot-meta": JSON.stringify(captured.meta),
          ...(captured.trustedId ? { "x-spock-cwasm-id": captured.trustedId } : {}),
        });
        return res.end(captured.bytes);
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
          if (!HEX_SHA256.test(rawWasmHash)) {
            throw new HttpError(
              400,
              rawWasmHash.length === 0
                ? "missing required x-spock-wasm-hash header (64-hex sha256)"
                : `invalid x-spock-wasm-hash header: ${rawWasmHash}`,
            );
          }
          return sendJson(res, 200, storeTrustedCwasm(id, buf, rawWasmHash));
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
