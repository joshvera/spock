import type {
  ArenaRow,
  BarEntry,
  BenchmarkMatrix,
  CheckerMatrixGroup,
  CheckerMatrixRow,
  DrawerTelemetry,
  MatrixCell,
  NumericBenchRow,
  SeriesPlot,
} from '../../../bench/matrix-schema.ts';
import matrixJson from '../../../bench/results/matrix.json' with { type: 'json' };
import { pageBand, pageHead, pillBar } from './components.ts';
import { esc } from './html.ts';
import { pageShell } from './ui.ts';

const MATRIX = matrixJson as unknown as BenchmarkMatrix;

export type { ArenaRow, CheckerMatrixGroup, CheckerMatrixRow, MatrixCell, NumericBenchRow };

export const ARENA_ROWS: readonly ArenaRow[] = MATRIX.arenaRows;
export const MATRIX_GROUPS: readonly CheckerMatrixGroup[] = MATRIX.matrixGroups;
export const PROOF_ROWS: readonly CheckerMatrixRow[] = MATRIX.proofRows;
export const NUMERIC_ROWS: readonly NumericBenchRow[] = MATRIX.numericRows;

const REPO_BLOB = 'https://github.com/leostera/spock/blob/main/';

const ALL_SLUGS = new Set<string>([
  ...ARENA_ROWS.map((r) => r.slug),
  ...MATRIX_GROUPS.flatMap((g) => g.rows.map((r) => r.slug)),
  ...PROOF_ROWS.map((r) => r.slug),
  ...NUMERIC_ROWS.map((r) => r.slug),
]);

export function isKnownBenchmarkSlug(slug: string): boolean {
  return ALL_SLUGS.has(slug);
}

function fmtTime(secs: number): string {
  if (secs < 0.01) return `${(secs * 1000).toFixed(1)} ms`;
  if (secs < 1) return `${Math.round(secs * 1000)} ms`;
  if (secs < 10) return `${secs.toFixed(2)} s`;
  if (secs < 100) return `${secs.toFixed(1)} s`;
  return `${Math.round(secs).toLocaleString('en-US')} s`;
}

function fmtRatio(ratio: number): string {
  if (ratio >= 100) return `${Math.round(ratio)}×`;
  if (ratio >= 10) return `${ratio.toFixed(1).replace(/\.0$/, '')}×`;
  return `${ratio.toFixed(2)}×`;
}

function renderBarPanel(title: string, bars: readonly BarEntry[], caption?: string): string {
  const maxSecs = Math.max(...bars.map((b) => b.secs), 0.001);
  const rows = bars
    .map((b) => {
      const pct = Math.max(4, Math.min(100, (b.secs / maxSecs) * 100));
      const fillClass = b.ours ? 'umatrix-bar-ours' : 'umatrix-bar-base';
      const w = (pct * 2.2).toFixed(1);
      return `<div class="umatrix-bar-row">
        <span class="umatrix-bar-label">${esc(b.label)}</span>
        <svg class="umatrix-bar-svg" viewBox="0 0 220 10" preserveAspectRatio="none" aria-hidden="true">
          <rect x="0" y="1" width="220" height="8" rx="4" class="umatrix-bar-track" />
          <rect x="0" y="1" width="${w}" height="8" rx="4" class="${fillClass}" />
        </svg>
        <span class="umatrix-bar-val">${esc(fmtTime(b.secs))}</span>
        <span class="umatrix-bar-ratio${b.ours ? ' is-ours' : ''}">${esc(b.ratioLabel ?? '')}</span>
      </div>`;
    })
    .join('');

  return `<div class="umatrix-viz-box">
    <div class="umatrix-viz-head">
      <span class="umatrix-viz-title">${esc(title)}</span>
      <span class="umatrix-viz-legend"><i class="umatrix-dot is-ours"></i>Spock <i class="umatrix-dot is-base"></i>Baseline</span>
    </div>
    <div class="umatrix-bars">${rows}</div>
    ${caption ? `<div class="umatrix-viz-caption">${esc(caption)}</div>` : ''}
  </div>`;
}

function renderSeriesPlot(plot: SeriesPlot): string {
  const pts = plot.points.length >= 2 ? plot.points : [0, plot.peak];
  const rawBaselines =
    plot.baselines && plot.baselines.length > 0
      ? plot.baselines
      : plot.baseline
        ? [{ label: plot.baseline.label, tone: 'other' as const, points: plot.baseline.points }]
        : [];
  const baselines = rawBaselines.filter((b) => b.points.length >= 2);

  const rawMax = Math.max(
    ...pts,
    ...baselines.flatMap((b) => b.points),
    plot.peak,
    1,
  );
  const maxVal = plot.unit === '%' ? 100 : rawMax * 1.12;
  const x0 = 48;
  const x1 = 302;
  const yTop = 18;
  const yBot = 112;
  const yMid = (yTop + yBot) / 2;

  const toCoords = (series: readonly number[]) =>
    series.map((v, i) => {
      const x = x0 + (i / (series.length - 1)) * (x1 - x0);
      const y = yBot - (Math.min(v, maxVal) / maxVal) * (yBot - yTop);
      return { x: Number(x.toFixed(1)), y: Number(y.toFixed(1)), v };
    });

  const coords = toCoords(pts);
  const polyPoints = coords.map((c) => `${c.x},${c.y}`).join(' ');
  const areaPoints = `${x0},${yBot} ${polyPoints} ${x1},${yBot}`;
  const last = coords[coords.length - 1]!;

  const baseRendered = baselines.map((b) => {
    const bCoords = toCoords(b.points);
    const bLast = bCoords[bCoords.length - 1]!;
    return {
      label: b.label,
      tone: b.tone,
      coords: bCoords,
      last: bLast,
    };
  });

  // Resolve right-hand endpoint text label Y positions without vertical overlap.
  const endpoints = [
    ...baseRendered.map((b, idx) => ({ key: `b-${idx}`, rawY: b.last.y + 3.5, y: b.last.y + 3.5 })),
    { key: 'ours', rawY: last.y + 3.5, y: last.y + 3.5 },
  ].sort((a, b) => a.rawY - b.rawY);

  const minGap = 11;
  for (let i = 1; i < endpoints.length; i++) {
    if (endpoints[i]!.y - endpoints[i - 1]!.y < minGap) {
      endpoints[i]!.y = endpoints[i - 1]!.y + minGap;
    }
  }
  const overflow = endpoints.length > 0 ? endpoints[endpoints.length - 1]!.y - (yBot + 5) : 0;
  if (overflow > 0) {
    for (const e of endpoints) e.y -= overflow;
    for (let i = endpoints.length - 2; i >= 0; i--) {
      if (endpoints[i + 1]!.y - endpoints[i]!.y < minGap) {
        endpoints[i]!.y = endpoints[i + 1]!.y - minGap;
      }
    }
  }
  const yByKey = new Map(endpoints.map((e) => [e.key, Math.max(yTop - 2, Math.min(yBot + 5, e.y))]));

  const fmtY = (val: number): string => {
    if (plot.unit === '×') return `${val.toFixed(2)}×`;
    if (plot.unit === '%') return `${Math.round(val)}%`;
    if (val >= 1000) return `${(val / 1000).toFixed(1)} GB`;
    if (val >= 100) return `${Math.round(val)} ${plot.unit}`;
    return `${val.toFixed(1)} ${plot.unit}`;
  };

  const primaryLabel = plot.primaryLabel ?? 'Spock 0.18';
  const legendItems = [
    `<span class="umatrix-leg-item"><i class="umatrix-dot is-ours"></i>${esc(primaryLabel)}</span>`,
    ...baseRendered.map(
      (b) => `<span class="umatrix-leg-item"><i class="umatrix-dot is-tone-${esc(b.tone)}"></i>${esc(b.label)}</span>`,
    ),
  ].join('');
  const legendHtml = `<span class="umatrix-viz-legend">${legendItems}</span>`;

  const baseSvg = baseRendered
    .map((b, idx) => {
      const ly = yByKey.get(`b-${idx}`) ?? b.last.y + 3.5;
      return `<polyline points="${b.coords.map((c) => `${c.x},${c.y}`).join(' ')}" class="umatrix-plot-line-base is-tone-${esc(b.tone)}" />
      <circle cx="${b.last.x}" cy="${b.last.y}" r="2.8" class="umatrix-plot-dot-base is-tone-${esc(b.tone)}" />
      <text x="${b.last.x + 6}" y="${ly.toFixed(1)}" class="umatrix-plot-end-base is-tone-${esc(b.tone)}">${esc(fmtY(b.last.v))}</text>`;
    })
    .join('');

  const oursLabelY = yByKey.get('ours') ?? last.y + 3.5;

  return `<div class="umatrix-viz-box">
    <div class="umatrix-viz-head">
      <span class="umatrix-viz-title">${esc(plot.title)}</span>
      ${legendHtml}
    </div>
    <svg class="umatrix-plot-svg" viewBox="0 0 368 136" role="img" aria-label="${esc(plot.title)}">
      <line x1="${x0}" y1="${yTop}" x2="${x1}" y2="${yTop}" class="umatrix-gridline" />
      <line x1="${x0}" y1="${yMid}" x2="${x1}" y2="${yMid}" class="umatrix-gridline" />
      <line x1="${x0}" y1="${yBot}" x2="${x1}" y2="${yBot}" class="umatrix-axis" />

      <text x="${x0 - 6}" y="${yTop + 3}" text-anchor="end" class="umatrix-tick">${esc(fmtY(maxVal))}</text>
      <text x="${x0 - 6}" y="${yMid + 3}" text-anchor="end" class="umatrix-tick">${esc(fmtY(maxVal / 2))}</text>
      <text x="${x0 - 6}" y="${yBot + 3}" text-anchor="end" class="umatrix-tick">${esc(plot.unit === '×' ? '1.0×' : plot.unit === '%' ? '0%' : `0 ${plot.unit}`)}</text>

      ${baseSvg}
      <polygon points="${areaPoints}" class="umatrix-plot-area" />
      <polyline points="${polyPoints}" class="umatrix-plot-line" />
      <circle cx="${last.x}" cy="${last.y}" r="3.4" class="umatrix-plot-dot" />
      <text x="${last.x + 6}" y="${oursLabelY.toFixed(1)}" class="umatrix-plot-end">${esc(fmtY(last.v))}</text>

      <text x="${x0}" y="130" text-anchor="start" class="umatrix-tick">${esc(plot.xStart)}</text>
      <text x="${((x0 + x1) / 2).toFixed(1)}" y="130" text-anchor="middle" class="umatrix-tick">${esc(plot.xMid)}</text>
      <text x="${x1}" y="130" text-anchor="end" class="umatrix-tick">${esc(plot.xEnd)}</text>
    </svg>
    ${plot.caption ? `<div class="umatrix-viz-caption">${esc(plot.caption)}</div>` : ''}
  </div>`;
}

function renderDrawer(opts: {
  slug: string;
  colSpan: number;
  open: boolean;
  summary: string;
  sourcePath: string;
  sourceLabel: string;
  reproduceCmd: string;
  telemetry: DrawerTelemetry;
}): string {
  const { telemetry } = opts;
  const factsHtml = telemetry.facts
    .map(
      (f) => `<div class="umatrix-fact">
        <span class="umatrix-fact-k">${esc(f.label)}</span>
        <span class="umatrix-fact-v${f.good ? ' is-good' : ''}">${esc(f.value)}</span>
      </div>`,
    )
    .join('');

  const seriesPlots = [telemetry.memoryPlot, telemetry.utilPlot, telemetry.gpuPlot].filter(
    (p): p is SeriesPlot => Boolean(p),
  );
  const vizHtml =
    seriesPlots.length >= 2
      ? `<div class="umatrix-viz-grid is-single">
          ${renderBarPanel(telemetry.barsTitle, telemetry.bars, telemetry.barsCaption)}
        </div>
        <div class="umatrix-viz-grid${seriesPlots.length === 3 ? ' is-three' : ''}">
          ${seriesPlots.map((p) => renderSeriesPlot(p)).join('')}
        </div>`
      : `<div class="${seriesPlots.length === 1 ? 'umatrix-viz-grid' : 'umatrix-viz-grid is-single'}">
          ${renderBarPanel(telemetry.barsTitle, telemetry.bars, telemetry.barsCaption)}
          ${seriesPlots[0] ? renderSeriesPlot(seriesPlots[0]) : ''}
        </div>`;

  return `<tr class="umatrix-detail-row" data-detail-for="${esc(opts.slug)}"${opts.open ? '' : ' hidden'}>
    <td colspan="${opts.colSpan}">
      <div class="umatrix-card">
        <div class="umatrix-card-top">
          <p class="umatrix-summary">${esc(opts.summary)}</p>
          <div class="umatrix-actions">
            <a class="umatrix-btn umatrix-btn-primary" href="${esc(REPO_BLOB + opts.sourcePath)}" target="_blank" rel="noopener">${esc(opts.sourceLabel)} ↗</a>
            <button type="button" class="umatrix-btn" data-copy-cmd="${esc(opts.reproduceCmd)}">Reproduce</button>
            <button type="button" class="umatrix-btn" data-copy-link="/benchmarks/${esc(opts.slug)}">Copy link</button>
          </div>
        </div>
        <div class="umatrix-facts">${factsHtml}</div>
        ${vizHtml}
        <div class="umatrix-card-foot">
          <span class="umatrix-env">${esc(MATRIX.machine)}</span>
          <code class="umatrix-cmd">${esc(opts.reproduceCmd)}</code>
        </div>
      </div>
    </td>
  </tr>`;
}

function renderArenaTable(openSlug?: string): string {
  const rows = ARENA_ROWS.map((r) => {
    const open = openSlug === r.slug;
    const badge = r.kind === 'arena' ? '158' : 'CPU';
    const badgeCls = r.kind === 'arena' ? 'umatrix-badge is-arena' : 'umatrix-badge';
    return `<tr class="umatrix-row${open ? ' is-open' : ''}" id="bench-${esc(r.slug)}" data-bench-slug="${esc(r.slug)}" tabindex="0" aria-expanded="${open ? 'true' : 'false'}">
      <td class="umatrix-col-name">
        <span class="${badgeCls}">${badge}</span>
        <span class="umatrix-name-stack">
          <span class="umatrix-name">${esc(r.name)}</span>
          <span class="umatrix-sub">${esc(r.detail)}</span>
        </span>
        <span class="umatrix-caret" aria-hidden="true"></span>
      </td>
      <td class="umatrix-col-ok"><span class="umatrix-ok">✓ ${esc(r.parity)}</span></td>
      <td class="umatrix-col-num"><span class="umatrix-plain">${esc(r.states)}</span></td>
      <td class="umatrix-col-metric">
        <span class="umatrix-delta is-good">${esc(r.metric1.headline)}</span>
        <span class="umatrix-pair">${esc(r.metric1.before)} → <b>${esc(r.metric1.after)}</b></span>
      </td>
      <td class="umatrix-col-metric">
        <span class="umatrix-delta is-good">${esc(r.metric2.headline)}</span>
        <span class="umatrix-pair">${esc(r.metric2.before)} → <b>${esc(r.metric2.after)}</b></span>
      </td>
    </tr>${renderDrawer({
      slug: r.slug,
      colSpan: 5,
      open,
      summary: r.summary,
      sourcePath: r.specPath,
      sourceLabel: r.specLabel,
      reproduceCmd: r.reproduceCmd,
      telemetry: r.telemetry,
    })}`;
  }).join('');

  return `<section class="umatrix-section" id="arena" data-bench-panel="arena">
    <div class="umatrix-wrap">
      <table class="umatrix-table">
        <thead>
          <tr>
            <th>Benchmark</th>
            <th>Correctness</th>
            <th class="is-num">Scope</th>
            <th>Auto (12w) vs ttla</th>
            <th>1-Worker vs ttla</th>
          </tr>
        </thead>
        <tbody>${rows}</tbody>
      </table>
    </div>
  </section>`;
}

function renderMatrixCell(cell: MatrixCell, bestSecs: number, isSpock: boolean): string {
  if (cell.kind === 'err') {
    return `<td class="umatrix-col-cell is-err"><span class="umatrix-cell-err">${esc(cell.label)}</span></td>`;
  }
  if (cell.kind === 'na') {
    return `<td class="umatrix-col-cell is-na"><span class="umatrix-cell-na">${esc(cell.label ?? '—')}</span></td>`;
  }
  const isBest = !cell.excludedFromBest && cell.secs <= bestSecs * 1.001;
  const ratio = cell.secs / bestSecs;
  const sub =
    cell.sub ??
    (isBest
      ? isSpock
        ? 'fastest'
        : 'best'
      : `${fmtRatio(ratio)} slower`);
  return `<td class="umatrix-col-cell${isBest ? ' is-best' : ''}${isSpock ? ' is-spock' : ''}">
    <span class="umatrix-cell-val">${esc(fmtTime(cell.secs))}</span>
    <span class="umatrix-cell-sub">${esc(sub)}</span>
  </td>`;
}

function renderMatrixRow(row: CheckerMatrixRow, openSlug?: string): string {
  const open = openSlug === row.slug;
  const allCells = [row.spock, row.warpspec, row.manyan, row.everystate, row.tlc, row.quint];
  const validSecs = allCells
    .filter((c): c is Extract<MatrixCell, { kind: 'ok' }> => c.kind === 'ok' && !c.excludedFromBest)
    .map((c) => c.secs);
  const bestSecs = validSecs.length > 0 ? Math.min(...validSecs) : 1;

  return `<tr class="umatrix-row${open ? ' is-open' : ''}" id="bench-${esc(row.slug)}" data-bench-slug="${esc(row.slug)}" tabindex="0" aria-expanded="${open ? 'true' : 'false'}">
    <td class="umatrix-col-name">
      <span class="umatrix-name-stack">
        <span class="umatrix-name">${esc(row.rubric)}</span>
        <span class="umatrix-sub">${esc(row.detail)} · ${esc(row.scale)}</span>
      </span>
      <span class="umatrix-caret" aria-hidden="true"></span>
    </td>
    ${renderMatrixCell(row.spock, bestSecs, true)}
    ${renderMatrixCell(row.warpspec, bestSecs, false)}
    ${renderMatrixCell(row.manyan, bestSecs, false)}
    ${renderMatrixCell(row.everystate, bestSecs, false)}
    ${renderMatrixCell(row.tlc, bestSecs, false)}
    ${renderMatrixCell(row.quint, bestSecs, false)}
  </tr>${renderDrawer({
    slug: row.slug,
    colSpan: 7,
    open,
    summary: row.summary,
    sourcePath: row.specPath,
    sourceLabel: row.specPath.split('/').pop() ?? row.specPath,
    reproduceCmd: row.reproduceCmd,
    telemetry: row.telemetry,
  })}`;
}

function renderCheckerMatrix(openSlug?: string): string {
  const body = MATRIX_GROUPS.map(
    (g) => `<tr class="umatrix-group-row"><th colspan="7">${esc(g.title)}</th></tr>${g.rows.map((r) => renderMatrixRow(r, openSlug)).join('')}`,
  ).join('');

  return `<section class="umatrix-section" id="checkers" data-bench-panel="checkers">
    <div class="umatrix-section-head">
      <h2>Model checkers</h2>
      <p>Click any protocol row for worker scaling (1w → 12w / Metal GPU), live RSS memory curve, throughput, and repro commands.</p>
    </div>
    <div class="umatrix-wrap">
      <table class="umatrix-table umatrix-table-checkers">
        <thead>
          <tr>
            <th>Protocol / Scope</th>
            <th class="is-spock">Spock</th>
            <th>warpspec</th>
            <th>manyan</th>
            <th>everystate</th>
            <th>TLC</th>
            <th>Quint</th>
          </tr>
        </thead>
        <tbody>${body}</tbody>
      </table>
    </div>
  </section>`;
}

function renderProofsSection(openSlug?: string): string {
  const body = PROOF_ROWS.map((r) => renderMatrixRow(r, openSlug)).join('');
  return `<section class="umatrix-section" id="proofs" data-bench-panel="proofs">
    <div class="umatrix-section-head">
      <h2>Unbounded inductive proofs</h2>
      <p>All-N safety proofs discharged automatically by <code>spock prove</code> with content-addressed VC caching.</p>
    </div>
    <div class="umatrix-wrap">
      <table class="umatrix-table umatrix-table-checkers">
        <thead>
          <tr>
            <th>Protocol / VCs</th>
            <th class="is-spock">Spock</th>
            <th>warpspec</th>
            <th>manyan</th>
            <th>everystate</th>
            <th>TLC</th>
            <th>Quint</th>
          </tr>
        </thead>
        <tbody>${body}</tbody>
      </table>
    </div>
  </section>`;
}

function renderNumericSection(openSlug?: string): string {
  const groups = new Map<string, NumericBenchRow[]>();
  for (const row of NUMERIC_ROWS) {
    const list = groups.get(row.group) ?? [];
    list.push(row);
    groups.set(row.group, list);
  }

  const body = [...groups.entries()]
    .map(
      ([title, rows]) =>
        `<tr class="umatrix-group-row"><th colspan="5">${esc(title)}</th></tr>` +
        rows
          .map((r) => {
            const open = openSlug === r.slug;
            return `<tr class="umatrix-row${open ? ' is-open' : ''}" id="bench-${esc(r.slug)}" data-bench-slug="${esc(r.slug)}" tabindex="0" aria-expanded="${open ? 'true' : 'false'}">
              <td class="umatrix-col-name">
                <span class="umatrix-name-stack">
                  <span class="umatrix-name">${esc(r.name)}</span>
                  <span class="umatrix-sub">${esc(r.detail)}</span>
                </span>
                <span class="umatrix-caret" aria-hidden="true"></span>
              </td>
              <td class="umatrix-col-num"><span class="umatrix-plain">${esc(r.scale)}</span></td>
              <td class="umatrix-col-cell is-best is-spock">
                <span class="umatrix-cell-val">${esc(r.spockVal)}</span>
                ${r.spockSub ? `<span class="umatrix-cell-sub">${esc(r.spockSub)}</span>` : ''}
              </td>
              <td class="umatrix-col-cell">
                <span class="umatrix-cell-val">${esc(r.baselineVal)}</span>
                <span class="umatrix-cell-sub">${esc(r.baselineName)}</span>
              </td>
              <td class="umatrix-col-metric">
                <span class="umatrix-delta is-good">${esc(r.speedup)}</span>
                <span class="umatrix-pair">vs ${esc(r.baselineName)}</span>
              </td>
            </tr>${renderDrawer({
              slug: r.slug,
              colSpan: 5,
              open,
              summary: r.summary,
              sourcePath: r.sourcePath,
              sourceLabel: r.sourcePath.split('/').pop() ?? r.sourcePath,
              reproduceCmd: r.reproduceCmd,
              telemetry: r.telemetry,
            })}`;
          })
          .join(''),
    )
    .join('');

  return `<section class="umatrix-section" id="numeric" data-bench-panel="numeric">
    <div class="umatrix-section-head">
      <h2>Numeric, SMT &amp; Metal GPU verification</h2>
      <p>Exact Rational BFS, unbounded LIRA proofs vs. Dafny, IEEE-754 f32 vs. CBMC, and bit-packed Metal GPU search.</p>
    </div>
    <div class="umatrix-wrap">
      <table class="umatrix-table">
        <thead>
          <tr>
            <th>Workload</th>
            <th class="is-num">States / Scope</th>
            <th class="is-spock">Spock</th>
            <th>Baseline</th>
            <th>Speedup</th>
          </tr>
        </thead>
        <tbody>${body}</tbody>
      </table>
    </div>
  </section>`;
}

export function benchmarksPage(openSlug?: string): string {
  const effectiveOpen = openSlug && isKnownBenchmarkSlug(openSlug) ? openSlug : undefined;

  const head = pageHead({
    id: 'bench-title',
    title: 'Benchmarks',
    lede: `Spock v${esc(MATRIX.version)} vs. ttla, warpspec, manyan, everystate, TLC, Quint, Dafny, and CBMC. Click any row for live RSS memory, worker scaling, throughput, and repro commands.`,
  });

  const tabs = pillBar({
    ariaLabel: 'Benchmark category',
    items: [
      { label: 'All', active: true, dataAttr: 'data-bench-tab="all"' },
      { label: '158-Spec Arena', dataAttr: 'data-bench-tab="arena"' },
      { label: 'Model Checkers', dataAttr: 'data-bench-tab="checkers"' },
      { label: 'Unbounded Proofs', dataAttr: 'data-bench-tab="proofs"' },
      { label: 'Numeric & GPU', dataAttr: 'data-bench-tab="numeric"' },
    ],
  });

  const body = pageBand(
    `${head}
    ${tabs}
    ${renderArenaTable(effectiveOpen)}
    ${renderCheckerMatrix(effectiveOpen)}
    ${renderProofsSection(effectiveOpen)}
    ${renderNumericSection(effectiveOpen)}`,
    { className: 'umatrix-page', attrs: 'data-benchmarks-root="1"' },
  );

  return pageShell({
    active: 'benchmarks',
    title: effectiveOpen ? `Benchmarks · ${effectiveOpen} — spock` : 'Benchmarks — spock',
    ogUrl: effectiveOpen
      ? `https://spock.leostera.dev/benchmarks/${effectiveOpen}`
      : 'https://spock.leostera.dev/benchmarks',
    description:
      'Spock v0.18 benchmarks: #1 on the 158 Real-Specs TLA+ Arena (21.33 s auto, 89.23 s 1w), live memory & worker scaling telemetry, up to 562M exact states on Metal GPU.',
    body,
  });
}
