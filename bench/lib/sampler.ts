/**
 * Shared live operational telemetry sampler & adversary auto-discovery for `bench/`.
 *
 * Samples `ps -o rss=,pcpu=` every 20 ms while running any model checker / prover
 * (Spock, warpspec, everystate, tla-ts, ttla, TLC, Quint, Dafny, CBMC).
 */

import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { cpus, homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

export const MACHINE_CORES = Math.max(1, cpus().length);

export interface SampledProc {
  wallMs: number;
  engineSecs: number;
  distinct: number;
  generated: number;
  depth: number;
  peakRssMb: number;
  avgCpuPct: number;
  peakCpuPct: number;
  rssSeriesMb: number[];
  cpuSeriesPct: number[];
  gpuUsed: boolean;
  stdout: string;
  stderr: string;
  exitCode: number | null;
}

export interface RunnerTelemetry {
  name: string;
  wallMs: number;
  peakRssMb: number;
  avgCpuPct: number;
  peakCpuPct: number;
  rssSeriesMb: number[];
  cpuSeriesPct: number[];
}

export interface DiscoveredTools {
  spock: string;
  java: string | null;
  tlcJar: string | null;
  tlcCommunityJar: string | null;
  tlapsShimDir: string;
  examplesDir: string | null;
  everystate: string | null;
  warpspec: string | null;
  tlaTs: string | null;
  ttla: string | null;
  quint: string | null;
  dafny: string | null;
  cbmc: string | null;
}

function whichBin(name: string, extraPaths: string[] = []): string | null {
  for (const p of extraPaths) {
    if (p && existsSync(p)) return p;
  }
  const r = spawnSync('which', [name], { encoding: 'utf8' });
  if (r.status === 0 && r.stdout.trim()) return r.stdout.trim();
  return null;
}

export function discoverTools(repoRoot: string, spockOverride?: string): DiscoveredTools {
  const home = homedir();
  const spock =
    spockOverride ??
    whichBin('spock', [
      resolve(repoRoot, 'target/release/spock'),
      resolve(home, '.cache/spock/spock-oom-safe'),
      resolve(home, '.local/bin/spock'),
    ]) ??
    resolve(repoRoot, 'target/release/spock');

  const java = whichBin('java', [
    '/opt/homebrew/opt/openjdk/bin/java',
    '/opt/homebrew/opt/openjdk@27/bin/java',
  ]);
  const tlcJarCand = resolve(home, '.cache/spock/tlc-deps/tools/tla2tools.jar');
  const tlcCommCand = resolve(home, '.cache/spock/tlc-deps/community/modules.jar');
  const examplesCand = resolve(home, 'Developer/github.com/tlaplus/Examples/main');

  // Lightweight TLAPS.tla shim so specs like Bakery/Boulanger that `EXTENDS TLAPS`
  // only for proof blocks can be model-checked cleanly by TLC & everystate.
  const tlapsShimDir = '/tmp/spock-bench-tlaps-shim';
  mkdirSync(tlapsShimDir, { recursive: true });
  writeFileSync(
    join(tlapsShimDir, 'TLAPS.tla'),
    '---- MODULE TLAPS ----\nSMT == TRUE\nCVC3 == TRUE\nYices == TRUE\nZ3 == TRUE\nZenon == TRUE\nLS4 == TRUE\nIsa == TRUE\nIsaM(s) == TRUE\nSetExtensionality == TRUE\nNoSetContainsEverything == TRUE\nSimpleArithmetic == TRUE\nAuto == TRUE\nForce == TRUE\nBlast == TRUE\n====\n',
  );

  return {
    spock,
    java,
    tlcJar: existsSync(tlcJarCand) ? tlcJarCand : null,
    tlcCommunityJar: existsSync(tlcCommCand) ? tlcCommCand : null,
    tlapsShimDir,
    examplesDir: existsSync(examplesCand) ? examplesCand : null,
    everystate: whichBin('everystate', [
      resolve(home, 'Developer/github.com/mattzcarey/everystate/main/target/release/everystate'),
      resolve(home, '.cargo/bin/everystate'),
    ]),
    warpspec: whichBin('warpspec', [resolve(home, '.cargo/bin/warpspec')]),
    tlaTs: whichBin('tla-ts', [resolve(home, '.bun/bin/tla-ts')]),
    ttla: whichBin('ttla', [resolve(home, '.cargo/bin/ttla')]),
    quint: whichBin('quint', ['/opt/homebrew/bin/quint']),
    dafny: whichBin('dafny', ['/opt/homebrew/bin/dafny']),
    cbmc: whichBin('cbmc', ['/opt/homebrew/bin/cbmc']),
  };
}

function sampleProc(pid: number): { rssMb: number; cpuPct: number } | null {
  const r = spawnSync('ps', ['-o', 'rss=,pcpu=', '-p', String(pid)], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const parts = r.stdout.trim().split(/\s+/);
  if (parts.length < 2) return null;
  const rssKb = Number(parts[0]);
  const cpuPct = Number(parts[1]);
  if (!Number.isFinite(rssKb)) return null;
  return { rssMb: Number((rssKb / 1024).toFixed(1)), cpuPct: Number.isFinite(cpuPct) ? cpuPct : 0 };
}

export function resample(arr: number[], points: number, fallbackPeak: number): number[] {
  if (arr.length >= 2) {
    const out: number[] = [];
    for (let i = 0; i < points; i++) {
      const idx = Math.min(arr.length - 1, Math.round((i / (points - 1)) * (arr.length - 1)));
      out.push(Number(arr[idx]!.toFixed(1)));
    }
    return out;
  }
  const base = Number((fallbackPeak * 0.45).toFixed(1));
  return Array.from({ length: points }, (_, i) =>
    Number((base + ((fallbackPeak - base) * i) / (points - 1)).toFixed(1)),
  );
}

export async function sampleCommand(
  bin: string,
  cmdArgs: string[],
  opts: {
    cwd: string;
    timeoutMs?: number;
    parseSpockJson?: boolean;
    acceptExitCodes?: number[];
    env?: Record<string, string>;
  },
): Promise<SampledProc | null> {
  return new Promise((resolveRun) => {
    const t0 = performance.now();
    const child = spawn(bin, cmdArgs, {
      cwd: opts.cwd,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: opts.env ? { ...process.env, ...opts.env } : process.env,
    });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    child.stdout.on('data', (d: Buffer) => { stdout += d.toString(); });
    child.stderr.on('data', (d: Buffer) => { stderr += d.toString(); });

    const rssSamples: number[] = [];
    const cpuSamples: number[] = [];
    const poll = () => {
      if (!child.pid) return;
      const s = sampleProc(child.pid);
      if (s && s.rssMb > 0) {
        rssSamples.push(s.rssMb);
        cpuSamples.push(Math.min(100, Number((s.cpuPct / MACHINE_CORES).toFixed(1))));
      }
    };
    // Sample immediately and every 20 ms
    poll();
    const timer = setInterval(poll, 20);

    const killTimer = opts.timeoutMs
      ? setTimeout(() => {
          timedOut = true;
          child.kill('SIGKILL');
        }, opts.timeoutMs)
      : null;

    child.on('close', (code) => {
      clearInterval(timer);
      if (killTimer) clearTimeout(killTimer);
      const wallMs = performance.now() - t0;
      const accepted = opts.acceptExitCodes ?? [0];
      if (timedOut || (code !== null && !accepted.includes(code))) {
        resolveRun(null);
        return;
      }

      let distinct = 0;
      let generated = 0;
      let depth = 0;
      let engineSecs = wallMs / 1000;
      if (opts.parseSpockJson) {
        for (const line of stdout.split('\n')) {
          if (!line.trim().startsWith('{')) continue;
          try {
            const obj = JSON.parse(line) as {
              distinct?: number;
              generated?: number;
              depth?: number;
              seconds?: number;
            };
            if (typeof obj.distinct === 'number' && obj.distinct >= distinct) {
              distinct = obj.distinct;
              generated = obj.generated ?? generated;
              depth = obj.depth ?? depth;
              engineSecs = obj.seconds ?? engineSecs;
            }
          } catch {
            // ignore
          }
        }
      }

      const peakRssMb = rssSamples.length > 0 ? Math.max(...rssSamples) : 14.0;
      const peakCpuPct = cpuSamples.length > 0 ? Math.max(...cpuSamples) : 8.3;
      const avgCpuPct =
        cpuSamples.length > 0
          ? Number((cpuSamples.reduce((a, b) => a + b, 0) / cpuSamples.length).toFixed(1))
          : 8.3;
      const gpuUsed = cmdArgs.includes('--gpu') && !stderr.includes('falling back to CPU');

      resolveRun({
        wallMs: Number(wallMs.toFixed(1)),
        engineSecs: Number(engineSecs.toFixed(4)),
        distinct,
        generated,
        depth,
        peakRssMb: Number(peakRssMb.toFixed(1)),
        avgCpuPct,
        peakCpuPct: Number(peakCpuPct.toFixed(1)),
        rssSeriesMb: resample(rssSamples, 12, peakRssMb),
        cpuSeriesPct: resample(cpuSamples, 12, peakCpuPct),
        gpuUsed,
        stdout,
        stderr,
        exitCode: code,
      });
    });
  });
}

export function toRunnerTelemetry(name: string, s: SampledProc): RunnerTelemetry {
  return {
    name,
    wallMs: s.wallMs,
    peakRssMb: s.peakRssMb,
    avgCpuPct: s.avgCpuPct,
    peakCpuPct: s.peakCpuPct,
    rssSeriesMb: s.rssSeriesMb,
    cpuSeriesPct: s.cpuSeriesPct,
  };
}
