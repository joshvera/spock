// Tier-1 containerless execution on Cloudflare Dynamic Workers (`env.LOADER`) with
// automatic fail-closed promotion to Tier-2 Cloudflare Containers (`SpockRunner`).
//
// - Pure `.spock` `check` (single-file, non-symbolic): runs `spock_wasm` (`spock.check`)
//   in an airgapped (`globalOutbound: null`) Dynamic Worker in ~10–100 ms.
// - WASI Preview 1 DST `test` (core `.wasm` <= 16 MiB): loads BOTH the user's `target.wasm`
//   and `spock_wasm_bg.wasm` inside one Dynamic Worker isolate, runs each seed with bit-exact
//   SplitMix64 + time-warping clock + Virtual POSIX VFS + `spock_dst` extensions + post-boot
//   linear-memory/VFS snapshot restore, and validates every trace with `spock.trace(...)`.
// - Any Tier-1 OOM, CPU limit, isolate eviction, LinkError, or unsupported WASI syscall
//   is classified as `promotable: true` so the caller transparently promotes the job to
//   Tier-2 Containers without returning a false green or spurious failure.

import {
  type ArtifactRef,
  type CloudCheckRequest,
  type CommandRunResponse,
  type ShardResponse,
  matchesExpect,
} from "./protocol.ts";

/** Hard Tier-1 `.wasm` size ceiling (16 MiB uncompressed inside 128 MiB isolate). */
export const TIER1_MAX_WASM_BYTES = 16 * 1024 * 1024;

export type ExecutionTier = "tier1-dynamic" | "tier2-container" | "tier2-promoted";

export interface WorkerLoaderBindingLike {
  get(
    id: string,
    getCode: () => Promise<{
      compatibilityDate: string;
      compatibilityFlags?: string[];
      mainModule: string;
      modules: Record<string, string | { js?: string; wasm?: ArrayBuffer }>;
      globalOutbound?: null;
    }>,
  ): { getEntrypoint(): { fetch(req: Request): Promise<Response> } };
}

export interface AssetsFetcherLike {
  fetch(input: RequestInfo | URL): Promise<Response>;
}

export interface ParsedSpockTestConfig {
  readonly name: string;
  readonly model?: string;
  readonly mode?: string;
  readonly runtime?: string;
  readonly entry?: string;
  readonly steps?: number;
  readonly args: readonly string[];
  readonly faults: Readonly<Record<string, unknown>>;
  readonly expect: string;
  readonly coverage?: string;
}

export interface Tier1Eligibility {
  readonly eligible: boolean;
  readonly reason: string;
  readonly testConfig?: ParsedSpockTestConfig;
}

/** Core Wasm module magic: `\0asm` + version `01 00 00 00` (not WASI P2 Component `0d 00 01 00`). */
export function isCoreWasmModule(bytes: Uint8Array): boolean {
  return (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x00 &&
    bytes[1] === 0x61 &&
    bytes[2] === 0x73 &&
    bytes[3] === 0x6d &&
    bytes[4] === 0x01 &&
    bytes[5] === 0x00 &&
    bytes[6] === 0x00 &&
    bytes[7] === 0x00
  );
}

export function isWasmComponent(bytes: Uint8Array): boolean {
  return (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x00 &&
    bytes[1] === 0x61 &&
    bytes[2] === 0x73 &&
    bytes[3] === 0x6d &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x00
  );
}

export function stripSpockLineComments(src: string): string {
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

function hasSpockUseImports(src: string): boolean {
  const clean = stripSpockLineComments(src);
  return /^\s*(?:pub\s+)?use\s+/m.test(clean);
}

function extractBracedBlocks(src: string, keyword: string): Map<string, string> {
  const clean = stripSpockLineComments(src);
  const out = new Map<string, string>();
  const re = new RegExp(`\\b${keyword}\\s+([A-Za-z_][A-Za-z0-9_]*)\\s*\\{`, "g");
  let m: RegExpExecArray | null;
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
      out.set(name, clean.slice(bodyStart, i - 1));
    }
  }
  return out;
}

function parseFaultsMap(raw: string): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  const inner = raw.trim().replace(/^\{/, "").replace(/\}$/, "");
  const re = /([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^,}]+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(inner)) !== null) {
    const k = m[1].trim();
    const vRaw = m[2].trim();
    if (vRaw === "true") out[k] = true;
    else if (vRaw === "false") out[k] = false;
    else if (/^-?\d+(\.\d+)?$/.test(vRaw)) out[k] = Number(vRaw);
    else out[k] = vRaw.replace(/^"|"$/g, "");
  }
  return out;
}

function parseStringArray(raw: string): string[] {
  const out: string[] = [];
  const re = /"((?:[^"\\]|\\.)*)"/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(raw)) !== null) {
    out.push(m[1].replace(/\\"/g, '"').replace(/\\\\/g, "\\"));
  }
  return out;
}

/** Parse a `test <name> { ... }` block (with `..parent;` inheritance) from a `.spock` source. */
export function parseSpockTestBlock(
  specSource: string,
  testName: string,
): ParsedSpockTestConfig | null {
  const blocks = extractBracedBlocks(specSource, "test");
  if (!blocks.has(testName)) return null;

  const visited = new Set<string>();
  const resolve = (name: string): ParsedSpockTestConfig => {
    if (visited.has(name)) {
      return { name, args: [], faults: {}, expect: "ok" };
    }
    visited.add(name);
    const body = blocks.get(name) ?? "";
    let base: ParsedSpockTestConfig = { name, args: [], faults: {}, expect: "ok" };

    const inheritMatch = /\.\.([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body);
    if (inheritMatch && blocks.has(inheritMatch[1])) {
      base = { ...resolve(inheritMatch[1]), name };
    }

    const model = /\bmodel\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body)?.[1] ?? base.model;
    const mode = /\bmode\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body)?.[1] ?? base.mode;
    const runtime = /\bruntime\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body)?.[1] ?? base.runtime;
    const entry = /\bentry\s*=\s*"([^"]+)"\s*;/.exec(body)?.[1] ?? base.entry;
    const stepsRaw = /\bsteps\s*=\s*(\d+)\s*;/.exec(body)?.[1];
    const steps = stepsRaw ? Number(stepsRaw) : base.steps;
    const argsRaw = /\bargs\s*=\s*(\[[^\]]*\])\s*;/.exec(body)?.[1];
    const args = argsRaw ? parseStringArray(argsRaw) : base.args;
    const faultsRaw = /\bfaults\s*=\s*(\{[^}]*\})\s*;/.exec(body)?.[1];
    const faults = faultsRaw ? { ...base.faults, ...parseFaultsMap(faultsRaw) } : base.faults;
    const expectMatch = /\bexpect\s*=\s*([^;]+);/.exec(body)?.[1]?.trim();
    const expect = expectMatch || base.expect;
    const coverage = /\bcoverage\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body)?.[1] ?? base.coverage;

    return {
      name,
      ...(model ? { model } : {}),
      ...(mode ? { mode } : {}),
      ...(runtime ? { runtime } : {}),
      ...(entry ? { entry } : {}),
      ...(steps !== undefined ? { steps } : {}),
      args,
      faults,
      expect,
      ...(coverage ? { coverage } : {}),
    };
  };

  return resolve(testName);
}

function extractTopLevelOutsideBraces(clean: string): string {
  let out = "";
  let depth = 0;
  let inStr = false;
  for (let i = 0; i < clean.length; i++) {
    const ch = clean[i];
    if (inStr) {
      if (ch === "\\" && i + 1 < clean.length) {
        if (depth === 0) out += ch + clean[i + 1];
        i += 1;
      } else {
        if (ch === '"') inStr = false;
        if (depth === 0) out += ch;
      }
      continue;
    }
    if (ch === '"') {
      inStr = true;
      if (depth === 0) out += ch;
    } else if (ch === "{") {
      depth += 1;
    } else if (ch === "}") {
      if (depth > 0) depth -= 1;
    } else if (depth === 0) {
      out += ch;
    }
  }
  return out;
}

function hasUnboundAbstractDeclarations(
  specSource: string,
  modelBlocks: Map<string, string>,
  selectedModel?: string | null,
): boolean {
  const clean = stripSpockLineComments(specSource);
  const topLevel = extractTopLevelOutsideBraces(clean);

  const abstractTypes: string[] = [];
  const typeRe = /\b(?:pub\s+)?type\s+([A-Za-z_][A-Za-z0-9_]*)\s*;/g;
  let m: RegExpExecArray | null;
  while ((m = typeRe.exec(topLevel)) !== null) {
    abstractTypes.push(m[1]);
  }

  const abstractConsts: string[] = [];
  const constRe = /\b(?:pub\s+)?const\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*[^=;]+;/g;
  while ((m = constRe.exec(topLevel)) !== null) {
    abstractConsts.push(m[1]);
  }

  if (abstractTypes.length === 0 && abstractConsts.length === 0) {
    return false;
  }

  const resolveModelBody = (name: string, seen = new Set<string>()): string => {
    if (seen.has(name)) return "";
    seen.add(name);
    const body = modelBlocks.get(name) ?? "";
    const inheritMatch = /\.\.([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(body);
    if (inheritMatch && modelBlocks.has(inheritMatch[1])) {
      return `${resolveModelBody(inheritMatch[1], seen)}\n${body}`;
    }
    return body;
  };

  const targetNames =
    selectedModel && modelBlocks.has(selectedModel)
      ? [selectedModel]
      : Array.from(modelBlocks.keys());
  if (targetNames.length === 0) {
    return true;
  }
  for (const name of targetNames) {
    const body = resolveModelBody(name);
    for (const ty of abstractTypes) {
      if (!new RegExp(`\\btype\\s+${ty}\\s*=`).test(body)) {
        return true;
      }
    }
    for (const cn of abstractConsts) {
      if (!new RegExp(`\\bconst\\s+${cn}\\s*=`).test(body)) {
        return true;
      }
    }
  }
  return false;
}

/** Decide whether a `spock check` request is eligible for Tier-1 Dynamic Worker execution. */
export function classifyCheckTier1(
  specSource: string,
  body: CloudCheckRequest,
): Tier1Eligibility {
  if (body.symbolic) {
    return { eligible: false, reason: "symbolic SMT runs in Tier-2 container for CPU/memory budget" };
  }
  if (body.files.length > 1 || (body.paths && body.paths.length > 1)) {
    return { eligible: false, reason: "multi-file check uses Tier-2 container" };
  }
  if (hasSpockUseImports(specSource)) {
    return { eligible: false, reason: "spec has `use` module imports (Tier-2 container)" };
  }
  if (body.filter) {
    return { eligible: false, reason: "--filter requires Tier-2 container" };
  }
  if (body.ignore_expect) {
    return { eligible: false, reason: "--ignore-expect requires Tier-2 container" };
  }
  if (body.max_distinct != null) {
    return { eligible: false, reason: "--max-distinct requires Tier-2 container" };
  }
  if (body.max_memory) {
    return { eligible: false, reason: "--max-memory requires Tier-2 container" };
  }
  if (body.auto_symmetry) {
    return { eligible: false, reason: "--auto-symmetry requires Tier-2 container" };
  }
  if (body.exact) {
    return { eligible: false, reason: "--exact requires Tier-2 container" };
  }
  if (body.no_coi) {
    return { eligible: false, reason: "--no-coi requires Tier-2 container" };
  }
  if (body.no_por) {
    return { eligible: false, reason: "--no-por requires Tier-2 container" };
  }
  if (body.quiet) {
    return { eligible: false, reason: "--quiet requires Tier-2 container" };
  }
  if (body.json === true) {
    return { eligible: false, reason: "--json suite assessment parity requires Tier-2 container" };
  }

  const modelBlocks = extractBracedBlocks(specSource, "model");
  if (modelBlocks.size > 1 && !body.model) {
    return {
      eligible: false,
      reason: "multi-model spec without explicit model requires Tier-2 container",
    };
  }
  const targetModelBodies =
    body.model && modelBlocks.has(body.model)
      ? [modelBlocks.get(body.model)!]
      : Array.from(modelBlocks.values());
  if (targetModelBodies.some((mBody) => /\bexpect\s*=/.test(mBody))) {
    return { eligible: false, reason: "model `expect =` clause requires Tier-2 container" };
  }
  if (hasUnboundAbstractDeclarations(specSource, modelBlocks, body.model)) {
    return {
      eligible: false,
      reason: "unbound abstract type/const declaration requires Tier-2 container",
    };
  }

  return { eligible: true, reason: "single-file pure .spock check" };
}

/** Decide whether a `spock test` request is eligible for Tier-1 Dynamic Worker execution. */
export function classifyTestTier1(
  specSource: string,
  testName: string,
  files: readonly ArtifactRef[],
  wasmBytes: Uint8Array | null,
  opts?:
    | string
    | null
    | {
        readonly snapshotId?: string | null;
        readonly snapshot_id?: string | null;
        readonly entryBins?: readonly string[] | null;
        readonly entry_bins?: readonly string[] | null;
      },
): Tier1Eligibility {
  const snapshotId =
    typeof opts === "string"
      ? opts
      : opts && typeof opts === "object"
        ? opts.snapshotId ?? opts.snapshot_id ?? null
        : null;
  if (snapshotId) {
    return { eligible: false, reason: "snapshot_id requires Tier-2 container" };
  }
  const entryBins =
    opts && typeof opts === "object"
      ? opts.entryBins ?? opts.entry_bins ?? null
      : null;
  if (Array.isArray(entryBins) && entryBins.length > 0) {
    return { eligible: false, reason: "entry_bins requires Tier-2 container" };
  }
  if (hasSpockUseImports(specSource)) {
    return { eligible: false, reason: "spec has `use` module imports (Tier-2 container)" };
  }
  if (files.some((f) => f.extract)) {
    return { eligible: false, reason: "extracted runtime archive sidecar requires Tier-2 container" };
  }
  const cfg = parseSpockTestBlock(specSource, testName);
  if (!cfg) {
    return { eligible: false, reason: `test block '${testName}' not statically parseable (Tier-2 container)` };
  }
  if (cfg.coverage) {
    return { eligible: false, reason: `coverage=${cfg.coverage} requires Tier-2 container` };
  }
  if (cfg.mode !== "dst" || cfg.runtime !== "wasm") {
    return {
      eligible: false,
      reason: `runtime=${cfg.runtime ?? "default"} mode=${cfg.mode ?? "default"} requires Tier-2 container`,
    };
  }
  if (!wasmBytes) {
    return { eligible: false, reason: "no Wasm SUT artifact found (Tier-2 container)" };
  }
  if (isWasmComponent(wasmBytes)) {
    return { eligible: false, reason: "WASI P2 component requires Tier-2 container" };
  }
  if (!isCoreWasmModule(wasmBytes)) {
    return { eligible: false, reason: "artifact is not a core WASI P1 .wasm module (Tier-2 container)" };
  }
  if (wasmBytes.byteLength > TIER1_MAX_WASM_BYTES) {
    const mib = (wasmBytes.byteLength / (1024 * 1024)).toFixed(1);
    return {
      eligible: false,
      reason: `Wasm binary ${mib} MiB exceeds 16 MiB Tier-1 Dynamic Worker limit`,
    };
  }
  return { eligible: true, reason: "core WASI P1 DST <= 16 MiB", testConfig: cfg };
}

/**
 * Return true ONLY when an error is a Tier-1 runtime/resource/environment limit (OOM, CPU cap,
 * isolate crash, unsupported WASI import, LinkError, 1102) — NEVER a real spec/invariant failure.
 */
export function isTier1PromotableError(errOrMessage: unknown): boolean {
  const msg = (
    errOrMessage instanceof Error ? `${errOrMessage.name}: ${errOrMessage.message}` : String(errOrMessage ?? "")
  ).toLowerCase();
  return (
    msg.includes("out of memory") ||
    msg.includes("exceeded memory") ||
    msg.includes("memory limit") ||
    msg.includes("cannot allocate") ||
    msg.includes("webassembly.memory") ||
    msg.includes("rangeerror") ||
    msg.includes("maximum call stack") ||
    msg.includes("exceeded cpu") ||
    msg.includes("cpu time limit") ||
    msg.includes("error 1102") ||
    msg.includes("worker exceeded") ||
    msg.includes("isolate") ||
    msg.includes("linkerror") ||
    msg.includes("compileerror") ||
    msg.includes("missing import") ||
    msg.includes("enosys") ||
    msg.includes("tier1_promotable") ||
    msg.includes("unsupported wasi") ||
    msg.includes("dynamic worker http 5")
  );
}

// ---------------------------------------------------------------------------
// Cached `spock.wasm` asset bundle (fetched once from `env.ASSETS`, zero Worker bloat)
// ---------------------------------------------------------------------------

export interface SpockWasmBundle {
  readonly spockJs: string;
  readonly spockWasmJs: string;
  readonly spockWasmBg: ArrayBuffer;
}

let cachedSpockBundle: Promise<SpockWasmBundle> | null = null;

export function loadSpockWasmBundle(assets: AssetsFetcherLike): Promise<SpockWasmBundle> {
  if (!cachedSpockBundle) {
    cachedSpockBundle = (async () => {
      const [spockRes, glueRes, wasmRes] = await Promise.all([
        assets.fetch("https://assets.local/wasm/spock.js"),
        assets.fetch("https://assets.local/wasm/spock_wasm.js"),
        assets.fetch("https://assets.local/wasm/spock_wasm_bg.wasm"),
      ]);
      if (!spockRes.ok || !glueRes.ok || !wasmRes.ok) {
        throw new Error(
          `failed to load spock.wasm assets (spock=${spockRes.status}, glue=${glueRes.status}, wasm=${wasmRes.status})`,
        );
      }
      const [spockJs, spockWasmJs, spockWasmBg] = await Promise.all([
        spockRes.text(),
        glueRes.text(),
        wasmRes.arrayBuffer(),
      ]);
      return { spockJs, spockWasmJs, spockWasmBg };
    })().catch((err) => {
      cachedSpockBundle = null;
      throw err;
    });
  }
  return cachedSpockBundle;
}

// ---------------------------------------------------------------------------
// Dynamic Worker JS Harnesses (both airgapped with `globalOutbound: null`)
// ---------------------------------------------------------------------------

export const TIER1_CHECK_HARNESS_JS = /* js */ `
import spockWasmModule from "./spock_wasm_bg.wasm";
import { check, initSync } from "./spock.js";

let initialized = false;
function ensureInit() {
  if (!initialized) {
    initSync({ module: spockWasmModule });
    initialized = true;
  }
}

export default {
  async fetch(request) {
    const t0 = performance.now();
    try {
      ensureInit();
      const body = await request.json();
      const opts = {
        path: body.path || "spec.spock",
        ...(body.model ? { model: body.model } : {}),
        text: body.json === false,
      };
      const report = check(body.source, opts);
      const outcomeKind = report && report.outcome && report.outcome.kind ? report.outcome.kind : "ok";
      const exitCode =
        outcomeKind === "ok"
          ? 0
          : outcomeKind === "error" || outcomeKind === "limit" || outcomeKind === "out_of_memory"
            ? 150
            : 1;
      const stdout = body.json === false && typeof report.text === "string"
        ? report.text
        : JSON.stringify(report) + "\\n";
      return Response.json({
        ok: true,
        promotable: false,
        response: {
          exit_code: exitCode,
          stdout,
          stderr: "",
          elapsed_ms: Math.max(1, Math.round(performance.now() - t0)),
          runner_id: "tier1-dynamic",
        },
      });
    } catch (err) {
      const name = err && err.name ? String(err.name) : "Error";
      const msg = err && err.message ? String(err.message) : String(err);
      const promotable =
        name === "RangeError" ||
        /out of memory|memory|stack|cpu|allocate|compile|link/i.test(msg);
      if (promotable) {
        return Response.json(
          { ok: false, promotable: true, reason: name + ": " + msg },
          { status: 500 },
        );
      }
      // SpockError (syntax / type / model error) is a real user error (SPEC_ERROR = 150), not promotable.
      return Response.json({
        ok: true,
        promotable: false,
        response: {
          exit_code: 150,
          stdout: "",
          stderr: msg,
          elapsed_ms: Math.max(1, Math.round(performance.now() - t0)),
          runner_id: "tier1-dynamic",
        },
      });
    }
  },
};
`;

export const TIER1_DST_HARNESS_JS = /* js */ `
import targetModule from "./target.wasm";
import spockWasmModule from "./spock_wasm_bg.wasm";
import { initSync, trace as spockTrace } from "./spock.js";
import nodeCrypto from "node:crypto";

const VIRTUAL_EPOCH_NS = 1735689600000000000n;
const MASK64 = 0xffffffffffffffffn;
const ESUCCESS = 0;
const EBADF = 8;
const EEXIST = 20;
const EINVAL = 28;
const EIO = 29;
const ENOENT = 44;
const ENOSYS = 52;
const FILETYPE_CHARACTER_DEVICE = 2;
const FILETYPE_DIRECTORY = 3;
const FILETYPE_REGULAR_FILE = 4;

let spockInited = false;
function ensureSpock() {
  if (!spockInited) {
    initSync({ module: spockWasmModule });
    spockInited = true;
  }
}

class WasiExit extends Error {
  constructor(code) {
    super("wasi proc_exit(" + code + ")");
    this.code = code;
  }
}

class SplitMix64 {
  constructor(seedBig) {
    this.state = (BigInt(seedBig) ^ 0x9e3779b97f4a7c15n) & MASK64;
  }
  nextU64() {
    this.state = (this.state + 0x9e3779b97f4a7c15n) & MASK64;
    let z = this.state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK64;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK64;
    return (z ^ (z >> 31n)) & MASK64;
  }
  fillBytes(view, offset, len) {
    let i = 0;
    while (i < len) {
      let w = this.nextU64();
      const take = Math.min(8, len - i);
      for (let b = 0; b < take; b++) {
        view[offset + i + b] = Number((w >> BigInt(b * 8)) & 0xffn);
      }
      i += take;
    }
  }
}

class VirtualFs {
  constructor() {
    this.files = new Map();
    this.dirs = new Set(["/", "/tmp"]);
    this.fds = new Map();
    this.fds.set(3, { kind: "dir", path: "/" });
    this.nextFd = 4;
    this.failNextWrite = false;
  }
  clone() {
    const out = new VirtualFs();
    out.dirs = new Set(this.dirs);
    for (const [p, entry] of this.files.entries()) {
      out.files.set(p, {
        dirty: entry.dirty.slice(),
        durable: entry.durable ? entry.durable.slice() : null,
      });
    }
    return out;
  }
  normalize(base, rel) {
    const raw = rel.startsWith("/") ? rel : (base === "/" ? "/" + rel : base + "/" + rel);
    const parts = [];
    for (const seg of raw.split("/")) {
      if (!seg || seg === ".") continue;
      if (seg === "..") parts.pop();
      else parts.push(seg);
    }
    return "/" + parts.join("/");
  }
  powerLoss() {
    for (const [p, entry] of Array.from(this.files.entries())) {
      if (entry.durable === null) this.files.delete(p);
      else entry.dirty = entry.durable.slice();
    }
    this.fds.clear();
    this.fds.set(3, { kind: "dir", path: "/" });
    this.nextFd = 4;
  }
}

function createWasiRuntime(seed, steps, extraArgs, faultsJson, initialVfs) {
  const te = new TextEncoder();
  const td = new TextDecoder();
  const state = {
    rng: new SplitMix64(BigInt(seed)),
    vfs: initialVfs ? initialVfs.clone() : new VirtualFs(),
    virtualNs: 1000000000n,
    wallOffsetNs: 0n,
    warpedNs: 0n,
    args: ["spock-dst-wasm", ...(extraArgs || [])],
    envs: [
      "SPOCK_SEED=" + seed,
      "SPOCK_STEPS=" + steps,
      "SPOCK_FAULTS=" + (faultsJson || "{}"),
      "HOME=/",
      "TMPDIR=/tmp",
    ],
    stdoutChunks: [],
    stderrChunks: [],
    memory: null,
    netQueues: new Map(),
    partitions: new Set(),
    enosysHit: null,
  };

  function mem() {
    const buf = state.memory.buffer;
    return { u8: new Uint8Array(buf), dv: new DataView(buf) };
  }

  function resetForSeed(nextSeed, nextSteps, nextExtraArgs, nextFaultsJson, snapVfs) {
    state.rng = new SplitMix64(BigInt(nextSeed));
    state.vfs = snapVfs ? snapVfs.clone() : new VirtualFs();
    state.virtualNs = 1000000000n;
    state.wallOffsetNs = 0n;
    state.warpedNs = 0n;
    state.args = ["spock-dst-wasm", ...(nextExtraArgs || [])];
    state.envs[0] = "SPOCK_SEED=" + nextSeed;
    state.envs[1] = "SPOCK_STEPS=" + nextSteps;
    state.envs[2] = "SPOCK_FAULTS=" + (nextFaultsJson || "{}");
    state.stdoutChunks = [];
    state.stderrChunks = [];
    state.netQueues.clear();
    state.partitions.clear();
    state.enosysHit = null;
  }

  function concatBytes(chunks) {
    let total = 0;
    for (const c of chunks) total += c.byteLength;
    const out = new Uint8Array(total);
    let off = 0;
    for (const c of chunks) {
      out.set(c, off);
      off += c.byteLength;
    }
    return out;
  }

  const enosys = (fnName) => () => {
    state.enosysHit = fnName;
    return ENOSYS;
  };

  const wasi = {
    args_sizes_get(argcPtr, argvBufSizePtr) {
      const { dv } = mem();
      let bufLen = 0;
      for (const a of state.args) bufLen += te.encode(a).byteLength + 1;
      dv.setUint32(argcPtr, state.args.length, true);
      dv.setUint32(argvBufSizePtr, bufLen, true);
      return ESUCCESS;
    },
    args_get(argvPtr, argvBufPtr) {
      const { u8, dv } = mem();
      let cur = argvBufPtr;
      for (let i = 0; i < state.args.length; i++) {
        dv.setUint32(argvPtr + i * 4, cur, true);
        const bytes = te.encode(state.args[i]);
        u8.set(bytes, cur);
        u8[cur + bytes.byteLength] = 0;
        cur += bytes.byteLength + 1;
      }
      return ESUCCESS;
    },
    environ_sizes_get(countPtr, bufSizePtr) {
      const { dv } = mem();
      let bufLen = 0;
      for (const e of state.envs) bufLen += te.encode(e).byteLength + 1;
      dv.setUint32(countPtr, state.envs.length, true);
      dv.setUint32(bufSizePtr, bufLen, true);
      return ESUCCESS;
    },
    environ_get(envPtr, envBufPtr) {
      const { u8, dv } = mem();
      let cur = envBufPtr;
      for (let i = 0; i < state.envs.length; i++) {
        dv.setUint32(envPtr + i * 4, cur, true);
        const bytes = te.encode(state.envs[i]);
        u8.set(bytes, cur);
        u8[cur + bytes.byteLength] = 0;
        cur += bytes.byteLength + 1;
      }
      return ESUCCESS;
    },
    clock_res_get(_id, resPtr) {
      mem().dv.setBigUint64(resPtr, 1n, true);
      return ESUCCESS;
    },
    clock_time_get(clockId, _precision, timePtr) {
      state.virtualNs += 1000n;
      const val =
        clockId === 0
          ? VIRTUAL_EPOCH_NS + state.virtualNs + state.wallOffsetNs
          : state.virtualNs;
      mem().dv.setBigUint64(timePtr, val < 0n ? 0n : val, true);
      return ESUCCESS;
    },
    random_get(bufPtr, bufLen) {
      state.rng.fillBytes(mem().u8, bufPtr, bufLen);
      return ESUCCESS;
    },
    poll_oneoff(inPtr, outPtr, nsubs, neventsPtr) {
      const { u8, dv } = mem();
      if (nsubs === 0) {
        dv.setUint32(neventsPtr, 0, true);
        return ESUCCESS;
      }
      let minDelta = null;
      let chosenIdx = 0;
      for (let i = 0; i < nsubs; i++) {
        const subOff = inPtr + i * 48;
        const tag = u8[subOff + 8];
        if (tag === 0) {
          const clockId = dv.getUint32(subOff + 16, true);
          const timeout = dv.getBigUint64(subOff + 24, true);
          const flags = dv.getUint16(subOff + 40, true);
          let delta = timeout;
          if ((flags & 1) !== 0) {
            const now =
              clockId === 0
                ? VIRTUAL_EPOCH_NS + state.virtualNs + state.wallOffsetNs
                : state.virtualNs;
            delta = timeout > now ? timeout - now : 0n;
          }
          if (minDelta === null || delta < minDelta) {
            minDelta = delta;
            chosenIdx = i;
          }
        }
      }
      if (minDelta !== null && minDelta > 0n) {
        state.virtualNs += minDelta;
        state.warpedNs += minDelta;
      }
      const subOff = inPtr + chosenIdx * 48;
      dv.setBigUint64(outPtr, dv.getBigUint64(subOff, true), true);
      dv.setUint16(outPtr + 8, ESUCCESS, true);
      u8[outPtr + 10] = u8[subOff + 8];
      dv.setUint32(neventsPtr, 1, true);
      return ESUCCESS;
    },
    sched_yield: () => ESUCCESS,
    proc_exit(code) {
      throw new WasiExit(code);
    },
    fd_prestat_get(fd, prestatPtr) {
      if (fd !== 3) return EBADF;
      const { u8, dv } = mem();
      u8[prestatPtr] = 0;
      dv.setUint32(prestatPtr + 4, 1, true);
      return ESUCCESS;
    },
    fd_prestat_dir_name(fd, pathPtr, pathLen) {
      if (fd !== 3) return EBADF;
      if (pathLen >= 1) mem().u8[pathPtr] = 47;
      return ESUCCESS;
    },
    fd_fdstat_get(fd, bufPtr) {
      const { u8, dv } = mem();
      u8.fill(0, bufPtr, bufPtr + 24);
      if (fd <= 2) {
        u8[bufPtr] = FILETYPE_CHARACTER_DEVICE;
        dv.setBigUint64(bufPtr + 8, 0xffffffffn, true);
        dv.setBigUint64(bufPtr + 16, 0xffffffffn, true);
        return ESUCCESS;
      }
      const desc = state.vfs.fds.get(fd);
      if (!desc) return EBADF;
      u8[bufPtr] = desc.kind === "dir" ? FILETYPE_DIRECTORY : FILETYPE_REGULAR_FILE;
      dv.setBigUint64(bufPtr + 8, 0xffffffffn, true);
      dv.setBigUint64(bufPtr + 16, 0xffffffffn, true);
      return ESUCCESS;
    },
    fd_fdstat_set_flags: () => ESUCCESS,
    fd_filestat_get(fd, bufPtr) {
      const { u8, dv } = mem();
      u8.fill(0, bufPtr, bufPtr + 64);
      const desc = state.vfs.fds.get(fd);
      if (!desc) return fd <= 2 ? ESUCCESS : EBADF;
      if (desc.kind === "dir") {
        u8[bufPtr + 16] = FILETYPE_DIRECTORY;
      } else {
        const entry = state.vfs.files.get(desc.path);
        u8[bufPtr + 16] = FILETYPE_REGULAR_FILE;
        dv.setBigUint64(bufPtr + 32, BigInt(entry ? entry.dirty.byteLength : 0), true);
      }
      return ESUCCESS;
    },
    path_filestat_get(dirFd, _flags, pathPtr, pathLen, bufPtr) {
      const desc = state.vfs.fds.get(dirFd);
      if (!desc || desc.kind !== "dir") return EBADF;
      const { u8, dv } = mem();
      const full = state.vfs.normalize(desc.path, td.decode(u8.subarray(pathPtr, pathPtr + pathLen)));
      u8.fill(0, bufPtr, bufPtr + 64);
      if (state.vfs.dirs.has(full)) {
        u8[bufPtr + 16] = FILETYPE_DIRECTORY;
        return ESUCCESS;
      }
      const entry = state.vfs.files.get(full);
      if (!entry) return ENOENT;
      u8[bufPtr + 16] = FILETYPE_REGULAR_FILE;
      dv.setBigUint64(bufPtr + 32, BigInt(entry.dirty.byteLength), true);
      return ESUCCESS;
    },
    path_open(dirFd, _dirFlags, pathPtr, pathLen, oflags, _rBase, _rInh, fdFlags, outFdPtr) {
      const desc = state.vfs.fds.get(dirFd);
      if (!desc || desc.kind !== "dir") return EBADF;
      const { u8, dv } = mem();
      const full = state.vfs.normalize(desc.path, td.decode(u8.subarray(pathPtr, pathPtr + pathLen)));
      const creat = (oflags & 1) !== 0;
      const dir = (oflags & 2) !== 0;
      const excl = (oflags & 4) !== 0;
      const trunc = (oflags & 8) !== 0;
      if (dir || state.vfs.dirs.has(full)) {
        if (!state.vfs.dirs.has(full)) return ENOENT;
        const fd = state.vfs.nextFd++;
        state.vfs.fds.set(fd, { kind: "dir", path: full });
        dv.setUint32(outFdPtr, fd, true);
        return ESUCCESS;
      }
      let entry = state.vfs.files.get(full);
      if (entry && excl && creat) return EEXIST;
      if (!entry) {
        if (!creat) return ENOENT;
        entry = { dirty: new Uint8Array(0), durable: null };
        state.vfs.files.set(full, entry);
      } else if (trunc) {
        entry.dirty = new Uint8Array(0);
      }
      const fd = state.vfs.nextFd++;
      state.vfs.fds.set(fd, {
        kind: "file",
        path: full,
        offset: (fdFlags & 1) !== 0 ? entry.dirty.byteLength : 0,
        append: (fdFlags & 1) !== 0,
      });
      dv.setUint32(outFdPtr, fd, true);
      return ESUCCESS;
    },
    fd_write(fd, iovsPtr, iovsLen, nwrittenPtr) {
      const { u8, dv } = mem();
      let total = 0;
      const parts = [];
      for (let i = 0; i < iovsLen; i++) {
        const ptr = dv.getUint32(iovsPtr + i * 8, true);
        const len = dv.getUint32(iovsPtr + i * 8 + 4, true);
        if (len > 0) {
          parts.push(u8.slice(ptr, ptr + len));
          total += len;
        }
      }
      if (fd === 1) {
        for (const p of parts) state.stdoutChunks.push(p);
        dv.setUint32(nwrittenPtr, total, true);
        return ESUCCESS;
      }
      if (fd === 2) {
        for (const p of parts) state.stderrChunks.push(p);
        dv.setUint32(nwrittenPtr, total, true);
        return ESUCCESS;
      }
      const desc = state.vfs.fds.get(fd);
      if (!desc || desc.kind !== "file") return EBADF;
      if (state.vfs.failNextWrite) {
        state.vfs.failNextWrite = false;
        return EIO;
      }
      const entry = state.vfs.files.get(desc.path);
      if (!entry) return EBADF;
      const chunk = concatBytes(parts);
      const writeOff = desc.append ? entry.dirty.byteLength : desc.offset;
      const newLen = Math.max(entry.dirty.byteLength, writeOff + chunk.byteLength);
      if (newLen > entry.dirty.byteLength) {
        const grown = new Uint8Array(newLen);
        grown.set(entry.dirty);
        entry.dirty = grown;
      }
      entry.dirty.set(chunk, writeOff);
      desc.offset = writeOff + chunk.byteLength;
      dv.setUint32(nwrittenPtr, total, true);
      return ESUCCESS;
    },
    fd_read(fd, iovsPtr, iovsLen, nreadPtr) {
      const { u8, dv } = mem();
      if (fd === 0) {
        dv.setUint32(nreadPtr, 0, true);
        return ESUCCESS;
      }
      const desc = state.vfs.fds.get(fd);
      if (!desc || desc.kind !== "file") return EBADF;
      const entry = state.vfs.files.get(desc.path);
      if (!entry) return EBADF;
      let total = 0;
      for (let i = 0; i < iovsLen; i++) {
        const ptr = dv.getUint32(iovsPtr + i * 8, true);
        const len = dv.getUint32(iovsPtr + i * 8 + 4, true);
        const avail = Math.max(0, entry.dirty.byteLength - desc.offset);
        const take = Math.min(len, avail);
        if (take > 0) {
          u8.set(entry.dirty.subarray(desc.offset, desc.offset + take), ptr);
          desc.offset += take;
          total += take;
        }
      }
      dv.setUint32(nreadPtr, total, true);
      return ESUCCESS;
    },
    fd_seek(fd, offsetBig, whence, newOffPtr) {
      const desc = state.vfs.fds.get(fd);
      if (!desc || desc.kind !== "file") return EBADF;
      const entry = state.vfs.files.get(desc.path);
      if (!entry) return EBADF;
      const off = Number(offsetBig);
      let next = desc.offset;
      if (whence === 0) next = off;
      else if (whence === 1) next = desc.offset + off;
      else if (whence === 2) next = entry.dirty.byteLength + off;
      else return EINVAL;
      if (next < 0) return EINVAL;
      desc.offset = next;
      mem().dv.setBigUint64(newOffPtr, BigInt(next), true);
      return ESUCCESS;
    },
    fd_sync(fd) {
      const desc = state.vfs.fds.get(fd);
      if (!desc || desc.kind !== "file") return fd === 3 ? ESUCCESS : EBADF;
      const entry = state.vfs.files.get(desc.path);
      if (entry) entry.durable = entry.dirty.slice();
      return ESUCCESS;
    },
    fd_datasync(fd) {
      return wasi.fd_sync(fd);
    },
    fd_close(fd) {
      if (fd <= 3) return ESUCCESS;
      state.vfs.fds.delete(fd);
      return ESUCCESS;
    },
    path_create_directory(dirFd, pathPtr, pathLen) {
      const desc = state.vfs.fds.get(dirFd);
      if (!desc || desc.kind !== "dir") return EBADF;
      const { u8 } = mem();
      state.vfs.dirs.add(state.vfs.normalize(desc.path, td.decode(u8.subarray(pathPtr, pathPtr + pathLen))));
      return ESUCCESS;
    },
    path_unlink_file(dirFd, pathPtr, pathLen) {
      const desc = state.vfs.fds.get(dirFd);
      if (!desc || desc.kind !== "dir") return EBADF;
      const { u8 } = mem();
      const full = state.vfs.normalize(desc.path, td.decode(u8.subarray(pathPtr, pathPtr + pathLen)));
      return state.vfs.files.delete(full) ? ESUCCESS : ENOENT;
    },
    path_rename(oldFd, oldPtr, oldLen, newFd, newPtr, newLen) {
      const d1 = state.vfs.fds.get(oldFd);
      const d2 = state.vfs.fds.get(newFd);
      if (!d1 || !d2) return EBADF;
      const { u8 } = mem();
      const from = state.vfs.normalize(d1.path, td.decode(u8.subarray(oldPtr, oldPtr + oldLen)));
      const to = state.vfs.normalize(d2.path, td.decode(u8.subarray(newPtr, newPtr + newLen)));
      const entry = state.vfs.files.get(from);
      if (!entry) return ENOENT;
      state.vfs.files.delete(from);
      state.vfs.files.set(to, entry);
      return ESUCCESS;
    },
    fd_pread: enosys("fd_pread"),
    fd_pwrite: enosys("fd_pwrite"),
    fd_readdir: enosys("fd_readdir"),
    fd_renumber: enosys("fd_renumber"),
    fd_tell: (fd, outPtr) => wasi.fd_seek(fd, 0n, 1, outPtr),
    fd_advise: () => ESUCCESS,
    fd_allocate: enosys("fd_allocate"),
    fd_filestat_set_size: enosys("fd_filestat_set_size"),
    fd_filestat_set_times: () => ESUCCESS,
    path_filestat_set_times: () => ESUCCESS,
    path_link: enosys("path_link"),
    path_readlink: enosys("path_readlink"),
    path_remove_directory: enosys("path_remove_directory"),
    path_symlink: enosys("path_symlink"),
    proc_raise: enosys("proc_raise"),
    sock_accept: enosys("sock_accept"),
    sock_recv: enosys("sock_recv"),
    sock_send: enosys("sock_send"),
    sock_shutdown: enosys("sock_shutdown"),
  };

  const spockDst = {
    crypto_sha256(inPtr, inLen, out32Ptr) {
      const { u8 } = mem();
      const hash = nodeCrypto.createHash("sha256").update(u8.subarray(inPtr, inPtr + inLen)).digest();
      u8.set(hash, out32Ptr);
      return 0;
    },
    crypto_hmac_sha256(keyPtr, keyLen, msgPtr, msgLen, out32Ptr) {
      const { u8 } = mem();
      const mac = nodeCrypto
        .createHmac("sha256", u8.subarray(keyPtr, keyPtr + keyLen))
        .update(u8.subarray(msgPtr, msgPtr + msgLen))
        .digest();
      u8.set(mac, out32Ptr);
      return 0;
    },
    vfs_power_loss() {
      state.vfs.powerLoss();
      return 0;
    },
    vfs_inject_write_err() {
      state.vfs.failNextWrite = true;
      return 0;
    },
    clock_now_ns() {
      return state.virtualNs;
    },
    clock_skew_ns(deltaBig) {
      state.wallOffsetNs += BigInt(deltaBig);
      return 0;
    },
    net_send(fromNode, toNode, ptr, len) {
      if (state.partitions.has(fromNode + "->" + toNode)) return 1;
      const { u8 } = mem();
      const q = state.netQueues.get(toNode) || [];
      q.push({ from: fromNode, payload: u8.slice(ptr, ptr + len) });
      state.netQueues.set(toNode, q);
      return 0;
    },
    net_recv(nodeId, outFromPtr, outBufPtr, outBufCap) {
      const q = state.netQueues.get(nodeId);
      if (!q || q.length === 0) return -1;
      const msg = q.shift();
      const { u8, dv } = mem();
      dv.setInt32(outFromPtr, msg.from, true);
      const take = Math.min(outBufCap, msg.payload.byteLength);
      u8.set(msg.payload.subarray(0, take), outBufPtr);
      return take;
    },
    net_partition(a, b, enabled) {
      const k1 = a + "->" + b;
      const k2 = b + "->" + a;
      if (enabled) {
        state.partitions.add(k1);
        state.partitions.add(k2);
      } else {
        state.partitions.delete(k1);
        state.partitions.delete(k2);
      }
      return 0;
    },
    net_pending(nodeId) {
      const q = state.netQueues.get(nodeId);
      return q ? q.length : 0;
    },
  };

  return {
    state,
    imports: { wasi_snapshot_preview1: wasi, spock_dst: spockDst },
    resetForSeed,
    stdoutText: () => td.decode(concatBytes(state.stdoutChunks)),
    stderrText: () => td.decode(concatBytes(state.stderrChunks)),
  };
}

let warmSnap = null;

function createWarmSnapshot(steps, extraArgs, faultsJson, configKey) {
  const rt = createWasiRuntime(0, steps, extraArgs, faultsJson, null);
  const instance = new WebAssembly.Instance(targetModule, rt.imports);
  rt.state.memory = instance.exports.memory;
  try {
    if (typeof instance.exports._initialize === "function") instance.exports._initialize();
    else if (typeof instance.exports._start === "function") instance.exports._start();
  } catch (err) {
    if (!(err instanceof WasiExit) || err.code !== 0) throw err;
  }
  const memSnap = new Uint8Array(rt.state.memory.buffer).slice();
  const globalSnaps = [];
  for (const [, v] of Object.entries(instance.exports)) {
    if (v instanceof WebAssembly.Global) {
      try {
        const orig = v.value;
        v.value = orig;
        globalSnaps.push([v, orig]);
      } catch {}
    }
  }
  return {
    configKey,
    instance,
    rt,
    memSnap,
    globalSnaps,
    vfsSnap: rt.state.vfs.clone(),
    enosysHit: rt.state.enosysHit,
  };
}

function mapTraceOutcome(report) {
  const kind = report && report.outcome && report.outcome.kind ? String(report.outcome.kind) : "matches";
  if (kind === "matches" || kind === "ok") return { actual: "ok", ok: true };
  if (kind === "diverges" || kind === "diverged" || kind === "divergence") {
    return { actual: "diverges", ok: false };
  }
  if (kind === "invariant" && report.outcome.name) {
    return { actual: "invariant(" + report.outcome.name + ")", ok: false };
  }
  if ((kind === "step_property" || kind === "property") && report.outcome.name) {
    return { actual: "property(" + report.outcome.name + ")", ok: false };
  }
  if (kind === "coverage") return { actual: "coverage", ok: false };
  if (kind === "deadlock") return { actual: "deadlock", ok: false };
  return { actual: kind, ok: false };
}

function matchExpect(expect, actual) {
  if (expect === actual) return true;
  if (expect === "invariant") return actual.startsWith("invariant(");
  if (expect === "property") return actual.startsWith("property(");
  return false;
}

export default {
  async fetch(request) {
    const t0 = performance.now();
    try {
      ensureSpock();
      const req = await request.json();
      const seedStart = Number(req.seed_start ?? 0);
      const seedEnd = Number(req.seed_end ?? seedStart + 1);
      const steps = Number(req.steps ?? 30);
      const extraArgs = Array.isArray(req.args) ? req.args : [];
      const faultsJson = req.faults ? JSON.stringify(req.faults) : "{}";
      const wasmHash = String(req.wasm_hash ?? "");
      const configKey = JSON.stringify({ wasmHash, args: extraArgs, faults: faultsJson });
      const specSource = String(req.spec_source ?? "");
      const specPath = String(req.spec_path ?? "spec.spock");
      const testName = String(req.test_name ?? "test");
      const model = typeof req.model === "string" && req.model ? req.model : undefined;
      const expect = typeof req.expect === "string" && req.expect ? req.expect : "ok";
      const runnerId = String(req.runner_id ?? "tier1-dynamic");

      const exportsList = WebAssembly.Module.exports(targetModule);
      const hasSpockRun = exportsList.some((e) => e.name === "spock_run" && e.kind === "function");

      let seedsRun = 0;
      let failedSeed = null;
      let actual = "ok";
      let detail = undefined;
      let actionsTotal = 0;
      let fieldsTotal = 0;
      let missingActionsSet = null;
      let missingFieldsSet = null;

      if (hasSpockRun && (!warmSnap || warmSnap.configKey !== configKey)) {
        warmSnap = createWarmSnapshot(steps, extraArgs, faultsJson, configKey);
        if (warmSnap.enosysHit !== null) {
          const hit = warmSnap.enosysHit;
          warmSnap = null;
          return Response.json(
            {
              tier1_promotable: true,
              error: "unsupported WASI syscall ENOSYS: " + hit,
            },
            { status: 500 },
          );
        }
      }

      for (let seed = seedStart; seed < seedEnd; seed++) {
        let outText = "";
        let errText = "";
        let exitCode = 0;
        let enosysHit = null;

        if (hasSpockRun) {
          if (
            !warmSnap ||
            warmSnap.configKey !== configKey ||
            warmSnap.rt.state.memory.buffer.byteLength !== warmSnap.memSnap.byteLength
          ) {
            warmSnap = createWarmSnapshot(steps, extraArgs, faultsJson, configKey);
          }
          new Uint8Array(warmSnap.rt.state.memory.buffer).set(warmSnap.memSnap);
          for (const [g, val] of warmSnap.globalSnaps) g.value = val;
          warmSnap.rt.resetForSeed(seed, steps, extraArgs, faultsJson, warmSnap.vfsSnap);
          try {
            warmSnap.instance.exports.spock_run(BigInt(seed), BigInt(steps));
          } catch (err) {
            if (err instanceof WasiExit) {
              exitCode = err.code;
            } else {
              warmSnap = null;
              throw err;
            }
          }
          outText = warmSnap.rt.stdoutText();
          errText = warmSnap.rt.stderrText();
          enosysHit = warmSnap.rt.state.enosysHit;
          // Invalidate warmSnap if linear memory grew or execution exited non-zero so the next seed re-instantiates cleanly.
          if (
            exitCode !== 0 ||
            warmSnap.rt.state.memory.buffer.byteLength !== warmSnap.memSnap.byteLength
          ) {
            warmSnap = null;
          }
        } else {
          const rt = createWasiRuntime(seed, steps, extraArgs, faultsJson, null);
          const instance = new WebAssembly.Instance(targetModule, rt.imports);
          rt.state.memory = instance.exports.memory;
          try {
            if (typeof instance.exports._start === "function") instance.exports._start();
          } catch (err) {
            if (err instanceof WasiExit) exitCode = err.code;
            else throw err;
          }
          outText = rt.stdoutText();
          errText = rt.stderrText();
          enosysHit = rt.state.enosysHit;
        }

        // Always promote to Tier-2 whenever an unsupported WASI syscall (ENOSYS) was hit, regardless of exitCode.
        if (enosysHit !== null) {
          warmSnap = null;
          return Response.json(
            {
              tier1_promotable: true,
              error: "unsupported WASI syscall ENOSYS: " + enosysHit,
            },
            { status: 500 },
          );
        }

        seedsRun += 1;

        if (exitCode !== 0) {
          actual = "error";
          failedSeed = seed;
          detail = errText.trim() || "guest exited with code " + exitCode;
          break;
        }

        const traceReport = spockTrace(specSource, outText, {
          path: specPath,
          ...(model ? { model } : {}),
        });
        const cov = traceReport && traceReport.coverage;
        if (cov) {
          const leafTotal = Array.isArray(cov.leaf_actions)
            ? cov.leaf_actions.length
            : Number(cov.actions_total ?? 0);
          const fieldTotal = Array.isArray(cov.spec_fields)
            ? cov.spec_fields.length
            : Number(cov.fields_total ?? 0);
          actionsTotal = Math.max(actionsTotal, leafTotal);
          fieldsTotal = Math.max(fieldsTotal, fieldTotal);
          const ma = new Set(Array.isArray(cov.missing_actions) ? cov.missing_actions : []);
          const mf = new Set(Array.isArray(cov.missing_fields) ? cov.missing_fields : []);
          if (missingActionsSet === null) {
            missingActionsSet = ma;
          } else {
            missingActionsSet = new Set([...missingActionsSet].filter((x) => ma.has(x)));
          }
          if (missingFieldsSet === null) {
            missingFieldsSet = mf;
          } else {
            missingFieldsSet = new Set([...missingFieldsSet].filter((x) => mf.has(x)));
          }
        }

        const mapped = mapTraceOutcome(traceReport);
        if (!mapped.ok) {
          actual = mapped.actual;
          failedSeed = seed;
          detail = JSON.stringify(traceReport.outcome).slice(0, 800);
          break;
        }
      }

      const missingActions = missingActionsSet ? [...missingActionsSet] : [];
      const missingFields = missingFieldsSet ? [...missingFieldsSet] : [];
      const actionsCovered = Math.max(0, actionsTotal - missingActions.length);
      const fieldsCovered = Math.max(0, fieldsTotal - missingFields.length);
      const passed = matchExpect(expect, actual);
      const elapsedMs = Math.max(1, Math.round(performance.now() - t0));
      const seconds = Number((elapsedMs / 1000).toFixed(4));
      const seedsPerSec = seconds > 0 ? Number((seedsRun / seconds).toFixed(1)) : seedsRun;

      const shardResp = {
        shard_index: Number(req.shard_index ?? 0),
        seed_start: seedStart,
        seed_end: seedEnd,
        elapsed_ms: elapsedMs,
        runner_id: runnerId,
        result: {
          name: testName,
          spec: specPath,
          model: model || "",
          runtime: "wasm",
          entry: String(req.entry ?? ""),
          mode: "dst",
          expected: expect,
          actual,
          passed,
          seeds_run: seedsRun,
          failed_seed: failedSeed,
          seconds,
          seeds_per_sec: seedsPerSec,
          actions_covered: actionsCovered,
          actions_total: actionsTotal,
          fields_covered: fieldsCovered,
          fields_total: fieldsTotal,
          missing_actions: missingActions,
          missing_fields: missingFields,
          ...(failedSeed !== null ? { replay: "spock test " + specPath + " --test " + testName + " --seed " + failedSeed } : {}),
          ...(detail ? { detail } : {}),
        },
      };
      return Response.json(shardResp);
    } catch (err) {
      warmSnap = null;
      const name = err && err.name ? String(err.name) : "Error";
      const msg = err && err.message ? String(err.message) : String(err);
      return Response.json(
        {
          tier1_promotable: true,
          error: name + ": " + msg,
        },
        { status: 500 },
      );
    }
  },
};
`;

/** Run a single-file pure `.spock` `check` in an airgapped Tier-1 Dynamic Worker. */
export async function runCheckInTier1Dynamic(
  loader: WorkerLoaderBindingLike,
  assets: AssetsFetcherLike,
  specSource: string,
  specPath: string,
  body: CloudCheckRequest,
): Promise<
  | { readonly ok: true; readonly response: CommandRunResponse }
  | { readonly ok: false; readonly promotable: boolean; readonly reason: string }
> {
  try {
    const bundle = await loadSpockWasmBundle(assets);
    const stub = loader.get("spock-tier1-check-v1", async () => ({
      compatibilityDate: "2026-12-15",
      compatibilityFlags: ["nodejs_compat"],
      mainModule: "check_harness.js",
      modules: {
        "check_harness.js": { js: TIER1_CHECK_HARNESS_JS },
        "spock.js": { js: bundle.spockJs },
        "spock_wasm.js": { js: bundle.spockWasmJs },
        "spock_wasm_bg.wasm": { wasm: bundle.spockWasmBg },
      },
      globalOutbound: null,
    }));

    const res = await stub.getEntrypoint().fetch(
      new Request("https://tier1-check.internal/check", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          source: specSource,
          path: specPath,
          model: body.model,
          json: body.json !== false,
        }),
      }),
    );
    const text = await res.text();
    let parsed: {
      ok?: boolean;
      promotable?: boolean;
      reason?: string;
      response?: CommandRunResponse;
    } | null = null;
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }
    if (!res.ok || !parsed?.ok || !parsed.response) {
      const reason = parsed?.reason ?? `dynamic worker HTTP ${res.status}: ${text.slice(0, 300)}`;
      return {
        ok: false,
        promotable: parsed?.promotable ?? isTier1PromotableError(reason),
        reason,
      };
    }
    return { ok: true, response: parsed.response };
  } catch (err) {
    const reason = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
    return { ok: false, promotable: true, reason };
  }
}

export interface Tier1DstShardInput {
  readonly wasmHash: string;
  readonly wasmBytes: Uint8Array;
  readonly specSource: string;
  readonly specPath: string;
  readonly testName: string;
  readonly testConfig: ParsedSpockTestConfig;
  readonly shardIndex: number;
  readonly seedStart: number;
  readonly seedEnd: number;
  readonly stepsOverride?: number;
}

export function buildTier1DstWorkerId(
  wasmHash: string,
  extraArgs: readonly string[],
  faults: Readonly<Record<string, unknown>>,
  shardIndex: number,
): string {
  const canonical = JSON.stringify({
    wasmHash,
    args: extraArgs,
    faults: Object.keys(faults)
      .sort()
      .reduce<Record<string, unknown>>((acc, k) => {
        acc[k] = faults[k];
        return acc;
      }, {}),
  });
  let h = 2166136261;
  for (let i = 0; i < canonical.length; i++) {
    h ^= canonical.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const cfgHex = (h >>> 0).toString(16).padStart(8, "0");
  return `spock-tier1-dst-v1:${wasmHash.slice(0, 12)}:${cfgHex}:s${shardIndex % 8}`;
}

/** Run one WASI P1 DST seed shard in an airgapped Tier-1 Dynamic Worker. */
export async function runDstShardInTier1Dynamic(
  loader: WorkerLoaderBindingLike,
  assets: AssetsFetcherLike,
  input: Tier1DstShardInput,
  signal?: AbortSignal,
): Promise<
  | { readonly ok: true; readonly shard: ShardResponse }
  | { readonly ok: false; readonly promotable: boolean; readonly reason: string }
> {
  try {
    const bundle = await loadSpockWasmBundle(assets);
    const wasmCopy = new Uint8Array(input.wasmBytes.byteLength);
    wasmCopy.set(input.wasmBytes);
    const wasmBuf: ArrayBuffer = wasmCopy.buffer;
    // Key Dynamic Worker ID by (wasmHash, extraArgs, faultsJson) + bounded shard slot.
    const workerId = buildTier1DstWorkerId(
      input.wasmHash,
      input.testConfig.args,
      input.testConfig.faults,
      input.shardIndex,
    );
    const stub = loader.get(workerId, async () => ({
      compatibilityDate: "2026-12-15",
      compatibilityFlags: ["nodejs_compat"],
      mainModule: "dst_harness.js",
      modules: {
        "dst_harness.js": { js: TIER1_DST_HARNESS_JS },
        "spock.js": { js: bundle.spockJs },
        "spock_wasm.js": { js: bundle.spockWasmJs },
        "spock_wasm_bg.wasm": { wasm: bundle.spockWasmBg },
        "target.wasm": { wasm: wasmBuf },
      },
      globalOutbound: null,
    }));

    const res = await stub.getEntrypoint().fetch(
      new Request("https://tier1-dst.internal/run", {
        method: "POST",
        headers: { "content-type": "application/json" },
        signal,
        body: JSON.stringify({
          shard_index: input.shardIndex,
          seed_start: input.seedStart,
          seed_end: input.seedEnd,
          steps: input.stepsOverride ?? input.testConfig.steps ?? 30,
          args: input.testConfig.args,
          faults: input.testConfig.faults,
          wasm_hash: input.wasmHash,
          spec_source: input.specSource,
          spec_path: input.specPath,
          test_name: input.testName,
          entry: input.testConfig.entry ?? "",
          model: input.testConfig.model,
          expect: input.testConfig.expect,
          runner_id: `tier1-dynamic-s${input.shardIndex}`,
        }),
      }),
    );

    const text = await res.text();
    let parsed: Record<string, unknown> | null = null;
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      parsed = null;
    }

    if (!res.ok || !parsed || !parsed.result) {
      const reason =
        (typeof parsed?.error === "string" ? parsed.error : null) ??
        `dynamic worker HTTP ${res.status}: ${text.slice(0, 300)}`;
      return {
        ok: false,
        promotable: Boolean(parsed?.tier1_promotable) || isTier1PromotableError(reason),
        reason,
      };
    }

    const shard = parsed as unknown as ShardResponse;
    // Double-check `matchesExpect` consistency on host side.
    if (shard.result && typeof shard.result.expected === "string") {
      shard.result.passed = matchesExpect(shard.result.expected, shard.result.actual);
    }
    return { ok: true, shard };
  } catch (err) {
    if (signal?.aborted) {
      if (signal.reason === "tier1_timeout") {
        return { ok: false, promotable: true, reason: "tier1 shard timed out" };
      }
      return { ok: false, promotable: false, reason: "aborted" };
    }
    const reason = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
    return { ok: false, promotable: isTier1PromotableError(reason) || true, reason };
  }
}
