import type { CheckerMatrixGroup, CheckerMatrixRow, HeroBar, HeroTab, MatrixCell } from '../matrix-schema.ts';
import cases from './cases.json';
import snapshot from '../results/v0.21-checkers.json';

const comparisons = [
  {
    key: 'two_phase_9', slug: 'two-phase-9', id: 'two-phase', label: 'TwoPhase',
    rubric: 'TwoPhase', detail: '9 RMs', title: 'Two-Phase Commit (9 RMs)',
    summary: 'Can one participant commit while another aborts? All ports check for conflicting decisions across nine resource managers.',
  },
  {
    key: 'tcommit_14', slug: 'tcommit-14', id: 'tcommit', label: 'TCommit',
    rubric: 'TCommit', detail: '14 RMs', title: 'Transaction Commit (14 RMs)',
    summary: 'If one of fourteen resource managers aborts a transaction, can another still commit it? This model checks the abstract commit protocol.',
  },
  {
    key: 'readers_writers_4', slug: 'readers-writers-4', id: 'readwrite', label: 'ReadWrite',
    rubric: 'ReadersWriters', detail: '4 actors', title: 'Readers-Writers (4 actors)',
    summary: 'Several readers can share a resource. Check that a writer always has exclusive access.',
  },
  {
    key: 'ewd426_7', slug: 'ewd426-7', id: 'tokenring', label: 'TokenRing',
    rubric: 'EWD426 TokenRing', detail: '7 nodes', title: 'EWD426 Token Ring (7 nodes)',
    summary: 'From every starting configuration, does the seven-node ring eventually stabilize and stay stable? Every port checks this temporal property with weak fairness.',
  },
] as const;

type Sample = { generated: number; distinct: number; seconds: number[] } | { status: string };
type Counts = { generated: number; distinct: number };
type Tool = keyof typeof snapshot.versions;
type Run = {
  machine: string;
  args?: Partial<Record<Tool, string>>;
  results: Partial<Record<keyof typeof cases, Partial<Record<Tool, Sample>>>>;
};
const runs: Run[] = [snapshot, ...snapshot.additionalRuns];
const timeout = snapshot.timeout;

export function verifiedTime(sample: Sample | undefined, expected: Counts): MatrixCell {
  if (!sample) return { kind: 'na', label: 'no run' };
  if ('status' in sample) return { kind: 'err', label: sample.status === 'timeout' ? `>${timeout} s` : 'error' };
  if (sample.generated !== expected.generated || sample.distinct !== expected.distinct) {
    return { kind: 'err', label: 'mismatch' };
  }
  const times = sample.seconds;
  if (!Array.isArray(times) || times.some((s) => !Number.isFinite(s) || s <= 0 || s > timeout) ||
      times.length !== (times[0]! >= 15 ? 1 : 3)) {
    return { kind: 'err', label: 'incomplete' };
  }
  return { kind: 'ok', secs: Math.min(...times) };
}

// Validate each configuration independently. A failed check on one machine
// cannot shadow a completed check on another, or contribute an elapsed time.
export function fastestRun(samples: readonly (Sample | undefined)[], expected: Counts) {
  let cell: MatrixCell = { kind: 'na', label: 'no run' };
  let index = 0;
  for (const [i, sample] of samples.entries()) {
    const candidate = verifiedTime(sample, expected);
    if (cell.kind === 'na' || (candidate.kind === 'ok' && (cell.kind !== 'ok' || candidate.secs < cell.secs))) {
      cell = candidate;
      index = i;
    }
  }
  return { cell, index };
}

export const version = snapshot.versions.spock;
export const date = snapshot.date;
export const machine = `${runs.map((run) => run.machine).join(' / ')} · ${snapshot.workers} workers`;

const featured = comparisons.map(({ key, slug, id, label, title, rubric, detail, summary }) => {
  const model = cases[key];
  const best = (tool: Tool) => fastestRun(runs.map((run) => run.results[key]?.[tool]), model);
  const spock = best('spock');
  const flags = runs[spock.index]?.args?.spock;
  const scale = model.distinct.toLocaleString('en-US');
  const cells = {
    spock: spock.cell,
    stla: best('sTLA+').cell,
    warpspec: best('warpspec').cell,
    manyan: best('manyan').cell,
    everystate: best('everystate').cell,
    tlc: best('TLC').cell,
    quint: best('Quint').cell,
  };
  const names = { spock: 'spock', stla: 'sTLA+', warpspec: 'warpspec', manyan: 'manyan',
    everystate: 'everystate', tlc: 'TLC', quint: 'Quint' };
  const bars = Object.entries(cells).map(([tool, cell]): HeroBar => {
    const checker = names[tool as keyof typeof names];
    const kind = tool === 'spock' ? 'spock' : 'other';
    return cell.kind === 'ok'
      ? { checker, secs: cell.secs, kind }
      : { checker, status: cell.label ?? 'no run', kind };
  });
  bars.sort((a, b) => (a.secs ?? Number.MAX_VALUE) - (b.secs ?? Number.MAX_VALUE));
  const tab: HeroTab = { id, label, title, states: `${scale} states`, bars };
  const fastest = bars[0]?.secs;
  const ranked = bars.flatMap(({ checker, secs, kind }) => {
    if (secs === undefined || fastest === undefined) return [];
    const ratioLabel = secs === fastest ? 'best' : `${(secs / fastest).toFixed(2)}×`;
    return [{ label: checker, secs, ours: kind === 'spock', ratioLabel }];
  });
  const row: CheckerMatrixRow = {
    slug, rubric, detail, scale, ...cells, summary,
    specPath: `specs/${model.base}.spock`,
    reproduceCmd: `python3 bench/featured/run.py ${key}${flags ? ' ' + flags : ''}`,
    telemetry: {
      facts: [
        { label: 'Distinct states', value: scale },
        { label: 'Generated states', value: model.generated.toLocaleString('en-US') },
        { label: 'Workers', value: String(snapshot.workers) },
        { label: 'Spock version', value: version },
      ],
      barsTitle: 'Best wall time per tool · lower is better',
      bars: ranked,
      barsCaption: 'Multipliers compare each elapsed time to the fastest completed run. Small differences can vary between runs.',
    },
  };
  return { row, tab };
});

export const heroTabs = featured.map(({ tab }) => tab);
export const featuredGroup: CheckerMatrixGroup = {
  title: `Spock v${version} · Best time per tool · ${date}`,
  rows: featured.map(({ row }) => row),
};
