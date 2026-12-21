import * as fs from "node:fs";
import { Ok, Error as GleamError } from "./gleam.mjs";

const MASK64 = 0xffffffffffffffffn;
const GAMMA = 0x9e3779b97f4a7c15n;
const MUL1 = 0xbf58476d1ce4e5b9n;
const MUL2 = 0x94d049bb133111ebn;

// Store 64-bit SplitMix state cleanly using BigInt handles (so JS Number precision never truncates).
const rngStates = new Map();
let nextRngHandle = 1;

export function get_env(name) {
  const val = typeof process !== "undefined" && process.env ? process.env[name] : undefined;
  return val === undefined ? new GleamError(undefined) : new Ok(val);
}

export function file_exists(path) {
  try {
    return fs.existsSync(path);
  } catch {
    return false;
  }
}

export function splitmix_init(seed) {
  const handle = nextRngHandle++;
  const s = (BigInt(seed) ^ GAMMA) & MASK64;
  rngStates.set(handle, s);
  return handle;
}

export function splitmix_next_u32(handle) {
  const cur = rngStates.get(handle) ?? GAMMA;
  const next = (cur + GAMMA) & MASK64;
  let z = next;
  z = ((z ^ (z >> 30n)) * MUL1) & MASK64;
  z = ((z ^ (z >> 27n)) * MUL2) & MASK64;
  const out = (z ^ (z >> 31n)) & MASK64;
  const nextHandle = nextRngHandle++;
  rngStates.set(nextHandle, next);
  return [Number(out >> 32n), nextHandle];
}

export function write_stdout_line(line) {
  process.stdout.write(`${line}\n`);
  return undefined;
}

export function ctl_file_exchange(path, line) {
  let fd;
  try {
    fd = fs.openSync(path, "r+");
    fs.writeSync(fd, `${line}\n`);
    const chunks = [];
    const one = Buffer.alloc(1);
    while (true) {
      const n = fs.readSync(fd, one, 0, 1, null);
      if (n <= 0) break;
      if (one[0] === 0x0a) break;
      chunks.push(one[0]);
    }
    if (chunks.length === 0) return new GleamError("empty response");
    return new Ok(Buffer.from(chunks).toString("utf8"));
  } catch (err) {
    return new GleamError(err?.message ?? String(err));
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        // ignore
      }
    }
  }
}

export function float_to_json(f) {
  return Number.isFinite(f) ? String(f) : "null";
}
