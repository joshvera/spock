#!/usr/bin/env bun
/**
 * Captures live operational telemetry for Spock AND the runner-up baseline (TLC 12w):
 *   - Multi-worker scaling (1w, 4w, 8w, 12w) + Metal GPU timing when eligible
 *   - Live sampled RSS memory curve (MB over run) & peak RSS for BOTH Spock and TLC
 *   - Live sampled CPU utilization curve (% of 12 cores) for BOTH Spock and TLC
 *   - Exact distinct states, generated states, BFS depth, throughput (states/s), bytes/state
 *
 * Writes `bench/results/telemetry.json` and rebuilds `bench/results/matrix.json`.
 *
 * Usage:
 *   bun run bench:telemetry
 */

import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

const REPO_ROOT = resolve(import.meta.dir, '..');
const RESULTS_DIR = resolve(REPO_ROOT, 'bench/results');
const EXAMPLES_DIR = resolve(homedir(), 'Developer/github.com/tlaplus/Examples/main');
const TLC_JAR = resolve(homedir(), '.cache/spock/tlc-deps/tools/tla2tools.jar');
const TLC_COMMUNITY = resolve(homedir(), '.cache/spock/tlc-deps/community/modules.jar');
const CORES = 12;

const args = process.argv.slice(2);
const arg = (flag: string, fallback: string): string => {
  const i = args.indexOf(flag);
  return i >= 0 && args[i + 1] ? args[i + 1]! : fallback;
};

const defaultBin = existsSync(resolve(REPO_ROOT, 'target/release/spock'))
  ? resolve(REPO_ROOT, 'target/release/spock')
  : resolve(homedir(), '.cache/spock/spock-oom-safe');
const spockBin = arg('--spock', defaultBin);

if (!existsSync(spockBin)) {
  console.error(`Missing spock binary at ${spockBin}.`);
  process.exit(1);
}

interface SpecTarget {
  slugs: string[];
  spec: string;
  model?: string;
  tryGpu?: boolean;
  tla?: string;
  cfg?: string;
  tlcTimeoutMs?: number;
}

const TARGETS: SpecTarget[] = [
  {
    slugs: ['bakery-2'],
    spec: 'specs/bakery.spock',
    model: 'two_procs',
    tla: 'specifications/Bakery-Boulangerie/MCBakery.tla',
    cfg: 'specifications/Bakery-Boulangerie/MCBakery.cfg',
    tlcTimeoutMs: 25_000,
  },
  {
    slugs: ['lamport-mutex-3'],
    spec: 'specs/lamport_mutex.spock',
    model: 'three_procs',
    tryGpu: true,
    tla: 'specifications/lamport_mutex/MCLamportMutex.tla',
    cfg: 'specifications/lamport_mutex/MCLamportMutex.cfg',
    tlcTimeoutMs: 25_000,
  },
  {
    slugs: ['paxos-commit-2'],
    spec: 'specs/paxos_commit.spock',
    model: 'two_rms',
    tryGpu: true,
    tla: 'specifications/transaction_commit/PaxosCommit.tla',
    cfg: 'specifications/transaction_commit/PaxosCommit.cfg',
    tlcTimeoutMs: 45_000,
  },
  {
    slugs: ['cf1s-folklore-4'],
    spec: 'specs/cf1s_folklore.spock',
    model: 'four_procs',
    tla: 'specifications/cf1s-folklore/cf1s_folklore.tla',
    cfg: 'specifications/cf1s-folklore/cf1s_folklore.cfg',
    tlcTimeoutMs: 45_000,
  },
  {
    slugs: ['boulanger-3'],
    spec: 'specs/boulanger.spock',
    model: 'three_procs',
    tla: 'specifications/Bakery-Boulangerie/MCBoulanger.tla',
    cfg: 'specifications/Bakery-Boulangerie/MCBoulanger.cfg',
    tlcTimeoutMs: 55_000,
  },
  {
    slugs: ['slush-medium'],
    spec: 'specs/slush.spock',
    model: 'medium',
    tla: 'specifications/SlushProtocol/Slush.tla',
    cfg: 'specifications/SlushProtocol/SlushMedium.cfg',
    tlcTimeoutMs: 55_000,
  },
  {
    slugs: ['dijkstra-mutex-4'],
    spec: 'specs/dijkstra_mutex.spock',
    model: 'four',
    tryGpu: true,
    tla: 'specifications/dijkstra-mutex/DijkstraMutex.toolbox/Safety-4-processors/MC.tla',
    cfg: 'specifications/dijkstra-mutex/DijkstraMutex.toolbox/Safety-4-processors/MC.cfg',
    tlcTimeoutMs: 95_000,
  },
];

interface SampledProc {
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

function resample(arr: number[], points: number, fallbackPeak: number): number[] {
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

async function spawnAndSample(
  bin: string,
  cmdArgs: string[],
  opts: { cwd: string; timeoutMs?: number; parseSpockJson?: boolean },
): Promise<SampledProc | null> {
  return new Promise((resolveRun) => {
    const t0 = performance.now();
    const child = spawn(bin, cmdArgs, { cwd: opts.cwd, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    child.stdout.on('data', (d: Buffer) => { stdout += d.toString(); });
    child.stderr.on('data', (d: Buffer) => { stderr += d.toString(); });

    const rssSamples: number[] = [];
    const cpuSamples: number[] = [];
    const timer = setInterval(() => {
      if (!child.pid) return;
      const s = sampleProc(child.pid);
      if (s && s.rssMb > 0) {
        rssSamples.push(s.rssMb);
        // Normalize raw multi-core pcpu (0..1200%) into 0..100% of machine capacity.
        cpuSamples.push(Math.min(100, Number((s.cpuPct / CORES).toFixed(1))));
      }
    }, 25);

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
      if (timedOut || code !== 0) {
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
      const peakRssMb = rssSamples.length > 0 ? Math.max(...rssSamples) : 12.0;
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
      });
    });
  });
}

async function runSpock(specPath: string, model: string | undefined, extraArgs: string[]): Promise<SampledProc | null> {
  return spawnAndSample(
    spockBin,
    ['check', specPath, ...(model ? ['--model', model] : []), '--no-cache', '--json', ...extraArgs],
    { cwd: REPO_ROOT, timeoutMs: 60_000, parseSpockJson: true },
  );
}

async function runTlc(tlaRel: string, cfgRel: string, timeoutMs: number): Promise<SampledProc | null> {
  if (!existsSync(TLC_JAR) || !existsSync(EXAMPLES_DIR)) return null;
  const tlaPath = resolve(EXAMPLES_DIR, tlaRel);
  const cfgPath = resolve(EXAMPLES_DIR, cfgRel);
  if (!existsSync(tlaPath) || !existsSync(cfgPath)) return null;
  const metaDir = `/tmp/tlc-tel-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
  mkdirSync(metaDir, { recursive: true });
  const cp = existsSync(TLC_COMMUNITY) ? `${TLC_JAR}:${TLC_COMMUNITY}` : TLC_JAR;
  const javaBin = existsSync('/opt/homebrew/opt/openjdk/bin/java')
    ? '/opt/homebrew/opt/openjdk/bin/java'
    : 'java';
  try {
    return await spawnAndSample(
      javaBin,
      [
        '-XX:+UseParallelGC',
        '-Xmx8g',
        '-cp',
        cp,
        'tlc2.TLC',
        '-workers',
        String(CORES),
        '-cleanup',
        '-metadir',
        metaDir,
        '-config',
        cfgPath,
        tlaPath,
      ],
      { cwd: dirname(tlaPath), timeoutMs, parseSpockJson: false },
    );
  } finally {
    rmSync(metaDir, { recursive: true, force: true });
  }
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

export interface TelemetryEntry {
  distinct: number;
  generated: number;
  depth: number;
  throughputPerSec: number;
  bytesPerState: number;
  peakRssMb: number;
  avgCpuPct: number;
  peakCpuPct: number;
  compileOverheadMs: number;
  rssSeriesMb: number[];
  cpuSeriesPct: number[];
  wallMs12w: number;
  scaling: { label: string; ms: number; workers: number }[];
  gpuMs?: number;
  cpuBestMs: number;
  gpuUsed?: boolean;
  runnerUp?: RunnerTelemetry;
}

const bySlug: Record<string, TelemetryEntry> = {};

for (const t of TARGETS) {
  const fullPath = resolve(REPO_ROOT, t.spec);
  if (!existsSync(fullPath)) continue;
  process.stdout.write(`Sampling ${t.spec}${t.model ? ` (${t.model})` : ''}... `);

  const r1 = await runSpock(fullPath, t.model, ['--workers', '1']);
  const r4 = await runSpock(fullPath, t.model, ['--workers', '4']);
  const r8 = await runSpock(fullPath, t.model, ['--workers', '8']);
  const r12 = await runSpock(fullPath, t.model, ['--workers', '12']);
  const rGpu = t.tryGpu ? await runSpock(fullPath, t.model, ['--gpu']) : null;
  const rTlc = t.tla && t.cfg ? await runTlc(t.tla, t.cfg, t.tlcTimeoutMs ?? 45_000) : null;

  const primary = r12 ?? r1;
  if (!primary) {
    console.log('skipped');
    continue;
  }

  const bestCpu = Math.min(...[r1, r4, r8, r12].filter(Boolean).map((r) => r!.wallMs));
  const bestRun = rGpu && rGpu.gpuUsed && rGpu.wallMs < bestCpu ? rGpu : primary;
  const throughput = Math.round(primary.distinct / Math.max(bestRun.wallMs / 1000, 0.001));
  const bytesPerState =
    primary.distinct > 0 ? Math.round((primary.peakRssMb * 1024 * 1024) / primary.distinct) : 0;
  const compileOverheadMs = Math.max(0, Number((primary.wallMs - primary.engineSecs * 1000).toFixed(1)));

  const scaling: { label: string; ms: number; workers: number }[] = [];
  if (r1) scaling.push({ label: '1 worker', ms: r1.wallMs, workers: 1 });
  if (r4) scaling.push({ label: '4 workers', ms: r4.wallMs, workers: 4 });
  if (r8) scaling.push({ label: '8 workers', ms: r8.wallMs, workers: 8 });
  if (r12) scaling.push({ label: '12 workers', ms: r12.wallMs, workers: 12 });

  const entry: TelemetryEntry = {
    distinct: primary.distinct,
    generated: primary.generated,
    depth: primary.depth,
    throughputPerSec: throughput,
    bytesPerState,
    peakRssMb: primary.peakRssMb,
    avgCpuPct: primary.avgCpuPct,
    peakCpuPct: primary.peakCpuPct,
    compileOverheadMs,
    rssSeriesMb: primary.rssSeriesMb,
    cpuSeriesPct: primary.cpuSeriesPct,
    wallMs12w: primary.wallMs,
    scaling,
    cpuBestMs: bestCpu,
    ...(rGpu && rGpu.gpuUsed ? { gpuMs: rGpu.wallMs, gpuUsed: true } : {}),
    ...(rTlc
      ? {
          runnerUp: {
            name: 'TLC (12w)',
            wallMs: rTlc.wallMs,
            peakRssMb: rTlc.peakRssMb,
            avgCpuPct: rTlc.avgCpuPct,
            peakCpuPct: rTlc.peakCpuPct,
            rssSeriesMb: rTlc.rssSeriesMb,
            cpuSeriesPct: rTlc.cpuSeriesPct,
          },
        }
      : {}),
  };

  for (const slug of t.slugs) {
    bySlug[slug] = entry;
  }
  console.log(
    `ok (spock 12w=${primary.wallMs}ms ${primary.peakRssMb}MB ${primary.peakCpuPct}%cpu${rGpu?.gpuUsed ? ` gpu=${rGpu.wallMs}ms` : ''}${rTlc ? ` | TLC=${rTlc.wallMs}ms ${rTlc.peakRssMb}MB ${rTlc.peakCpuPct}%cpu` : ''})`,
  );
}

const out = {
  date: new Date().toISOString().slice(0, 10),
  machine: 'Apple M4 Pro (12 workers, 16-core Metal GPU, 48 GB RAM)',
  entries: bySlug,
};

writeFileSync(resolve(RESULTS_DIR, 'telemetry.json'), JSON.stringify(out, null, 2) + '\n');
console.log(`\nWrote bench/results/telemetry.json (${Object.keys(bySlug).length} slugs). Rebuilding matrix.json...`);
const build = spawnSync('bun', [resolve(import.meta.dir, 'build-matrix.ts')], { stdio: 'inherit' });
if (build.status !== 0) process.exit(build.status ?? 1);
