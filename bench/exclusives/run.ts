#!/usr/bin/env bun
/**
 * Spock-Exclusive Capabilities Benchmark Suite Runner.
 *
 * Runs all 9 Spock-exclusive capability benchmarks with `spock check --json`
 * (plus `spock prove --json` and `spock check --symbolic --json` where applicable),
 * verifies every verdict, measures median wall-clock milliseconds & distinct states,
 * and empirically runs TLC on paired `.tla`/`.cfg` specs for `-+->`, `\EE`, and `\AA`
 * to capture TLC's exact rejection messages.
 *
 * Usage:
 *   bun bench/exclusives/run.ts --spock ./target/release/spock --out bench/results/exclusives.json
 */

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { arch, cpus, homedir, platform, release, tmpdir, totalmem } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { parseArgs } from 'node:util';

type SupportStatus = 'supported' | 'unsupported' | 'rejected' | 'no_syntax';

export interface ToolSupport {
  readonly supported: boolean;
  readonly status: SupportStatus;
  readonly note: string;
}

export interface CompetitorMatrix {
  readonly spock: ToolSupport;
  readonly tlc: ToolSupport;
  readonly apalache: ToolSupport;
  readonly quint: ToolSupport;
  readonly warpspec: ToolSupport;
  readonly everystate: ToolSupport;
}

export interface CheckMetrics {
  readonly verdict: 'ok';
  readonly passed: boolean;
  readonly distinct: number;
  readonly generated: number;
  readonly depth: number;
  readonly unchecked: readonly string[];
  readonly medianMs: number;
  readonly minMs: number;
  readonly maxMs: number;
  readonly samplesMs: readonly number[];
}

export interface ProveMetrics {
  readonly verdict: 'proved';
  readonly obligations: number;
  readonly proved: number;
  readonly failed: number;
  readonly unknown: number;
  readonly unchecked: readonly string[];
  readonly medianMs: number;
  readonly minMs: number;
  readonly maxMs: number;
  readonly samplesMs: readonly number[];
}

export interface SymbolicMetrics {
  readonly verdict: 'ok';
  readonly depthChecked: number;
  readonly unchecked: readonly string[];
  readonly medianMs: number;
  readonly minMs: number;
  readonly maxMs: number;
  readonly samplesMs: readonly number[];
}

export interface TlcEmpiricalResult {
  readonly tested: boolean;
  readonly status: 'rejected' | 'skipped';
  readonly tlaPath: string;
  readonly cfgPath: string;
  readonly tlcVersion?: string;
  readonly exitCode?: number | null;
  readonly error?: string;
  readonly wallMs?: number;
  readonly reason?: string;
}

export interface BenchmarkEntry {
  readonly id: string;
  readonly title: string;
  readonly category: string;
  readonly operator: string;
  readonly rfd: string;
  readonly description: string;
  readonly specPath: string;
  readonly model: string;
  readonly check: CheckMetrics;
  readonly prove?: ProveMetrics;
  readonly symbolic?: SymbolicMetrics;
  readonly tlcEmpirical?: TlcEmpiricalResult;
  readonly support: CompetitorMatrix;
}

export interface ExclusivesReport {
  readonly schemaVersion: 1;
  readonly generatedAt: string;
  readonly spockVersion: string;
  readonly spockBin: string;
  readonly tlcVersion: string | null;
  readonly repeats: number;
  readonly machine: {
    readonly os: string;
    readonly release: string;
    readonly arch: string;
    readonly cpu: string;
    readonly cpus: number;
    readonly ramBytes: number;
  };
  readonly benchmarks: readonly BenchmarkEntry[];
}

interface BenchmarkDef {
  readonly id: string;
  readonly title: string;
  readonly category: string;
  readonly operator: string;
  readonly rfd: string;
  readonly description: string;
  readonly specFile: string;
  readonly model: string;
  readonly runProve?: boolean;
  readonly symbolicDepth?: number;
  readonly tlaModule?: string;
  readonly support: CompetitorMatrix;
}

const BENCHMARKS: readonly BenchmarkDef[] = [
  {
    id: 'guarantees_safety',
    title: 'Assume-Guarantee Safety Handshake (-+->)',
    category: 'assume-guarantee',
    operator: 'guarantees(E, M) / -+->',
    rfd: 'RFD0027',
    description:
      'Abadi-Lamport circular mutual assume-guarantee on a credit-based request/response flow-control handshake; verified via both explicit-state check and inductive SMT prove.',
    specFile: 'guarantees_safety.spock',
    model: 'handshake_ag',
    runProve: true,
    tlaModule: 'GuaranteesSafety',
    support: {
      spock: { supported: true, status: 'supported', note: 'Explicit-state check + inductive SMT prove (RFD0027)' },
      tlc: { supported: false, status: 'rejected', note: 'Valid TLA+ syntax (-+->), empirically rejected by TLC' },
      apalache: { supported: false, status: 'unsupported', note: 'Does not support -+-> temporal assume-guarantee' },
      quint: { supported: false, status: 'no_syntax', note: 'No -+-> assume-guarantee temporal operator' },
      warpspec: { supported: false, status: 'unsupported', note: 'Safety/invariants only; no -+-> operator' },
      everystate: { supported: false, status: 'unsupported', note: 'Does not support -+-> assume-guarantee' },
    },
  },
  {
    id: 'guarantees_ltl',
    title: 'General LTL Assume-Guarantee (-+-> with ~> / <>)',
    category: 'assume-guarantee',
    operator: 'guarantees(F, G) with leads_to & eventually',
    rfd: 'RFD0027',
    description:
      'General LTL assume-guarantee over a multi-stage reliable RPC pipeline with retries, checked via safety-closure NFA->DFA powerset construction alongside F ==> G.',
    specFile: 'guarantees_ltl.spock',
    model: 'rpc_pipeline_ltl_ag',
    tlaModule: 'GuaranteesLtl',
    support: {
      spock: { supported: true, status: 'supported', note: 'Safety-closure NFA->DFA + full LTL contract (RFD0027)' },
      tlc: { supported: false, status: 'rejected', note: 'Valid TLA+ syntax (-+->), empirically rejected by TLC' },
      apalache: { supported: false, status: 'unsupported', note: 'No -+-> or general LTL liveness model checking' },
      quint: { supported: false, status: 'no_syntax', note: 'No -+-> or general LTL assume-guarantee' },
      warpspec: { supported: false, status: 'unsupported', note: 'No -+-> or LTL liveness checking' },
      everystate: { supported: false, status: 'unsupported', note: 'Does not support -+-> assume-guarantee' },
    },
  },
  {
    id: 'exists_var_prophecy',
    title: 'Prophecy-Variable Refinement (\\EE)',
    category: 'temporal-quantifiers',
    operator: 'exists_var / refines ... hiding / \\EE',
    rfd: 'RFD0027',
    description:
      'Multi-round consensus ballot commit refining an abstract prophecy spec via Lamport \\EE; verified by Phase 1 belief-set + Konig Lemma (check) and bounded SMT belief-set (--symbolic).',
    specFile: 'exists_var_prophecy.spock',
    model: 'ballot_prophecy',
    symbolicDepth: 6,
    tlaModule: 'ExistsVarProphecy',
    support: {
      spock: { supported: true, status: 'supported', note: 'Phase 1 belief-set + Konig Lemma (check) & bounded SMT (--symbolic)' },
      tlc: { supported: false, status: 'rejected', note: 'Valid TLA+ syntax (\\EE), empirically rejected by TLC' },
      apalache: { supported: false, status: 'unsupported', note: 'Does not support temporal existential quantification (\\EE)' },
      quint: { supported: false, status: 'no_syntax', note: 'No temporal \\EE / prophecy-variable hiding operator' },
      warpspec: { supported: false, status: 'unsupported', note: 'Does not support \\EE temporal hiding' },
      everystate: { supported: false, status: 'unsupported', note: 'Does not support \\EE temporal hiding' },
    },
  },
  {
    id: 'exists_var_hiding_liveness',
    title: 'Fair Hiding Refinement & \\EE Recurrence',
    category: 'temporal-quantifiers',
    operator: 'refines ... hiding (abstract WF) + exists_var []<>',
    rfd: 'RFD0027',
    description:
      'Fair ticket service refining an abstract fair specification with hidden slot and non-weak \\EE recurrence; verified by Phase 2 NBA projection + Miyano-Hayashi & KV rank complementation.',
    specFile: 'exists_var_hiding_liveness.spock',
    model: 'fair_hiding_refinement',
    tlaModule: 'ExistsVarHidingLiveness',
    support: {
      spock: { supported: true, status: 'supported', note: 'Phase 2 NBA projection + Miyano-Hayashi / KV rank complementation' },
      tlc: { supported: false, status: 'rejected', note: 'Valid TLA+ syntax (\\EE + WF), empirically rejected by TLC' },
      apalache: { supported: false, status: 'unsupported', note: 'No \\EE temporal hiding or Buchi complementation' },
      quint: { supported: false, status: 'no_syntax', note: 'No \\EE temporal hiding or fair refinement checking' },
      warpspec: { supported: false, status: 'unsupported', note: 'No \\EE hiding or liveness checking' },
      everystate: { supported: false, status: 'unsupported', note: 'No \\EE hiding or NBA projection complementation' },
    },
  },
  {
    id: 'forall_var_liveness',
    title: 'Universal Hidden-Variable Liveness (\\AA)',
    category: 'temporal-quantifiers',
    operator: 'forall_var / \\AA',
    rfd: 'RFD0027',
    description:
      'Fair 4-node round-robin token arbiter verified under universal hidden-variable quantification (\\AA) via S x T product graph with adversarial hidden stutter transitions & fairness.',
    specFile: 'forall_var_liveness.spock',
    model: 'token_ring_forall_liveness',
    tlaModule: 'ForallVarLiveness',
    support: {
      spock: { supported: true, status: 'supported', note: 'S x T product graph with adversarial hidden stutters & fairness' },
      tlc: { supported: false, status: 'rejected', note: 'Valid TLA+ syntax (\\AA), empirically rejected by TLC' },
      apalache: { supported: false, status: 'unsupported', note: 'Does not support temporal universal quantification (\\AA)' },
      quint: { supported: false, status: 'no_syntax', note: 'No temporal \\AA quantifier' },
      warpspec: { supported: false, status: 'unsupported', note: 'Does not support \\AA or liveness checking' },
      everystate: { supported: false, status: 'unsupported', note: 'Does not support \\AA temporal quantification' },
    },
  },
  {
    id: 'actors_request_reply',
    title: 'First-Class Typed Actors & Bounded Mailboxes',
    category: 'actors',
    operator: 'actor / send / receive / mailbox Cap(3)',
    rfd: 'RFD0026',
    description:
      'Multi-hop Client -> Router -> Worker -> Client request/reply actor cluster with structural message typing, bounded FIFO mailboxes, safety invariants, deadlock freedom, and liveness.',
    specFile: 'actors_request_reply.spock',
    model: 'request_reply_actors',
    support: {
      spock: { supported: true, status: 'supported', note: 'Native typed actors, configurable mailboxes, safety + deadlock + liveness' },
      tlc: { supported: false, status: 'no_syntax', note: 'No first-class typed actors or built-in mailbox semantics' },
      apalache: { supported: false, status: 'no_syntax', note: 'No first-class typed actors or built-in mailbox semantics' },
      quint: { supported: false, status: 'no_syntax', note: 'No first-class typed actors or built-in mailbox semantics' },
      warpspec: { supported: false, status: 'no_syntax', note: 'No first-class typed actors or built-in mailbox semantics' },
      everystate: { supported: false, status: 'no_syntax', note: 'No first-class typed actors or built-in mailbox semantics' },
    },
  },
  {
    id: 'past_time_monitor',
    title: 'Past-Time LTL Protocol Monitor',
    category: 'past-ltl',
    operator: 'once / since / historically / weak_previously',
    rfd: 'RFD0012',
    description:
      'Distributed fencing-token lease protocol checked directly with past-time LTL monitors (write requires prior lease grant, commit held continuously since grant, historically exclusive).',
    specFile: 'past_time_monitor.spock',
    model: 'lease_past_monitor',
    support: {
      spock: { supported: true, status: 'supported', note: 'Native past-time LTL without manual ghost/history state (RFD0012)' },
      tlc: { supported: false, status: 'no_syntax', note: 'TLA+ has no past-time LTL operators (once/since/historically)' },
      apalache: { supported: false, status: 'no_syntax', note: 'No past-time LTL operators' },
      quint: { supported: false, status: 'no_syntax', note: 'No past-time LTL operators' },
      warpspec: { supported: false, status: 'no_syntax', note: 'No past-time LTL operators' },
      everystate: { supported: false, status: 'no_syntax', note: 'No past-time LTL operators' },
    },
  },
  {
    id: 'ctl_branching_within',
    title: 'CTL Branching-Time & Bounded Reachability',
    category: 'branching-ctl',
    operator: 'possibly / inevitably / within(k)',
    rfd: 'RFD0012',
    description:
      'Fault-tolerant distributed Saga coordinator checking branching reversibility (inexpressible in LTL) plus step-bounded existential and universal SLA reachability.',
    specFile: 'ctl_branching_within.spock',
    model: 'saga_ctl_bounds',
    support: {
      spock: { supported: true, status: 'supported', note: 'Native CTL branching + step-bounded within(k) with witnesses (RFD0012)' },
      tlc: { supported: false, status: 'no_syntax', note: 'Linear-time TLA only; CTL branching (AGEF) & within(k) inexpressible' },
      apalache: { supported: false, status: 'no_syntax', note: 'No CTL branching-time operators' },
      quint: { supported: false, status: 'no_syntax', note: 'No CTL branching-time or within(k) operators' },
      warpspec: { supported: false, status: 'no_syntax', note: 'No CTL branching-time or within(k) operators' },
      everystate: { supported: false, status: 'no_syntax', note: 'Linear-time TLA only; no CTL branching or within(k)' },
    },
  },
  {
    id: 'probabilistic_almost_surely',
    title: 'Qualitative MDP Probability (almost_surely)',
    category: 'probabilistic',
    operator: 'random(...) + almost_surely / positively_all',
    rfd: 'RFD0012',
    description:
      'Three-node randomized contention-resolution MDP combining adversarial scheduler nondeterminism (`any`) with fair coin flips (`random`), verifying probability-1 termination.',
    specFile: 'probabilistic_almost_surely.spock',
    model: 'randomized_backoff',
    support: {
      spock: { supported: true, status: 'supported', note: 'Native MDP qualitative probability (random + almost_surely) (RFD0012)' },
      tlc: { supported: false, status: 'no_syntax', note: 'No probabilistic transitions or MDP almost_surely verification' },
      apalache: { supported: false, status: 'no_syntax', note: 'No probabilistic transitions or MDP almost_surely verification' },
      quint: { supported: false, status: 'no_syntax', note: 'Simulation only; no exhaustive MDP almost_surely verification' },
      warpspec: { supported: false, status: 'no_syntax', note: 'No probabilistic transitions or MDP almost_surely verification' },
      everystate: { supported: false, status: 'no_syntax', note: 'No probabilistic transitions or MDP almost_surely verification' },
    },
  },
];

function round3(n: number): number {
  return Math.round(n * 1000) / 1000;
}

function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid]! : (sorted[mid - 1]! + sorted[mid]!) / 2;
}

function parseJsonLine(stdout: string, label: string): Record<string, unknown> {
  const lines = stdout
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l.startsWith('{'));
  if (lines.length === 0) {
    throw new Error(`${label}: expected JSON line in stdout, got:\n${stdout.slice(0, 1000)}`);
  }
  // When diagnostics are emitted on earlier lines, the final JSON object is the model report.
  for (let i = lines.length - 1; i >= 0; i--) {
    const obj = JSON.parse(lines[i]!) as Record<string, unknown>;
    if (obj.kind !== 'diagnostic') return obj;
  }
  return JSON.parse(lines[lines.length - 1]!) as Record<string, unknown>;
}

function runCommand(
  bin: string,
  args: readonly string[],
  timeoutMs = 60_000,
): { code: number | null; stdout: string; stderr: string; wallMs: number } {
  const t0 = performance.now();
  const res = spawnSync(bin, args, {
    encoding: 'utf8',
    timeout: timeoutMs,
    maxBuffer: 16 * 1024 * 1024,
  });
  const wallMs = performance.now() - t0;
  if (res.error) {
    throw new Error(`failed to execute ${bin} ${args.join(' ')}: ${res.error.message}`);
  }
  return {
    code: res.status,
    stdout: res.stdout ?? '',
    stderr: res.stderr ?? '',
    wallMs,
  };
}

function discoverTlcJar(override?: string): string | null {
  if (override) {
    const p = resolve(override);
    return existsSync(p) ? p : null;
  }
  const home = homedir();
  const candidates = [
    join(home, '.cache', 'spock', 'tlc-deps', 'tla2tools.jar'),
    join(home, '.cache', 'spock', 'tlc-deps', 'tools', 'tla2tools.jar'),
  ];
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  return null;
}

function discoverJava(override?: string): string | null {
  const candidates: string[] = [];
  if (override) candidates.push(override);
  if (process.env.JAVA_HOME) candidates.push(join(process.env.JAVA_HOME, 'bin', 'java'));
  candidates.push('/opt/homebrew/opt/openjdk/bin/java');
  candidates.push('/usr/local/opt/openjdk/bin/java');
  candidates.push('java');

  for (const bin of candidates) {
    if (bin !== 'java' && !existsSync(bin)) continue;
    const probe = spawnSync(bin, ['-version'], { encoding: 'utf8', timeout: 5_000 });
    if (!probe.error && probe.status === 0) return bin;
  }
  return null;
}

function runSpockCheck(
  spockBin: string,
  specAbs: string,
  model: string,
  repeats: number,
): CheckMetrics {
  const args = ['check', '--json', '--no-cache', '--model', model, specAbs];
  // 1 warmup run + `repeats` timed runs
  const samplesMs: number[] = [];
  let lastReport: Record<string, unknown> | null = null;

  for (let i = -1; i < repeats; i++) {
    const res = runCommand(spockBin, args);
    const report = parseJsonLine(res.stdout, `check ${model}`);
    const outcome = report.outcome as { kind?: string; message?: string } | undefined;
    const unchecked = (report.unchecked as string[] | undefined) ?? [];

    if (res.code !== 0 || outcome?.kind !== 'ok' || report.passed !== true || unchecked.length > 0) {
      throw new Error(
        `spock check failed on ${model} (exit=${res.code}, outcome=${JSON.stringify(outcome)}, unchecked=${JSON.stringify(unchecked)}):\n${res.stdout}\n${res.stderr}`,
      );
    }
    lastReport = report;
    if (i >= 0) samplesMs.push(round3(res.wallMs));
  }

  return {
    verdict: 'ok',
    passed: true,
    distinct: Number(lastReport!.distinct),
    generated: Number(lastReport!.generated),
    depth: Number(lastReport!.depth),
    unchecked: (lastReport!.unchecked as string[]) ?? [],
    medianMs: round3(median(samplesMs)),
    minMs: round3(Math.min(...samplesMs)),
    maxMs: round3(Math.max(...samplesMs)),
    samplesMs,
  };
}

function runSpockProve(
  spockBin: string,
  specAbs: string,
  model: string,
  repeats: number,
): ProveMetrics {
  const args = ['prove', '--json', '--no-cache', '--model', model, specAbs];
  const samplesMs: number[] = [];
  let lastReport: Record<string, unknown> | null = null;

  for (let i = -1; i < repeats; i++) {
    const res = runCommand(spockBin, args);
    const report = parseJsonLine(res.stdout, `prove ${model}`);
    const outcome = report.outcome as { kind?: string; message?: string } | undefined;
    const obligations = Number(report.obligations ?? 0);
    const proved = Number(report.proved ?? 0);
    const failed = Number(report.failed ?? 0);
    const unknown = Number(report.unknown ?? 0);

    if (outcome?.kind !== 'proved' || obligations === 0 || proved !== obligations || failed !== 0 || unknown !== 0) {
      throw new Error(
        `spock prove failed on ${model} (exit=${res.code}, outcome=${JSON.stringify(outcome)}, obligations=${obligations}, proved=${proved}):\n${res.stdout}\n${res.stderr}`,
      );
    }
    lastReport = report;
    if (i >= 0) samplesMs.push(round3(res.wallMs));
  }

  return {
    verdict: 'proved',
    obligations: Number(lastReport!.obligations),
    proved: Number(lastReport!.proved),
    failed: Number(lastReport!.failed),
    unknown: Number(lastReport!.unknown),
    unchecked: (lastReport!.unchecked as string[]) ?? [],
    medianMs: round3(median(samplesMs)),
    minMs: round3(Math.min(...samplesMs)),
    maxMs: round3(Math.max(...samplesMs)),
    samplesMs,
  };
}

function runSpockSymbolic(
  spockBin: string,
  specAbs: string,
  model: string,
  depth: number,
  repeats: number,
): SymbolicMetrics {
  const args = ['check', '--symbolic', '--depth', String(depth), '--json', '--no-cache', '--model', model, specAbs];
  const samplesMs: number[] = [];
  let lastReport: Record<string, unknown> | null = null;

  for (let i = -1; i < repeats; i++) {
    const res = runCommand(spockBin, args);
    const report = parseJsonLine(res.stdout, `symbolic ${model}`);
    const outcome = report.outcome as { kind?: string; message?: string } | undefined;
    const depthChecked = Number(report.depth_checked ?? 0);

    if (outcome?.kind !== 'ok' || depthChecked < depth) {
      throw new Error(
        `spock check --symbolic failed on ${model} (exit=${res.code}, outcome=${JSON.stringify(outcome)}, depth=${depthChecked}):\n${res.stdout}\n${res.stderr}`,
      );
    }
    lastReport = report;
    if (i >= 0) samplesMs.push(round3(res.wallMs));
  }

  return {
    verdict: 'ok',
    depthChecked: Number(lastReport!.depth_checked),
    unchecked: (lastReport!.unchecked as string[]) ?? [],
    medianMs: round3(median(samplesMs)),
    minMs: round3(Math.min(...samplesMs)),
    maxMs: round3(Math.max(...samplesMs)),
    samplesMs,
  };
}

function runTlcRejection(
  javaBin: string,
  tlcJar: string,
  tlaDir: string,
  moduleName: string,
  repoRoot: string,
): TlcEmpiricalResult {
  const tlaAbs = join(tlaDir, `${moduleName}.tla`);
  const cfgAbs = join(tlaDir, `${moduleName}.cfg`);
  const tlaPath = relative(repoRoot, tlaAbs);
  const cfgPath = relative(repoRoot, cfgAbs);

  const metaDir = mkdtempSync(join(tmpdir(), `spock-excl-tlc-${moduleName}-`));
  try {
    const res = runCommand(javaBin, [
      '-XX:+UseParallelGC',
      '-cp',
      tlcJar,
      'tlc2.TLC',
      '-workers',
      '1',
      '-cleanup',
      '-metadir',
      metaDir,
      '-config',
      cfgAbs,
      tlaAbs,
    ]);
    const combined = `${res.stdout}\n${res.stderr}`;
    const verMatch = /^TLC2 Version\s+(.+)$/m.exec(combined);
    const errLines = combined
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => /^Error:/.test(l));

    if (res.code === 0 || errLines.length === 0) {
      throw new Error(
        `expected TLC to reject ${moduleName}, but got exit=${res.code}:\n${combined.slice(0, 2000)}`,
      );
    }
    if (!errLines.some((l) => l.includes('TLC cannot handle'))) {
      throw new Error(
        `expected TLC unsupported-operator rejection on ${moduleName}, got:\n${errLines.join('\n')}`,
      );
    }

    return {
      tested: true,
      status: 'rejected',
      tlaPath,
      cfgPath,
      tlcVersion: verMatch ? verMatch[1]!.trim() : undefined,
      exitCode: res.code,
      error: errLines.join(' | '),
      wallMs: round3(res.wallMs),
    };
  } finally {
    rmSync(metaDir, { recursive: true, force: true });
  }
}

function main() {
  const { values } = parseArgs({
    options: {
      spock: { type: 'string', default: './target/release/spock' },
      repeats: { type: 'string', default: '5' },
      out: { type: 'string' },
      'tlc-jar': { type: 'string' },
      java: { type: 'string' },
      only: { type: 'string' },
    },
  });

  const spockBin = resolve(values.spock!);
  if (!existsSync(spockBin)) {
    throw new Error(`spock binary not found at ${spockBin} (pass --spock <path>)`);
  }

  const repeats = Number(values.repeats);
  if (!Number.isInteger(repeats) || repeats < 1 || repeats > 50) {
    throw new Error(`--repeats must be an integer between 1 and 50, got ${values.repeats}`);
  }

  const onlyIds = values.only ? new Set(values.only.split(',').map((s) => s.trim()).filter(Boolean)) : null;
  const selected = onlyIds ? BENCHMARKS.filter((b) => onlyIds.has(b.id)) : BENCHMARKS;
  if (selected.length === 0) {
    throw new Error(`no benchmarks matched --only=${values.only}`);
  }

  const scriptDir = import.meta.dir;
  const repoRoot = resolve(scriptDir, '..', '..');
  const specsDir = join(scriptDir, 'specs');
  const tlaDir = join(scriptDir, 'tla');

  const spockVersionRes = runCommand(spockBin, ['--version'], 10_000);
  if (spockVersionRes.code !== 0) {
    throw new Error(`spock --version failed: ${spockVersionRes.stderr}`);
  }
  const spockVersion = spockVersionRes.stdout.trim();

  const tlcJar = discoverTlcJar(values['tlc-jar']);
  const javaBin = tlcJar ? discoverJava(values.java) : null;

  let detectedTlcVersion: string | null = null;
  const results: BenchmarkEntry[] = [];

  for (const def of selected) {
    const specAbs = join(specsDir, def.specFile);
    const specPath = relative(repoRoot, specAbs);

    const check = runSpockCheck(spockBin, specAbs, def.model, repeats);
    const prove = def.runProve ? runSpockProve(spockBin, specAbs, def.model, repeats) : undefined;
    const symbolic = def.symbolicDepth
      ? runSpockSymbolic(spockBin, specAbs, def.model, def.symbolicDepth, repeats)
      : undefined;

    let tlcEmpirical: TlcEmpiricalResult | undefined;
    if (def.tlaModule) {
      if (tlcJar && javaBin) {
        tlcEmpirical = runTlcRejection(javaBin, tlcJar, tlaDir, def.tlaModule, repoRoot);
        if (tlcEmpirical.tlcVersion && !detectedTlcVersion) {
          detectedTlcVersion = tlcEmpirical.tlcVersion;
        }
      } else {
        tlcEmpirical = {
          tested: false,
          status: 'skipped',
          tlaPath: relative(repoRoot, join(tlaDir, `${def.tlaModule}.tla`)),
          cfgPath: relative(repoRoot, join(tlaDir, `${def.tlaModule}.cfg`)),
          reason: !tlcJar ? 'tla2tools.jar not found in ~/.cache/spock/tlc-deps/' : 'working Java runtime not found',
        };
      }
    }

    const extras: string[] = [];
    if (prove) extras.push(`prove=${prove.proved}/${prove.obligations} (${prove.medianMs.toFixed(1)} ms)`);
    if (symbolic) extras.push(`sym-d${symbolic.depthChecked}=ok (${symbolic.medianMs.toFixed(1)} ms)`);
    if (tlcEmpirical) {
      extras.push(
        tlcEmpirical.status === 'rejected'
          ? `TLC=REJECTED (${tlcEmpirical.error})`
          : `TLC=skipped (${tlcEmpirical.reason})`,
      );
    }

    console.log(
      `[PASS] ${def.id.padEnd(28)} states=${String(check.distinct).padStart(4)}  check=${check.medianMs.toFixed(1).padStart(6)} ms${extras.length ? '  |  ' + extras.join('  |  ') : ''}`,
    );

    results.push({
      id: def.id,
      title: def.title,
      category: def.category,
      operator: def.operator,
      rfd: def.rfd,
      description: def.description,
      specPath,
      model: def.model,
      check,
      ...(prove ? { prove } : {}),
      ...(symbolic ? { symbolic } : {}),
      ...(tlcEmpirical ? { tlcEmpirical } : {}),
      support: def.support,
    });
  }

  const report: ExclusivesReport = {
    schemaVersion: 1,
    generatedAt: new Date().toISOString(),
    spockVersion,
    spockBin,
    tlcVersion: detectedTlcVersion,
    repeats,
    machine: {
      os: platform(),
      release: release(),
      arch: arch(),
      cpu: cpus()[0]?.model ?? 'unknown',
      cpus: cpus().length,
      ramBytes: totalmem(),
    },
    benchmarks: results,
  };

  if (values.out) {
    const outAbs = resolve(values.out);
    mkdirSync(dirname(outAbs), { recursive: true });
    const tmpOut = `${outAbs}.tmp.${process.pid}`;
    writeFileSync(tmpOut, JSON.stringify(report, null, 2) + '\n', 'utf8');
    renameSync(tmpOut, outAbs);
    console.log(`\nWrote ${results.length} benchmark results to ${outAbs}`);
  }
}

main();
