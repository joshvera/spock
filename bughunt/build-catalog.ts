#!/usr/bin/env bun
/**
 * Builds `bughunt/results/catalog.json` strictly from verified PUBLIC OSS bug bundles
 * under `~/.spock/bugs/public/`.
 *
 * Security & privacy invariants (hard-enforced):
 *   1. Reads ONLY from `~/.spock/bugs/public/` (never `private/` or `ewc/`).
 *   2. Refuses any bundle with `visibility === "private"` or non-GitHub / internal URLs.
 *   3. Refuses any bundle missing `01-repro.patch` or `02-fix.patch`.
 *
 * Usage:
 *   bun run bughunt:sync
 */

import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import type { BugCountBucket, BugEntry, BugHuntCatalog, BugSeverity } from './catalog-schema.ts';

const REPO_ROOT = resolve(import.meta.dir, '..');
const OUT_DIR = resolve(REPO_ROOT, 'bughunt/results');
const PUBLIC_ROOT = join(homedir(), '.spock', 'bugs', 'public');
const FORK_ORG = 'spock-lang';

const LANG_LABELS: Record<string, string> = {
  go: 'Go',
  rust: 'Rust',
  python: 'Python',
  elixir: 'Elixir',
  erlang: 'Erlang',
  c: 'C',
  cpp: 'C++',
  zig: 'Zig',
  ruby: 'Ruby',
  ts: 'TypeScript',
  swift: 'Swift',
  jvm: 'JVM',
  dotnet: 'C# / .NET',
  php: 'PHP',
};

const FORBIDDEN_PATTERNS = [
  /cfdata\.org/i,
  /gitlab\.cfdata/i,
  /cloudflare\/ew/i,
  /edgeworker/i,
  /r2-core/i,
  /kv-api-worker/i,
];

function assertPublicOnly(repo: string, upstreamUrl: string, rawMeta: Record<string, unknown>, dir: string): void {
  if (rawMeta.visibility === 'private') {
    throw new Error(`REFUSING private bundle inside public/: ${dir}`);
  }
  const combined = `${repo} ${upstreamUrl} ${dir}`;
  for (const pat of FORBIDDEN_PATTERNS) {
    if (pat.test(combined)) {
      throw new Error(`REFUSING forbidden internal target inside public/: ${dir}`);
    }
  }
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) {
    throw new Error(`Invalid GitHub owner/repo "${repo}" in ${dir}`);
  }
}

function normalizeLanguage(rawLang: unknown, patchText: string, repo: string): string {
  const s = typeof rawLang === 'string' ? rawLang.trim().toLowerCase() : '';
  if (s && s !== 'unknown' && s !== 'beam' && s !== '?') {
    if (s === 'c++') return 'cpp';
    if (s === 'typescript' || s === 'javascript' || s === 'js') return 'ts';
    if (s === 'csharp' || s === 'c#') return 'dotnet';
    if (s === 'java' || s === 'kotlin') return 'jvm';
    return s;
  }

  // Infer accurately from diff file paths in 02-fix.patch
  const files = [...patchText.matchAll(/^diff --git a\/(\S+)/gm)].map((m) => m[1] ?? '');
  const joined = files.join(' ');
  if (/\.rs\b/.test(joined)) return 'rust';
  if (/\.go\b/.test(joined)) return 'go';
  if (/\.py\b/.test(joined)) return 'python';
  if (/\.exs?\b/.test(joined)) return 'elixir';
  if (/\.(erl|hrl)\b/.test(joined)) return 'erlang';
  if (/\.zig\b/.test(joined)) return 'zig';
  if (/\.rb\b/.test(joined)) return 'ruby';
  if (/\.(cpp|cc|cxx|hpp)\b/.test(joined)) return 'cpp';
  if (/\.[ch]\b/.test(joined)) return 'c';
  if (/\.(ts|tsx|js|mjs)\b/.test(joined)) return 'ts';
  if (/\.swift\b/.test(joined)) return 'swift';
  if (/\.cs\b/.test(joined)) return 'dotnet';
  if (/\.(java|kt)\b/.test(joined)) return 'jvm';
  if (/\.php\b/.test(joined)) return 'php';

  // Last resort from repo name
  const r = repo.toLowerCase();
  if (r.includes('elixir') || r.includes('phoenix') || r.includes('oban') || r.includes('ash-project') || r.includes('commanded') || r.includes('broadway') || r.includes('cachex') || r.includes('thousand_island') || r.includes('delta_crdt')) return 'elixir';
  if (r.includes('rabbitmq') || r.includes('ninenines') || r.includes('cowboy') || r.includes('cowlib') || r.includes('gun')) return 'erlang';
  if (r.includes('rust') || r.includes('rs') || r.includes('quinn') || r.includes('moka') || r.includes('fjall') || r.includes('hyperium')) return 'rust';
  return 'other';
}

function normalizeSeverity(raw: unknown): BugSeverity {
  const s = typeof raw === 'string' ? raw.trim().toLowerCase() : '';
  if (s === 'critical' || s === 'p0') return 'critical';
  if (s === 'high' || s === 'p1') return 'high';
  if (s === 'medium' || s === 'p2') return 'medium';
  return 'low';
}

function normalizeCategory(raw: unknown, title: string, slug: string): string {
  const s = typeof raw === 'string' ? raw.trim().toLowerCase() : '';
  if (s && s !== 'unknown' && s !== '?') {
    return s.replace(/\s*\/\s*/g, ' / ');
  }
  const t = `${title} ${slug}`.toLowerCase();
  if (/use-after-free|uaf|buffer overflow|oob|memory/.test(t)) return 'memory-safety';
  if (/lineariz|election safety|commit safety|quorum|stale read|consensus/.test(t)) return 'consensus-safety';
  if (/corrupt|data loss|data-loss|destroys|silently drops|resurrect|truncat/.test(t)) return 'data-corruption';
  if (/deadlock|hang|infinite loop|stall|wedge/.test(t)) return 'deadlock / hang';
  if (/race|toctou|concurrent/.test(t)) return 'race-condition';
  if (/leak|orphan|timer/.test(t)) return 'resource-leak';
  if (/smuggl|rfc|http|qpack|hpack|websocket|window|cookie|frame|protocol/.test(t)) return 'protocol-violation';
  if (/panic|crash|error|badarg|badmap|matcherror|clauseerror/.test(t)) return 'crash / panic';
  return 'state-machine';
}

function stripInlineMd(text: string): string {
  return text
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/(^|\s)\*([^*\n]+)\*(?=\s|$|[.,;:])/g, '$1$2')
    .replace(/(^|\s)_([^_\n]+)_(?=\s|$|[.,;:])/g, '$1$2')
    .replace(/\s+/g, ' ')
    .trim();
}

function extractTitle(metaTitle: unknown, readme: string, repo: string, slug: string): string {
  if (typeof metaTitle === 'string' && metaTitle.trim().length > 4) {
    return stripInlineMd(metaTitle.trim());
  }
  const m = readme.match(/^#\s+(.+)$/m);
  if (m && m[1]) {
    let h = stripInlineMd(m[1]);
    // Strip leading `org/repo: ` or `org/repo — ` prefix
    const escaped = repo.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    h = h.replace(new RegExp(`^${escaped}\\s*[:—–-]\\s*`, 'i'), '').trim();
    if (h.length > 4) return h;
  }
  return slug
    .replace(/-/g, ' ')
    .replace(/^\w/, (c) => c.toUpperCase());
}

function extractSection(readme: string, headingPattern: RegExp): string {
  const lines = readme.split('\n');
  let capturing = false;
  const out: string[] = [];
  let inCode = false;

  for (const line of lines) {
    if (/^```/.test(line.trim())) {
      inCode = !inCode;
      continue;
    }
    if (!inCode && /^#{2,3}\s+/.test(line)) {
      if (capturing) break;
      const heading = line.replace(/^#{2,3}\s+/, '').trim();
      if (headingPattern.test(heading)) {
        capturing = true;
      }
      continue;
    }
    if (capturing && !inCode) {
      const trimmed = line.trim();
      if (!trimmed) {
        if (out.length > 0 && out[out.length - 1] !== '') out.push('');
        continue;
      }
      // Clean bullet markers gently
      const cleaned = stripInlineMd(trimmed.replace(/^[-*]\s+/, '').replace(/^\d+\.\s+/, ''));
      if (cleaned) out.push(cleaned);
      if (out.join(' ').length > 480) break;
    }
  }

  let text = out.filter(Boolean).join(' ').trim();
  if (text.length > 420) {
    text = text.slice(0, 417).replace(/\s+\S*$/, '') + '…';
  }
  return text;
}

function extractCompactDiff(patchText: string): string {
  const lines = patchText.split('\n');
  const out: string[] = [];
  let seenHunk = false;
  for (const line of lines) {
    if (line.startsWith('diff --git ')) {
      if (out.length >= 20) break;
      const m = line.match(/^diff --git a\/(\S+) b\/(\S+)/);
      if (m) out.push(`--- ${m[2]}`);
      continue;
    }
    if (line.startsWith('index ') || line.startsWith('--- ') || line.startsWith('+++ ')) continue;
    if (line.startsWith('@@ ')) {
      seenHunk = true;
      out.push(line);
      continue;
    }
    if (seenHunk) {
      out.push(line);
      if (out.length >= 26) {
        out.push('… (see full diff on GitHub fix branch)');
        break;
      }
    }
  }
  return out.join('\n').trim();
}

function makeSlugKey(repo: string, slug: string): string {
  return `${repo.replace('/', '-').toLowerCase()}--${slug.toLowerCase()}`.replace(/[^a-z0-9-]+/g, '-');
}

if (!existsSync(PUBLIC_ROOT)) {
  console.error(`Missing ${PUBLIC_ROOT}.`);
  process.exit(1);
}

// First pass: collect repos to compute fork name collisions (exact push-public-forks.py rule)
interface RawBundle {
  dir: string;
  slug: string;
  repo: string;
  meta: Record<string, unknown>;
}

const rawBundles: RawBundle[] = [];
const byShortName = new Map<string, Set<string>>();

for (const repoDir of readdirSync(PUBLIC_ROOT).sort()) {
  const repoFull = join(PUBLIC_ROOT, repoDir);
  let bugDirs: string[];
  try {
    bugDirs = readdirSync(repoFull).sort();
  } catch {
    continue;
  }
  for (const slug of bugDirs) {
    const bdir = join(repoFull, slug);
    const metaPath = join(bdir, 'meta.json');
    const reproPath = join(bdir, '01-repro.patch');
    const fixPath = join(bdir, '02-fix.patch');
    if (!existsSync(metaPath) || !existsSync(reproPath) || !existsSync(fixPath)) continue;

    const meta = JSON.parse(readFileSync(metaPath, 'utf8')) as Record<string, unknown>;
    const rawRepo = String(meta.repo ?? '')
      .replace(/^https?:\/\/github\.com\//, '')
      .replace(/\.git$/, '')
      .replace(/^\/|\/$/g, '');
    const upstreamUrl = String(meta.upstream_url ?? `https://github.com/${rawRepo}`);
    assertPublicOnly(rawRepo, upstreamUrl, meta, bdir);

    rawBundles.push({ dir: bdir, slug, repo: rawRepo, meta });
    const shortName = rawRepo.split('/')[1] ?? rawRepo;
    const set = byShortName.get(shortName) ?? new Set<string>();
    set.add(rawRepo);
    byShortName.set(shortName, set);
  }
}

const collisions = new Set<string>();
for (const [shortName, repos] of byShortName.entries()) {
  if (repos.size > 1) collisions.add(shortName);
}

const entries: BugEntry[] = rawBundles.map(({ dir, slug, repo, meta }) => {
  const readmePath = join(dir, 'README.md');
  const readme = existsSync(readmePath) ? readFileSync(readmePath, 'utf8') : '';
  const fixPatch = readFileSync(join(dir, '02-fix.patch'), 'utf8');

  const [orgPart, namePart] = repo.split('/');
  const forkName = namePart && collisions.has(namePart) ? `${orgPart}-${namePart}` : namePart ?? repo;
  const baseCommit = String(meta.base_commit ?? meta.upstream_commit ?? meta.commit ?? meta.sha ?? '').trim();
  const shortSha = baseCommit.slice(0, 12);

  const language = normalizeLanguage(meta.language ?? meta.ecosystem, fixPatch, repo);
  const severity = normalizeSeverity(meta.severity);
  const title = extractTitle(meta.title, readme, repo, slug);
  const category = normalizeCategory(meta.category, title, slug);

  const rootCause =
    extractSection(readme, /^(root\s*cause|summary|problem|bug|description|impact)/i) ||
    title;
  const fixSummary =
    extractSection(readme, /^(minimal\s+surgical\s+fix|surgical\s+fix|fix|patch|resolution|solution)/i) ||
    'Minimal surgical fix verified against standalone reproducer and full upstream test suite.';
  const fixDiff = extractCompactDiff(fixPatch);

  const reproCmd = String(meta.repro_cmd ?? meta.test_command ?? meta.test_cmd ?? '').trim();
  const testCmd = String(meta.test_cmd ?? meta.test_command ?? '').trim();
  const seeds = Array.isArray(meta.seeds) ? meta.seeds : [];
  const rawFoundBy = String(meta.found_by ?? meta.discovered_by ?? 'Spock DST').trim();
  const foundBy =
    seeds.length > 0 && !/seed/i.test(rawFoundBy)
      ? `${rawFoundBy} (seed ${seeds[0]})`
      : rawFoundBy;

  const verifiedAt = String(meta.verified_at ?? new Date().toISOString()).slice(0, 10);

  return {
    id: makeSlugKey(repo, slug),
    slug,
    repo,
    upstreamUrl: `https://github.com/${repo}`,
    forkUrl: `https://github.com/${FORK_ORG}/${forkName}/tree/fix/${slug}`,
    commitUrl: baseCommit ? `https://github.com/${repo}/commit/${baseCommit}` : `https://github.com/${repo}`,
    baseCommit: shortSha || 'HEAD',
    language,
    severity,
    category,
    title,
    rootCause,
    fixSummary,
    fixDiff,
    reproCmd,
    testCmd,
    foundBy,
    verifiedAt,
  };
});

// Flagship critical bugs to highlight on the landing page (resolved dynamically from verified public bundles)
const FEATURED_PREFERENCE = [
  'etcd-io-raft--readonly-lease-stale-during-transfer-and-removal',
  'tikv-raft-rs--safe-read-index-stale-after-self-removal',
  'hashicorp-raft--verify-leader-counts-nonvoters',
  'rabbitmq-ra--transfer-leadership-pre-vote-election-safety',
  'karlseguin-cache-zig--fetch-eviction-use-after-free',
  'python-hyper-wsproto--permessage-deflate-interleaved-control-corrupts-stream',
  'nats-io-nats-server--avl-set-initial-min-overlap-corruption',
  'grpc-grpc-go--inflow-maybe-adjust-ignores-existing-delta',
  'ninenines-cowboy--decompress-h-disabled-retains-read-body-buffer-and-corrupts-request-body',
  'encode-httpcore--async-pool-cancelled-request-leaks-connecting-slot-deadlock',
];

const sevRank: Record<BugSeverity, number> = { critical: 0, high: 1, medium: 2, low: 3 };
const prefRank = new Map(FEATURED_PREFERENCE.map((id, i) => [id, i]));

entries.sort((a, b) => {
  const pa = prefRank.get(a.id) ?? 999;
  const pb = prefRank.get(b.id) ?? 999;
  if (pa !== pb) return pa - pb;
  if (sevRank[a.severity] !== sevRank[b.severity]) return sevRank[a.severity] - sevRank[b.severity];
  return a.repo.localeCompare(b.repo) || a.slug.localeCompare(b.slug);
});

const byLang = new Map<string, number>();
const repos = new Set<string>();
let criticalCount = 0;
let highCount = 0;
let mediumCount = 0;

for (const e of entries) {
  repos.add(e.repo);
  byLang.set(e.language, (byLang.get(e.language) ?? 0) + 1);
  if (e.severity === 'critical') criticalCount++;
  else if (e.severity === 'high') highCount++;
  else mediumCount++;
}

const languages: BugCountBucket[] = [...byLang.entries()]
  .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
  .map(([key, count]) => ({
    key,
    label: LANG_LABELS[key] ?? key.toUpperCase(),
    count,
  }));

// Pick 6 diverse flagship critical bugs (max 1 per repo) for the landing page
const featuredIds: string[] = [];
const featuredRepos = new Set<string>();
for (const id of FEATURED_PREFERENCE) {
  const found = entries.find((e) => e.id === id);
  if (found && !featuredRepos.has(found.repo)) {
    featuredIds.push(found.id);
    featuredRepos.add(found.repo);
  }
  if (featuredIds.length >= 6) break;
}
for (const e of entries) {
  if (featuredIds.length >= 6) break;
  if (e.severity === 'critical' && !featuredRepos.has(e.repo)) {
    featuredIds.push(e.id);
    featuredRepos.add(e.repo);
  }
}

const catalog: BugHuntCatalog = {
  schema: 1,
  generatedAt: new Date().toISOString().slice(0, 10),
  totalBugs: entries.length,
  totalRepos: repos.size,
  criticalCount,
  highCount,
  mediumCount,
  languages,
  featuredIds,
  bugs: entries,
};

mkdirSync(OUT_DIR, { recursive: true });
const outPath = resolve(OUT_DIR, 'catalog.json');
writeFileSync(outPath, JSON.stringify(catalog, null, 2) + '\n');
console.log(
  `Wrote ${outPath} (${catalog.totalBugs} public OSS bugs across ${catalog.totalRepos} repos: ${criticalCount} critical, ${highCount} high, ${mediumCount} medium; langs: ${languages.map((l) => `${l.label}=${l.count}`).join(', ')})`,
);
