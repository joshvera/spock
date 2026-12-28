import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { OUT, render } from '../scripts/examples.ts';
import { EXAMPLES } from '../src/try/examples.ts';
import { fastestRun, featuredGroup, heroTabs, verifiedTime } from '../../../bench/featured/results.ts';
import { heroBenchChart } from '../src/results.ts';
import { handle } from '../src/worker.ts';
import { paint } from '../src/sessions.ts';

describe('spock.leostera.dev worker', () => {
  test('book and playground color exists without matching identifier prefixes', () => {
    expect(paint('exists n: 0..=2 { n == 1 }', 'editor')).toContain('<span class="k">exists</span>');
    const source = readFileSync(resolve(import.meta.dir, '../public/try/play.js'), 'utf8');
    const pattern = source.match(/const KEYWORDS =\n\s*\/(.+)\/g;/)?.[1];
    expect(pattern).toBeDefined();
    const keywords = new RegExp(pattern!, 'g');
    expect('exists'.match(keywords)).toEqual(['exists']);
    expect('exists_in_name'.match(keywords)).toBeNull();
  });
  test('serves landing page HTML with strict CSP', async () => {
    const res = handle(new Request('https://spock.leostera.dev/'));
    expect(res).not.toBeNull();
    expect(res!.status).toBe(200);
    expect(res!.headers.get('content-type')).toContain('text/html');
    expect(res!.headers.get('content-security-policy')).toContain("default-src 'none'");
    const html = await res!.text();
    expect(html).toContain('<h1 id="title">Spock is a <em class="hero-accent">fast</em> formal verification toolkit for agents.</h1>');
    expect(html).toContain('The fastest loop from idea to correct programs');
    expect(html).toContain('How Spock compares');
    expect(html).toContain('LemmaScript');
    expect(html).not.toContain('id="integrations"');
    expect(html).not.toContain('id="speed"');
    expect(html).not.toContain('id="proofs"');
    expect(html).toContain('href="/favicon.svg"');
    expect(html).toContain('src="/spock.svg"');
    expect(html).toContain('src="/logos/vitest.svg"');
    expect(html).toContain('src="/logos/rust.svg"');
    expect(html).toContain('manyan');
    expect(html).toContain('Quint');
    expect(html).toContain('everystate');
    expect(html).toContain('warpspec');
    expect(html).toContain('data-bench-replay');
    expect(html).toContain('href="/book"');
    expect(html).toContain('href="/install.md">install.md</a>');
    expect(html).toContain('data-copy="Fetch and follow the instructions at https://spock.leostera.dev/install.md to set up spock in this project."');
    expect(html).not.toContain('/llms.txt');
    expect(html).toContain('/paper.pdf');
    expect(html).toContain('/typed-tla.pdf');
  });

  test('serves the install guide as Markdown', async () => {
    const res = handle(new Request('https://spock.leostera.dev/install.md'));
    expect(res).not.toBeNull();
    expect(res!.status).toBe(200);
    expect(res!.headers.get('content-type')).toBe('text/markdown; charset=utf-8');
    expect(res!.headers.get('x-content-type-options')).toBe('nosniff');
    const txt = await res!.text();
    expect(txt).toContain('spock skill');
    expect(txt).toContain('spock_trace');
    expect(txt).toContain('vitest-spock');
    // The example reads the post-state from the system rather than scripting the expected trace.
    expect(txt).toContain('action: "cancel", args: [], state: { free: stock.free, held: stock.held }');
    expect(txt).toContain('requireAllFields: true');
    expect(txt).toContain('requireFields');
    // Agents install or upgrade to the latest release, never keep whatever is installed.
    expect(txt).toContain('releases/latest');
    expect(txt).toContain('install.sh | sh');
    expect(txt).toContain('install.sh | SPOCK_CUDA=1 sh');
    expect(txt).toContain('checked on CUDA GPU');
    expect(txt).toContain('spock-cli@latest');
    expect(txt).not.toMatch(/\(v0\.\d+\)/);
  });

  test('project onboarding uses spec/ with bare and explicit commands', async () => {
    const guide = await handle(new Request('https://spock.leostera.dev/install.md'))!.text();
    const workflow = guide.slice(guide.indexOf('## Workflow in a project'));
    expect(workflow).toContain('spec/<protocol>.spock');
    for (const command of [
      'spock spec/',
      'spock check spec/protocol.spock --model small',
      'spock check --gpu spec/protocol.spock --model large',
      'spock prove spec/protocol.spock --model any_n --triage-depth 6',
      'spock check spec/protocol.spock --model any_n --symbolic --depth 8',
    ]) expect(workflow).toContain(command);
    expect(workflow).not.toContain('specs/');
    expect(workflow).toContain('Bare `spock` is `spock check` with the same arguments and defaults to `./spec`');
    expect(workflow).toContain('each model\'s `expect`');
  });

  test('the install guide covers 0.14.0 and preserves the 0.13.0 migration boundary', async () => {
    const guide = await handle(new Request('https://spock.leostera.dev/install.md'))!.text();
    const release = guide.indexOf('## New in Spock 0.14.0');
    expect(release).toBeGreaterThan(guide.indexOf('## Keep verifying'));
    expect(guide).not.toContain('unreleased');
    expect(guide).toContain('In 0.14.0 these grade each model\'s `expect`');
    const section = guide.slice(release).replace(/\s+/g, ' ');
    for (const fact of [
      'These features shipped in 0.14.0.',
      'https://github.com/leostera/spock/blob/main/docs/migration.md',
      '`exists x: T { .. }` is the Boolean "there is" quantifier.',
      '0.14.0 rejects it in a `Bool` expression',
      '`any p: Proc { self.a(p), self.b(p) }` takes either step for each `p`',
      '0.13.0 has no `exists`',
      'including zero',
      'a negative value is an error, never clamped or wrapped',
      'checked signed 64-bit integer, so overflow is an error',
      '`spock prove` and `--symbolic` treat it as unbounded',
      '`--root DIR` if given, else the entry file\'s nearest ancestor directory named `spec`, else the entry file\'s own directory',
      'import cycles are errors',
      'one total `--workers N` budget',
      'Each model is graded against its `expect`, `ok` by default.',
      '`--quiet` prints `.` or `E` per model',
      '`--ignore-expect` gives raw actual-outcome exits',
      'one report per model as JSON lines, with `expected`, `expectation_matched` and `passed`',
      '`spock test` is removed: run `spock check` with the same arguments.',
      'Bare `spock` is `spock check` with the same arguments.',
      'It counts obligations, never states',
      'A consecution CTI never matches `expect = invariant(..)`',
      'A matching initiation failure is a reachable violation',
      'variants are vertical',
      '`spock init [DIR]`',
      '`[check].max_distinct`',
      '`[check].gpu = true`',
      '`spock lsp`',
      'not on the Marketplace',
      'Go, pytest, Jest, Ruby, Elixir, Erlang, Gleam, Kotlin, C# and Swift',
      'unpublished examples, not new integration packages',
    ]) expect(section).toContain(fact);
    expect(guide).toContain('spock trace gen FILE --model NAME');
    expect(guide).toContain('spock test');
  });

  test('setup asks before starting a spec-driven bug hunt and preserves proof boundaries', async () => {
    const guide = await handle(new Request('https://spock.leostera.dev/install.md'))!.text();
    const consent = guide.indexOf('## Choose how far to go');
    const workflow = guide.indexOf('## Workflow in a project');
    expect(consent).toBeGreaterThan(guide.indexOf('## Learn the language'));
    expect(workflow).toBeGreaterThan(consent);
    expect(guide).toContain('Do you want just the setup, or a spec-driven bug hunt?');
    expect(guide).toContain('wait for the answer');
    expect(guide).toContain('If the user wants **setup only**, stop');
    expect(guide).toContain('The opt-in does not authorize production access');
    for (const step of [
      'Map the promised behavior', 'Challenge the design', 'Drive the real implementation',
      'Turn a discrepancy into a test', 'Repair and replay', 'Prove what can be proved',
      'Repeat within the agreed scope',
    ]) expect(guide).toContain(step);
    expect(guide).toContain('A regression test must fail before the fix and pass after it.');
    expect(guide).toContain("a matching finite prefix alone doesn't establish completion");
    expect(guide).toContain("a proof of the model isn't a proof");
    expect(guide).toContain('obligations as not checked, not passes.');
  });

  test('old setup prompts redirect to the read-only install guide', async () => {
    const origin = 'https://spock.leostera.dev';
    for (const method of ['GET', 'HEAD']) {
      const moved = handle(new Request(origin + '/llms.txt', { method }))!;
      expect(moved.status).toBe(308);
      expect(moved.headers.get('location')).toBe('/install.md');
      expect(await moved.text()).toBe('');
    }
    const head = handle(new Request(origin + '/install.md', { method: 'HEAD' }))!;
    expect(head.status).toBe(200);
    expect(head.headers.get('content-type')).toBe('text/markdown; charset=utf-8');
    expect(await head.text()).toBe('');
    for (const path of ['/install.md', '/llms.txt']) {
      const post = handle(new Request(origin + path, { method: 'POST' }))!;
      expect(post.status).toBe(405);
      expect(post.headers.get('allow')).toBe('GET, HEAD');
    }
  });

  test('serves the playground at /try, which may compile wasm and start a worker', async () => {
    const res = handle(new Request('https://spock.leostera.dev/try'));
    expect(res!.status).toBe(200);
    const csp = res!.headers.get('content-security-policy')!;
    expect(csp).toContain("script-src 'self' 'wasm-unsafe-eval'");
    expect(csp).toContain("worker-src 'self'");
    expect(csp).toContain("connect-src 'self'");
    expect(csp).not.toContain('unsafe-inline');
    const html = await res!.text();
    expect(html).toContain('<script type="module" src="/try/play.js"></script>');
    // The first example is in the editor before any script runs, escaped.
    const first = EXAMPLES[0]!;
    expect(html).toContain(first.source.slice(0, 60).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;'));
    // The examples' JSON can't close its script element early.
    const json = /<script type="application\/json" id="examples">([^]*?)<\/script>/.exec(html)![1]!;
    expect(JSON.parse(json)).toEqual(EXAMPLES);
    expect(handle(new Request('https://spock.leostera.dev/try/'))!.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/try/play.js'))).toBeNull();
    expect(handle(new Request('https://spock.leostera.dev/try', { method: 'POST' }))!.status).toBe(405);
  });

  test('the landing page links to learn, features, research, benchmarks, changelog, book, and playground', async () => {
    const html = await handle(new Request('https://spock.leostera.dev/'))!.text();
    expect(html).toContain('href="/learn"');
    expect(html).toContain('href="/features"');
    expect(html).toContain('href="/research"');
    expect(html).toContain('href="/benchmarks"');
    expect(html).toContain('href="/changelog"');
    expect(html).toContain('href="/book"');
    expect(html).toContain('href="/try"');
  });

  test('serves /changelog index and /changelog/:slug release blog posts with strict CSP', async () => {
    const idx = handle(new Request('https://spock.leostera.dev/changelog'));
    expect(idx?.status).toBe(200);
    expect(idx?.headers.get('content-security-policy')).toContain("default-src 'none'");
    const idxHtml = await idx!.text();
    expect(idxHtml).toContain('<h1 id="changelog-title">Changelog</h1>');
    for (const slug of ['v0.21', 'v0.20', 'v0.19', 'v0.18', 'v0.17', 'v0.16', 'v0.15', 'v0.14', 'v0.13']) {
      expect(idxHtml).toContain(`id="${slug}"`);
      expect(idxHtml).toContain(`href="/changelog/${slug}"`);
      const postRes = handle(new Request(`https://spock.leostera.dev/changelog/${slug}`));
      expect(postRes?.status).toBe(200);
      expect(postRes?.headers.get('content-security-policy')).toContain("default-src 'none'");
      const postHtml = await postRes!.text();
      expect(postHtml).toContain('<h1 id="post-title">');
      expect(postHtml).not.toContain('← All releases');
      expect(handle(new Request(`https://spock.leostera.dev/changelog/${slug}/`))?.status).toBe(301);
      expect(handle(new Request(`https://spock.leostera.dev/changelog/${slug}.0`))?.status).toBe(301);
    }

    const v21Html = await handle(new Request('https://spock.leostera.dev/changelog/v0.21'))!.text();
    expect(v21Html).toContain('<h1 id="post-title">Who broke the contract?</h1>');
    expect(v21Html).toContain('https://spock.leostera.dev/og/v0.21.png');
    expect(v21Html).toContain('compare/v0.20.0...v0.21.0');
    expect(v21Html).toContain('debit(2, 1)');
    expect(v21Html).not.toContain('\u0000SLOT');

    const v20Html = await handle(new Request('https://spock.leostera.dev/changelog/v0.20'))!.text();
    expect(v20Html).toContain('<h1 id="post-title">What if both sides break their promises?</h1>');
    expect(idxHtml).toContain('Catch the moment your client and server both break their promises');
    expect(v20Html).not.toContain('\u0000SLOT');
    expect(v20Html).not.toContain('TLC refuses');
    expect(v20Html).not.toContain('choice.spock --model refinement --symbolic');
    for (const needle of [
      'RFD0027',
      'guarantees',
      'exists_var',
      'forall_var',
      'after(',
      'hiding',
      '74 Lean 4 theorems',
      'TypedTLA/TemporalOps.lean',
      'promises.spock --model implication',
      'promises.spock --model contract',
      'choice.spock --model refinement',
      'choice.spock --model hidden_changes',
      'finite, enumerable domains',
      'but not <code>exists_var</code> or <code>refines ... hiding</code>',
      'not an unbounded proof',
      'clauses unchecked',
      'Use the explicit checker for that refinement',
      'Josh Vera',
      'https://github.com/joshvera',
      '#81–#89',
      'i64::MIN',
      'TypeOK',
    ]) expect(v20Html).toContain(needle);

    const v19Html = await handle(new Request('https://spock.leostera.dev/changelog/v0.19'))!.text();
    for (const needle of [
      'CDCL(T)',
      'proof certificates',
      'Metal GPU LTL liveness engine',
      '46 Lean 4 theorems',
      '--auto-symmetry',
      'RFD0026',
      'spock upgrade',
      '--max-hidden',
      '--require-terminal',
      '--observe-fields',
      'bunkerd',
      'TraceSession',
    ]) expect(v19Html).toContain(needle);
    expect(v19Html.toLowerCase()).not.toContain('spock cloud');
    expect(v19Html.toLowerCase()).not.toContain('p2p mesh');

    const v16Html = await handle(new Request('https://spock.leostera.dev/changelog/v0.16'))!.text();
    expect(v16Html).toContain(
      '<h1 id="post-title">Faster Metal search, automatic state reduction, and better spec composition</h1>',
    );
    for (const needle of [
      'MTLBinaryArchive',
      'https://x.com/praveenperera',
      'https://github.com/praveenperera/warpspec',
      'TwoPhase (9 RMs)',
      '136 ms',
      'TCommit (14 RMs)',
      '88 ms',
      'EWD426 TokenRing',
      '115 ms',
      'Cone-of-Influence',
      'Partial-Order Reduction',
      'TypedTLA/COI.lean',
      'TypedTLA/POR.lean',
      'data-viz="coi"',
      '/changelog-viz.js',
      'turmoil',
      'tear_spock',
      'tear-spock',
      '--json-out',
      '--exact',
    ]) expect(v16Html).toContain(needle);

    expect(handle(new Request('https://spock.leostera.dev/changelog/'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/changelog', { method: 'POST' }))?.status).toBe(405);
    expect(handle(new Request('https://spock.leostera.dev/changelog/v0.16', { method: 'POST' }))?.status).toBe(405);
    expect(handle(new Request('https://spock.leostera.dev/changelog/v9.99'))?.status).toBe(404);
  });

  test('serves /learn hub with strict CSP, playground, guide, and /compare links', async () => {
    const res = handle(new Request('https://spock.leostera.dev/learn'));
    expect(res?.status).toBe(200);
    expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
    const html = await res!.text();
    expect(html).toContain('<h1 id="learn-title">Learn Spock</h1>');
    expect(html.split('<footer')[0]).not.toContain('href="/book"');
    expect(html.split('<footer')[0]).not.toContain('The Little Checker');
    expect(html).toContain('href="/try"');
    expect(html).toContain('href="/install.md"');
    expect(html).toContain('href="/compare/tla"');
    expect(html).toContain('href="/compare/quint"');
    expect(html).toContain('href="/compare/lemmascript"');
    expect(handle(new Request('https://spock.leostera.dev/learn/'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/learn', { method: 'POST' }))?.status).toBe(405);
  });

  test('serves /benchmarks with strict CSP and unified rubric x engine matrix', async () => {
    const res = handle(new Request('https://spock.leostera.dev/benchmarks'));
    expect(res?.status).toBe(200);
    expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
    const html = await res!.text();
    expect(html).toContain('<h1 id="bench-title">Benchmarks</h1>');
    expect(html).toContain('umatrix-facts');
    expect(html).toContain('umatrix-plot-line');
    expect(html).toContain('umatrix-cell-na');
    expect(html).toContain('Live RSS across exploration');
    expect(html).not.toContain('2080 Ti');
    expect(html).not.toContain('v0.17');
    expect(html).not.toContain('Back to spock');
    expect(html).toContain('umatrix-row');
    expect(html).toContain('158 Real-Specs Arena');
    const deep = handle(new Request('https://spock.leostera.dev/benchmarks/arena-158-auto'));
    expect(deep?.status).toBe(200);
    expect(await deep!.text()).toContain('aria-expanded="true"');
    expect(handle(new Request('https://spock.leostera.dev/benchmarks/'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/benchmarks', { method: 'POST' }))?.status).toBe(405);
  });

  test('skips /bughunt route and enforces identical shared topbar across every page including /try and /book', async () => {
    expect(handle(new Request('https://spock.leostera.dev/bughunt'))).toBeNull();
    const routes = ['/', '/try', '/learn', '/features', '/benchmarks', '/research', '/changelog', '/compare', '/book'];
    for (const route of routes) {
      const res = handle(new Request(`https://spock.leostera.dev${route}`));
      expect(res?.status).toBe(200);
      const html = await res!.text();
      expect(html).toContain('<header class="topbar">');
      expect(html).toContain('<a href="/try"');
      expect(html).toContain('<a href="/learn"');
      expect(html).toContain('<a href="/features"');
      expect(html).toContain('<a href="/research"');
      expect(html).toContain('<a href="/benchmarks"');
      expect(html).toContain('<a href="/changelog"');
      expect(html).not.toContain('href="/bughunt"');
    }
  });

  test('serves /compare index and deep comparison pages (/compare/tla, /compare/quint, /compare/lemmascript)', async () => {
    for (const [route, needle] of [
      ['/compare', 'Compare Spock'],
      ['/compare/tla', 'Spock vs TLA+'],
      ['/compare/quint', 'Spock vs Quint'],
      ['/compare/lemmascript', 'Spock vs LemmaScript'],
    ] as const) {
      const res = handle(new Request(`https://spock.leostera.dev${route}`));
      expect(res?.status).toBe(200);
      expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
      const html = await res!.text();
      expect(html).toContain(needle);
      expect(handle(new Request(`https://spock.leostera.dev${route}/`))?.status).toBe(301);
      expect(handle(new Request(`https://spock.leostera.dev${route}`, { method: 'POST' }))?.status).toBe(405);
    }
    expect(handle(new Request('https://spock.leostera.dev/compare/tlaplus'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/compare/tlc'))?.status).toBe(301);

    const tlaHtml = await handle(new Request('https://spock.leostera.dev/compare/tla'))!.text();
    for (const needle of [
      'guarantees',
      '-+-&gt;',
      'exists_var',
      'forall_var',
      'refines ... hiding',
      'Apalache',
      'WarpSpec',
      'Everystate',
      '74 Lean 4 theorems',
      'TemporalOps.lean',
    ]) expect(tlaHtml).toContain(needle);

    const quintHtml = await handle(new Request('https://spock.leostera.dev/compare/quint'))!.text();
    for (const needle of ['guarantees', 'exists_var', 'forall_var', '74 theorems', 'TemporalOps.lean']) {
      expect(quintHtml).toContain(needle);
    }
  });

  test('serves /research with strict CSP, companion papers, BibTeX, and Lean 4 index', async () => {
    const res = handle(new Request('https://spock.leostera.dev/research'));
    expect(res?.status).toBe(200);
    expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
    const html = await res!.text();
    expect(html).toContain('<h1 id="research-title">Research</h1>');
    expect(html).toContain('/typed-tla.pdf');
    expect(html).toContain('/paper.pdf');
    expect(html).toContain('@techreport{ostera2026typedtla');
    expect(html).toContain('@techreport{ostera2026spock');
    expect(html).toContain('COI.lean');
    expect(html).toContain('POR.lean');
    expect(html).toContain('Probability.lean');
    expect(handle(new Request('https://spock.leostera.dev/research/'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/research', { method: 'POST' }))?.status).toBe(405);
  });

  test('serves /features with strict CSP and all Spock logics and engines', async () => {
    const res = handle(new Request('https://spock.leostera.dev/features'));
    expect(res?.status).toBe(200);
    expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
    const html = await res!.text();
    expect(html).toContain('<h1 id="features-title">Features &amp; Logics</h1>');
    for (const token of [
      'wrapping_add',
      'weakly_fair',
      'guarantees',
      'exists_var',
      'forall_var',
      'hiding',
      'TemporalOps.lean',
      '74 theorems',
      'once',
      'within',
      'possibly',
      'almost_surely',
      'inductive',
      'Cone-of-Influence',
      'Partial-Order Reduction',
      'vitest-spock',
      'tear-spock',
      'tear_spock',
      'turmoil',
    ]) expect(html).toContain(token);
    expect(html).toContain('class="feat-section" id="types"');
    expect(html).toContain('class="feat-section is-reversed" id="actions"');
    expect(html).toContain('<span class="feat-num">01</span>');
    expect(html).toContain('<span class="feat-num">10</span>');
    expect(html).toContain('<span class="feat-num">11</span>');
    expect(handle(new Request('https://spock.leostera.dev/features/'))?.status).toBe(301);
    expect(handle(new Request('https://spock.leostera.dev/features', { method: 'POST' }))?.status).toBe(405);
  });

  test('release example links lead to source files and book chapters, not playground inputs', async () => {
    const origin = 'https://spock.leostera.dev';
    const repo = 'https://github.com/leostera/spock';
    const html = await handle(new Request(`${origin}/features`))!.text();
    const guide = await handle(new Request(`${origin}/install.md`))!.text();
    expect(html).toContain('Spock 0.21.0 CLI');
    expect(guide).toContain('## Examples from Spock 0.21.0');
    expect(html).toContain(`href="${repo}/tree/v0.21.0/examples"`);
    expect(guide).toContain(`${repo}/tree/v0.21.0/examples`);

    for (const [file, chapter] of [
      ['recovery_routes.spock', 'paths-and-deadlines'],
      ['lease_deadline.spock', 'paths-and-deadlines'],
      ['signed_release.spock', 'history-at-joins'],
      ['retry_delivery.spock', 'chance-and-schedulers'],
      ['sequence_window.spock', 'machine-arithmetic'],
    ] as const) {
      const source = `${repo}/blob/v0.21.0/examples/${file}`;
      expect(html).toContain(`href="${source}"`);
      expect(guide).toContain(source);
      expect(readFileSync(resolve(import.meta.dir, '../../../examples', file), 'utf8').trim()).not.toBe('');
      expect(html).toContain(`href="/book/${chapter}"`);
      expect(guide).toContain(`${origin}/book/${chapter}`);
      expect(handle(new Request(`${origin}/book/${chapter}`))?.status).toBe(200);
      expect(EXAMPLES.some((example) => example.file.split('/').pop() === file)).toBe(false);
    }
  });

  test("the playground's examples are specs/ as they are now", () => {
    // If this fails, run `bun scripts/examples.ts`.
    expect(readFileSync(OUT, 'utf8')).toBe(render());
    expect(new Set(EXAMPLES.map((e) => e.id)).size).toBe(EXAMPLES.length);
    expect(EXAMPLES[0]!.source).not.toContain('&& self.not_committed();');
  });

  test('all pages share consistent shell, prose column width, strict CSP, and defined CSS tokens', async () => {
    const pages = ['/', '/learn', '/features', '/research', '/benchmarks', '/benchmarks/arena-158-auto', '/compare', '/changelog', '/changelog/v0.21', '/changelog/v0.20', '/changelog/v0.19', '/changelog/v0.18', '/changelog/v0.17', '/changelog/v0.16'];
    for (const path of pages) {
      const res = handle(new Request(`https://spock.leostera.dev${path}`));
      expect(res?.status).toBe(200);
      expect(res?.headers.get('content-security-policy')).toContain("default-src 'none'");
      const html = await res!.text();
      expect(html).toContain('media="(prefers-color-scheme: dark)"');
      expect(html).toContain('href="/fonts/bricolage.woff2"');
      expect(html).toContain('href="/changelog/v0.21"');
      expect(html).toContain('href="/changelog"');
      expect(html).not.toMatch(/ style=/);
    }
    for (const prosePath of ['/research', '/changelog', '/changelog/v0.21', '/changelog/v0.20', '/changelog/v0.19', '/changelog/v0.18', '/changelog/v0.17', '/changelog/v0.16']) {
      const html = await handle(new Request(`https://spock.leostera.dev${prosePath}`))!.text();
      expect(html).toContain('class="container col-prose"');
    }
    const css = readFileSync(resolve(import.meta.dir, '../public/site.css'), 'utf8');
    const defs = new Set([...css.matchAll(/(--[a-z0-9-]+)\s*:/g)].map((m) => m[1]!));
    const uses = [...new Set([...css.matchAll(/var\((--[a-z0-9-]+)\)/g)].map((m) => m[1]!))];
    expect(uses.filter((v) => !defs.has(v))).toEqual([]);
  });

  test('rejects POST with 405 and delegates static assets to ASSETS', () => {
    const post = handle(new Request('https://spock.leostera.dev/', { method: 'POST' }));
    expect(post?.status).toBe(405);
    expect(handle(new Request('https://spock.leostera.dev/site.css'))).toBeNull();
    expect(handle(new Request('https://spock.leostera.dev/install.sh'))).toBeNull();
  });

  test('install.sh checks SHA256SUMS.txt and targets leostera/spock', () => {
    const script = readFileSync(resolve(import.meta.dir, '../public/install.sh'), 'utf8');
    expect(script).toContain('leostera/spock');
    expect(script).toContain('SHA256SUMS.txt');
    expect(script).toContain('x86_64-unknown-linux-musl');
    expect(script).toContain('aarch64-apple-darwin');
  });

  test('all code samples across features, compare, changelog, and book are syntax-highlighted', async () => {
    const cases: readonly [string, readonly string[]][] = [
      ['/features', ['<span class="k">action</span>', '<span class="b">weakly_fair</span>', '<span class="t">u8</span>', '<span class="g">--gpu</span>']],
      ['/compare/tla', ['<span class="k">VARIABLES</span>', '<span class="b">\\in</span>', '<span class="k">action</span>', '<span class="t">RMState</span>']],
      ['/compare/quint', ['<span class="k">action</span>', '<span class="t">Set</span>', '<span class="f">tmCommit</span>']],
      ['/compare/lemmascript', ['<span class="b">//@</span>', '<span class="k">requires</span>', '<span class="k">function</span>', '<span class="k">invariant</span>']],
      ['/changelog/v0.21', ['<span class="k">where</span>', '<span class="k">requires</span>', '<span class="k">ensures</span>']],
      ['/changelog/v0.20', ['<span class="f">guarantees</span>', '<span class="f">after</span>', '<span class="b">always</span>', '<span class="k">via</span>']],
      ['/changelog/v0.19', ['<span class="k">actor</span>', '<span class="k">receive</span>', '<span class="k">send_all</span>']],
      ['/changelog/v0.17', ['<span class="k">struct</span>', '<span class="g">#', '<span class="t">Rational</span>']],
      ['/book/2-forks-in-the-road', ['<span class="k">action</span>', '<span class="k">require</span>', '<span class="t">DeskLamp</span>', '<span class="n">0</span>']],
    ];
    for (const [path, needles] of cases) {
      const res = handle(new Request(`https://spock.leostera.dev${path}`));
      expect(res?.status).toBe(200);
      const html = await res!.text();
      for (const needle of needles) {
        expect(html).toContain(needle);
      }
    }
  });

  test('the homepage and checker table show one best time per tool and model', async () => {
    const html = await handle(new Request('https://spock.leostera.dev/'))!.text();
    const details = await handle(new Request('https://spock.leostera.dev/benchmarks'))!.text();
    expect(html).toContain('Best time per tool');
    expect(details).toContain('Apple M1 Ultra');
    expect(details).toContain('<th>sTLA+</th>');
    expect(details).toContain('v0.21-checkers.json');
    expect(heroTabs).toHaveLength(4);
    for (const [index, tab] of heroTabs.entries()) {
      const row = featuredGroup.rows[index]!;
      const panel = html.split(`id="hchart-${tab.id}"`)[1]!.split('hero-axis-row')[0]!;
      const drawer = details.split(`data-detail-for="${row.slug}"`)[1]!.split('</tr>')[0]!;
      expect(drawer).toContain(row.reproduceCmd);
      expect(drawer).toContain('Threadripper 2990WX');
      expect(drawer).toContain('Apple M1 Ultra');
      expect(panel).not.toMatch(/CPU|GPU|Metal|CUDA/);
      expect(new Set(tab.bars.map((bar) => bar.checker)).size).toBe(7);
      expect(tab.bars).toHaveLength(7);
      expect(panel).toContain('sTLA+');
      expect(panel).not.toMatch(/NaN|Infinity|null/);
      const times = tab.bars.flatMap((bar) => bar.secs === undefined ? [] : [bar.secs]);
      expect(times.every((t) => Number.isFinite(t) && t > 0)).toBe(true);
      expect(times).toEqual([...times].sort((a, b) => a - b));
      expect([...panel.matchAll(/data-secs="([^"]+)"/g)].map((m) => Number(m[1]))).toEqual(times);
      expect(row.telemetry.bars.map((bar) => bar.secs)).toEqual(times);
      expect(row.stla?.kind).toBe('ok');
      expect(row.spock.kind).toBe('ok');
    }
  });

  test('only complete samples with matching generated and distinct counts can win', () => {
    const counts = { generated: 200, distinct: 90 };
    const time = (seconds: number[]) => verifiedTime({ ...counts, seconds }, counts);
    expect(time([3, 1, 2])).toEqual({ kind: 'ok', secs: 1 });
    expect(time([15])).toEqual({ kind: 'ok', secs: 15 });
    for (const samples of [[], [1], [0, 1, 2], [1, 2], [2, 1, NaN], [Infinity]]) {
      expect(time(samples).kind).toBe('err');
    }
    for (const wrong of [{ distinct: 91 }, { generated: 201 }]) {
      expect(verifiedTime({ ...counts, ...wrong, seconds: [20] }, counts).kind).toBe('err');
    }
    expect(verifiedTime({ status: 'timeout' }, counts).kind).toBe('err');
  });

  test('choose the fastest valid launch across configurations regardless of their order', () => {
    const counts = { generated: 200, distinct: 90 };
    const first = { ...counts, seconds: [0.8, 0.9, 0.7] };
    const second = { ...counts, seconds: [1.2, 0.6, 1.1] };
    const mismatch = { ...first, distinct: 91, seconds: [0.1, 0.2, 0.3] };
    const timeout = { status: 'timeout' };
    const best = { kind: 'ok', secs: 0.6 } as const;
    expect(fastestRun([first, second], counts)).toEqual({ cell: best, index: 1 });
    expect(fastestRun([second, first], counts)).toEqual({ cell: best, index: 0 });
    expect(fastestRun([timeout, mismatch, second, undefined], counts)).toEqual({ cell: best, index: 2 });
    expect(fastestRun([timeout, undefined], counts).cell).toEqual({ kind: 'err', label: '>120 s' });
    expect(fastestRun([undefined], counts).cell.kind).toBe('na');
  });

  test('a missing result never enters the benchmark scale, ranking or replay', () => {
    const tab = { id: 'tokenring', label: 'Ring', title: 'Token Ring', states: '823,543 states' };
    // Earlier matrix snapshots serialized Number('error') as null.
    const untimed = [
      { checker: 'Quint', kind: 'other' as const, status: 'error' },
      ...[null, 'error', 0, -1, NaN, Infinity].map((secs) => ({ checker: 'invalid', kind: 'other' as const, secs: secs as number })),
    ];
    const html = heroBenchChart([{ ...tab, bars: [
      { checker: 'other', kind: 'other', secs: 0.25 },
      { checker: 'spock', kind: 'spock', secs: 0.5 },
      ...untimed,
    ] }]);
    expect(html.match(/data-secs="[^"]*"/g)).toEqual(['data-secs="0.25"', 'data-secs="0.5"']);
    expect(html).toContain('>error</span>');
    expect(html).not.toMatch(/NaN|Infinity|null/);
    expect(html.match(/data-bar-badge/g)).toHaveLength(1);
    const empty = heroBenchChart([{ ...tab, bars: untimed }]);
    expect(empty).toContain('data-bench-replay disabled');
    expect(empty).not.toMatch(/data-bench-row|NaN|Infinity|null/);
  });

  test('landing hero benchmark replay runs 1:1 for 4s then time-warps remaining work into 2s', async () => {
    const html = await handle(new Request('https://spock.leostera.dev/'))!.text();
    expect(html).toContain('data-bench-warp');
    const js = readFileSync(resolve(import.meta.dir, '../public/site.js'), 'utf8');
    const fnMatch = js.match(/const HERO_REALTIME_SECS[\s\S]*?function benchSimState[\s\S]*?\n\}/);
    expect(fnMatch).not.toBeNull();
    const benchSimState = new Function(`${fnMatch![0]}; return benchSimState;`)() as (
      wallSecs: number,
      totalSecs: number,
    ) => { simSecs: number; speed: number };

    // Short run stays 1:1 real time
    expect(benchSimState(3.5, 5)).toEqual({ simSecs: 3.5, speed: 1 });
    // Long 50 s run stays 1:1 through 4 s, smoothly accelerates after 4 s, and finishes at 6 s
    expect(benchSimState(0.5, 50)).toEqual({ simSecs: 0.5, speed: 1 });
    expect(benchSimState(4.0, 50)).toEqual({ simSecs: 4.0, speed: 1 });
    const mid = benchSimState(5.0, 50);
    expect(mid.simSecs).toBeGreaterThan(5);
    expect(mid.simSecs).toBeLessThan(50);
    expect(mid.speed).toBeGreaterThan(10);
    const end = benchSimState(6.0, 50);
    expect(end.simSecs).toBe(50);
  });
});
