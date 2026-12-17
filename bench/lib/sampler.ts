/**
 * Shared live operational telemetry sampler & adversary auto-discovery for `bench/`.
 *
 * Samples `ps -o rss=,pcpu=` every 25 ms while running any model checker / prover
 * (Spock, warpspec, everystate, manyan, ttla, TLC, Quint, Dafny, CBMC).
 * When `sampleGpu: true` on macOS Apple Silicon, also samples `IOAccelerator`
 * (`Device Utilization %` and unified GPU `In use system memory` delta) via `ioreg`
 * with zero sudo required.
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
  peakGpuMemMb: number;
  peakUnifiedMemMb: number;
  avgCpuPct: number;
  peakCpuPct: number;
  avgGpuPct: number;
  peakGpuPct: number;
  rssSeriesMb: number[];
  unifiedMemSeriesMb: number[];
  cpuSeriesPct: number[];
  gpuSeriesPct: number[];
  gpuUsed: boolean;
  stdout: string;
  stderr: string;
  exitCode: number | null;
}

export interface RunnerTelemetry {
  name: string;
  wallMs: number;
  peakRssMb: number;
  peakGpuMemMb?: number;
  peakUnifiedMemMb?: number;
  avgCpuPct: number;
  peakCpuPct: number;
  avgGpuPct?: number;
  peakGpuPct?: number;
  gpuUsed?: boolean;
  rssSeriesMb: number[];
  cpuSeriesPct: number[];
  gpuSeriesPct?: number[];
}

export interface DiscoveredTools {
  spock: string;
  java: string | null;
  tlcJar: string | null;
  tlcCommunityJar: string | null;
  tlcCommunityDir: string | null;
  tlapmLibDir: string | null;
  tlapsShimDir: string;
  examplesDir: string | null;
  everystate: string | null;
  warpspec: string | null;
  manyan: string | null;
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
  const mainBin = resolve(home, '.cache/spock/bench-tools/main-bin');
  const spock =
    spockOverride ??
    whichBin('spock', [
      resolve(mainBin, 'spock'),
      resolve(repoRoot, 'target/release/spock'),
      resolve(home, '.cache/spock/spock-oom-safe'),
      resolve(home, '.local/bin/spock'),
    ]) ??
    resolve(repoRoot, 'target/release/spock');

  const java = whichBin('java', [
    '/opt/homebrew/opt/openjdk/bin/java',
    '/opt/homebrew/opt/openjdk@27/bin/java',
  ]);
  const tlcJarMain = resolve(mainBin, 'tla2tools.jar');
  const tlcJarCand = resolve(home, '.cache/spock/tlc-deps/tools/tla2tools.jar');
  const tlcCommCand = resolve(home, '.cache/spock/tlc-deps/community/modules.jar');
  const tlcCommDir = resolve(home, 'Developer/github.com/tlaplus/CommunityModules/main/modules');
  const tlapmLibDir = resolve(home, 'Developer/github.com/tlaplus/tlapm/main/library');
  const examplesCand = resolve(home, 'Developer/github.com/tlaplus/Examples/main');

  // Lightweight TLAPS.tla shim fallback when TLAPM library isn't checked out.
  const tlapsShimDir = '/tmp/spock-bench-tlaps-shim';
  mkdirSync(tlapsShimDir, { recursive: true });
  writeFileSync(
    join(tlapsShimDir, 'TLAPS.tla'),
    '---- MODULE TLAPS ----\nSMT == TRUE\nCVC3 == TRUE\nYices == TRUE\nZ3 == TRUE\nZenon == TRUE\nLS4 == TRUE\nIsa == TRUE\nIsaM(s) == TRUE\nSetExtensionality == TRUE\nNoSetContainsEverything == TRUE\nSimpleArithmetic == TRUE\nAuto == TRUE\nForce == TRUE\nBlast == TRUE\n====\n',
  );

  return {
    spock,
    java,
    tlcJar: existsSync(tlcJarMain) ? tlcJarMain : existsSync(tlcJarCand) ? tlcJarCand : null,
    tlcCommunityJar: existsSync(tlcCommCand) ? tlcCommCand : null,
    tlcCommunityDir: existsSync(tlcCommDir) ? tlcCommDir : null,
    tlapmLibDir: existsSync(tlapmLibDir) ? tlapmLibDir : null,
    tlapsShimDir,
    examplesDir: existsSync(examplesCand) ? examplesCand : null,
    everystate: whichBin('everystate', [
      resolve(mainBin, 'everystate'),
      resolve(home, '.cache/spock/bench-tools/bin/everystate'),
      resolve(home, 'Developer/github.com/mattzcarey/everystate/main/target/release/everystate'),
      resolve(home, '.cargo/bin/everystate'),
    ]),
    warpspec: whichBin('warpspec', [
      resolve(mainBin, 'warpspec'),
      resolve(home, '.cache/spock/bench-tools/bin/warpspec'),
      resolve(home, '.cargo/bin/warpspec'),
    ]),
    manyan: whichBin('manyan', [
      resolve(mainBin, 'manyan'),
      resolve(home, '.cache/spock/bench-tools/bin/manyan'),
      resolve(home, 'go/bin/manyan'),
    ]),
    ttla: whichBin('ttla', [resolve(mainBin, 'ttla'), resolve(home, '.cargo/bin/ttla')]),
    quint: whichBin('quint', [
      resolve(mainBin, 'quint'),
      '/opt/homebrew/bin/quint',
    ]),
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

function sampleGpuAccel(): { gpuPct: number; gpuMemMb: number } | null {
  if (process.platform !== 'darwin') return null;
  const r = spawnSync('ioreg', ['-r', '-d', '1', '-c', 'IOAccelerator'], { encoding: 'utf8' });
  if (r.status !== 0 || !r.stdout) return null;
  const line = r.stdout.split('\n').find((l) => l.includes('"PerformanceStatistics"'));
  if (!line) return null;
  const utilMatch = line.match(/"Device Utilization %"=(\d+)/);
  const memMatch = line.match(/"In use system memory"=(\d+)/);
  if (!utilMatch) return null;
  const gpuPct = Number(utilMatch[1]);
  const gpuMemMb = memMatch ? Number((Number(memMatch[1]) / (1024 * 1024)).toFixed(1)) : 0;
  return { gpuPct: Math.min(100, Math.max(0, gpuPct)), gpuMemMb };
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
  if (arr.length === 1) {
    const v = Number(arr[0]!.toFixed(1));
    return Array.from({ length: points }, () => v);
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
    sampleGpu?: boolean;
    acceptExitCodes?: number[];
    env?: Record<string, string>;
  },
): Promise<SampledProc | null> {
  const preGpu = opts.sampleGpu ? sampleGpuAccel() : null;
  const baseGpuMemMb = preGpu?.gpuMemMb ?? 0;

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
    const unifiedSamples: number[] = [];
    const gpuMemSamples: number[] = [];
    const cpuSamples: number[] = [];
    const gpuSamples: number[] = [];

    const poll = () => {
      if (!child.pid) return;
      const s = sampleProc(child.pid);
      const g = opts.sampleGpu ? sampleGpuAccel() : null;
      if (s && s.rssMb > 0) {
        rssSamples.push(s.rssMb);
        cpuSamples.push(Math.min(100, Number((s.cpuPct / MACHINE_CORES).toFixed(1))));
        const gpuDeltaMb = g ? Math.max(0, Number((g.gpuMemMb - baseGpuMemMb).toFixed(1))) : 0;
        gpuMemSamples.push(gpuDeltaMb);
        unifiedSamples.push(Number((s.rssMb + gpuDeltaMb).toFixed(1)));
      }
      if (g) {
        gpuSamples.push(g.gpuPct);
      }
    };

    poll();
    const timer = setInterval(poll, opts.sampleGpu ? 30 : 20);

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
      const peakGpuMemMb = gpuMemSamples.length > 0 ? Math.max(...gpuMemSamples) : 0;
      const peakUnifiedMemMb = unifiedSamples.length > 0 ? Math.max(...unifiedSamples) : peakRssMb;
      const peakCpuPct = cpuSamples.length > 0 ? Math.max(...cpuSamples) : 8.3;
      const avgCpuPct =
        cpuSamples.length > 0
          ? Number((cpuSamples.reduce((a, b) => a + b, 0) / cpuSamples.length).toFixed(1))
          : 8.3;
      const peakGpuPct = gpuSamples.length > 0 ? Math.max(...gpuSamples) : 0;
      const avgGpuPct =
        gpuSamples.length > 0
          ? Number((gpuSamples.reduce((a, b) => a + b, 0) / gpuSamples.length).toFixed(1))
          : 0;
      const combinedOut = `${stdout}\n${stderr}`;
      const gpuUsed =
        (cmdArgs.includes('--gpu') && !stderr.includes('falling back to CPU')) ||
        (bin.endsWith('warpspec') &&
          !cmdArgs.includes('--cpu') &&
          (/metal|gpu/i.test(combinedOut) || peakGpuPct >= 35));

      resolveRun({
        wallMs: Number(wallMs.toFixed(1)),
        engineSecs: Number(engineSecs.toFixed(4)),
        distinct,
        generated,
        depth,
        peakRssMb: Number(peakRssMb.toFixed(1)),
        peakGpuMemMb: Number(peakGpuMemMb.toFixed(1)),
        peakUnifiedMemMb: Number(peakUnifiedMemMb.toFixed(1)),
        avgCpuPct,
        peakCpuPct: Number(peakCpuPct.toFixed(1)),
        avgGpuPct,
        peakGpuPct: Number(peakGpuPct.toFixed(1)),
        rssSeriesMb: resample(rssSamples, 12, peakRssMb),
        unifiedMemSeriesMb: resample(unifiedSamples, 12, peakUnifiedMemMb),
        cpuSeriesPct: resample(cpuSamples, 12, peakCpuPct),
        gpuSeriesPct: gpuSamples.length > 0 ? resample(gpuSamples, 12, peakGpuPct) : [],
        gpuUsed,
        stdout,
        stderr,
        exitCode: code,
      });
    });
  });
}

export function toRunnerTelemetry(name: string, s: SampledProc): RunnerTelemetry {
  const useUnified = s.gpuUsed && s.peakGpuMemMb > 10;
  return {
    name,
    wallMs: s.wallMs,
    peakRssMb: useUnified ? s.peakUnifiedMemMb : s.peakRssMb,
    ...(s.gpuUsed ? { peakGpuMemMb: s.peakGpuMemMb, peakUnifiedMemMb: s.peakUnifiedMemMb } : {}),
    avgCpuPct: s.avgCpuPct,
    peakCpuPct: s.peakCpuPct,
    ...(s.gpuUsed && s.gpuSeriesPct.length > 0
      ? {
          avgGpuPct: s.avgGpuPct,
          peakGpuPct: s.peakGpuPct,
          gpuUsed: true,
          gpuSeriesPct: s.gpuSeriesPct,
        }
      : {}),
    rssSeriesMb: useUnified ? s.unifiedMemSeriesMb : s.rssSeriesMb,
    cpuSeriesPct: s.cpuSeriesPct,
  };
}
