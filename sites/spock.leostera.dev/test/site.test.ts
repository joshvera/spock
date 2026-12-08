import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { OUT, render } from '../scripts/examples.ts';
import { EXAMPLES } from '../src/try/examples.ts';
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
    expect(html).toContain('<h1 id="title">spock</h1>');
    expect(html).toContain('src="/spock.svg"');
    expect(html).toContain('176/176');
    expect(html).toContain('179/179');
    expect(html).toContain('historical transcript');
    expect(html).toContain('historical figures do not validate a newer main build');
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
    expect(txt).toContain('spock-cli@latest');
    expect(txt).not.toMatch(/\(v0\.\d+\)/);
  });

  test('project onboarding uses spec/ and keeps explicit paths for released CLIs', async () => {
    const guide = await handle(new Request('https://spock.leostera.dev/install.md'))!.text();
    const workflow = guide.slice(guide.indexOf('## Workflow in a project'));
    expect(workflow).toContain('spec/<protocol>.spock');
    for (const command of [
      'spock test spec/',
      'spock check spec/protocol.spock --model small',
      'spock check --gpu spec/protocol.spock --model large',
      'spock prove spec/protocol.spock --model any_n --triage-depth 6',
      'spock check spec/protocol.spock --model any_n --symbolic --depth 8',
    ]) expect(workflow).toContain(command);
    expect(workflow).not.toContain('specs/');
    expect(workflow).toContain('releases that do not default to `./spec`');
    expect(workflow).toContain('installed `spock skill` before relying on bare commands');
  });

  test('the install guide keeps released setup separate from unreleased main changes', async () => {
    const guide = await handle(new Request('https://spock.leostera.dev/install.md'))!.text();
    const heading = '## Unreleased: Spock main after 0.13.0';
    const unreleased = guide.indexOf(heading);
    expect(unreleased).toBeGreaterThan(guide.indexOf('## Keep verifying'));
    const released = guide.slice(0, unreleased);
    for (const mainOnly of ['exists', 'Nat', '--ignore-expect', '--quiet', '--root', 'spock fmt']) {
      expect(released).not.toContain(mainOnly);
    }
    expect(released).toContain('With 0.13.0 these exit with the actual outcome\'s code.');
    const section = guide.slice(unreleased).replace(/\s+/g, ' ');
    for (const fact of [
      'Everything above works with the published 0.13.0 release.',
      'https://github.com/leostera/spock/blob/main/docs/migration.md',
      '`exists x: T { .. }` is the Boolean "there is" quantifier.',
      'main rejects it in a `Bool` expression',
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
      '`spock test --json` keeps its version-1 aggregate document',
      'It counts obligations, never states',
      'It never matches `expect = invariant(..)`, even when triage reaches its pre-state',
    ]) expect(section).toContain(fact);
    // No release after 0.13.0 is named before it exists.
    expect(guide).not.toMatch(/\b0\.1[4-9]\.\d|\b1\.0\.0\b/);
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

  test('the landing page links to the playground', async () => {
    const html = await handle(new Request('https://spock.leostera.dev/'))!.text();
    expect(html).toContain('href="/try"');
  });

  test('release example links lead to source files and book chapters, not playground inputs', async () => {
    const origin = 'https://spock.leostera.dev';
    const repo = 'https://github.com/leostera/spock';
    const html = await handle(new Request(origin))!.text();
    const guide = await handle(new Request(`${origin}/install.md`))!.text();
    expect(html).toContain('Spock 0.13.0 CLI');
    expect(guide).toContain('## Examples from Spock 0.13.0');
    expect(html).toContain(`href="${repo}/tree/v0.13.0/examples"`);
    expect(guide).toContain(`${repo}/tree/v0.13.0/examples`);

    for (const [file, chapter] of [
      ['recovery_routes.spock', 'paths-and-deadlines'],
      ['lease_deadline.spock', 'paths-and-deadlines'],
      ['signed_release.spock', 'history-at-joins'],
      ['retry_delivery.spock', 'chance-and-schedulers'],
      ['sequence_window.spock', 'machine-arithmetic'],
    ] as const) {
      const source = `${repo}/blob/v0.13.0/examples/${file}`;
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
});
