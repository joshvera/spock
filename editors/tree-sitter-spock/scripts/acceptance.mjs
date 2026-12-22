#!/usr/bin/env node
// The grammar's acceptance gate. It fails unless:
//
// 1. src/ is what `tree-sitter generate` makes of grammar.js now;
// 2. the gate sees errors: a broken file and a file missing a token both fail to parse;
// 3. every corpus input in test/corpus is Spock that the Rust parser accepts;
// 4. every `.spock` file in the repository that the Rust parser accepts parses with no
//    ERROR or MISSING node (files it rejects are listed, not counted);
// 5. redteam/frontend/deep_nesting.py's shapes parse error-free at 3,000 levels, and parse
//    without crashing far past the Rust parser's 12,000-level limit;
// 6. no two patterns of queries/highlights.scm capture one range differently, so editors
//    agree whether the first matching pattern wins or the last.
//
// The Rust parser's verdict comes from `spock fmt -`, which exits 0 for a file it parses
// and formats, and 150 for one it doesn't parse. Any other exit (the formatter can run out
// of stack on very deep files) leaves the file undecided: listed, not counted.
//
// Usage: node scripts/acceptance.mjs [--spock BIN] [--tree-sitter BIN] [--root DIR]

import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const grammarDir = resolve(fileURLToPath(new URL('..', import.meta.url)));
const args = process.argv.slice(2);
function option(name, fallback) {
  const at = args.indexOf(name);
  if (at === -1) return fallback;
  const value = args[at + 1];
  if (!value) throw new Error(`${name} needs a value`);
  return value;
}
const spock = option('--spock', process.env.SPOCK ?? 'spock');
const treeSitter = option('--tree-sitter', process.env.TREE_SITTER ?? 'tree-sitter');
const root = resolve(option('--root', resolve(grammarDir, '../..')));
const DEEP_GATED = 3000;
const DEEP_STRESS = 20000;
// redteam/frontend/deep_nesting.py's default shapes.
const DEEP_SHAPES = ('or,and,plus,elif,paren,not,neg,call,tuple,lets,pattern,ptype,steplets,ifstep,'
  + 'elifstep,anystep,elifnest,elifnest_step,chainnest,nestlet,setlit,requires,letsreq,anylets,'
  + 'anyelif,alllets,allelif,minus,union,inter,setminus,concat,methods,umethods').split(',');

const byText = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const work = mkdtempSync(join(tmpdir(), 'tree-sitter-spock-acceptance-'));
const failures = [];
const fail = message => { failures.push(message); console.log(`FAIL ${message}`); };

function run(command, commandArgs, options = {}) {
  const result = spawnSync(command, commandArgs, {
    cwd: grammarDir, encoding: 'utf8', maxBuffer: 1 << 30, ...options,
  });
  if (result.error) throw new Error(`${command}: ${result.error.message}`);
  return result;
}

function spockFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (['.git', 'target', 'node_modules'].includes(entry.name)) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) spockFiles(path, out);
    else if (entry.isFile() && entry.name.endsWith('.spock')) out.push(path);
  }
  return out.sort(byText);
}

/** `accepted`, `rejected` (exit 150) or `undecided`, with the first line of what it said. */
function rustVerdict(path) {
  const result = spawnSync(spock, ['fmt', '-'], {
    input: readFileSync(path), encoding: 'utf8', maxBuffer: 1 << 30,
  });
  if (result.error) throw new Error(`${spock}: ${result.error.message}`);
  if (result.status === 0) return { verdict: 'accepted' };
  const said = (result.stderr || '').split('\n').find(line => line.trim()) ?? '';
  if (result.status === 150) return { verdict: 'rejected', said };
  return { verdict: 'undecided', said: `exit ${result.status ?? result.signal}: ${said}` };
}

/** Parses `paths`; returns the ones whose tree has an ERROR or MISSING node, with why. */
function parseErrors(paths) {
  const list = join(work, `paths-${Math.random().toString(36).slice(2)}.txt`);
  writeFileSync(list, paths.join('\n') + '\n');
  const result = run(treeSitter, ['parse', '--quiet', '--json-summary', '--paths', list]);
  if (result.signal) throw new Error(`tree-sitter parse died of ${result.signal}`);
  const json = result.stdout.slice(result.stdout.indexOf('\n{') + 1);
  const summary = JSON.parse(json);
  const why = new Map();
  for (const line of result.stdout.split('\n')) {
    const match = /^(.*?)\s+Parse:.*?(\((?:ERROR|MISSING).*)$/.exec(line);
    if (match) why.set(match[1].trim(), match[2]);
  }
  if (summary.parse_summaries.length !== paths.length) {
    throw new Error(`tree-sitter parsed ${summary.parse_summaries.length} of ${paths.length} files`);
  }
  return summary.parse_summaries
    .filter(s => !s.successful)
    .map(s => ({ path: s.file, why: why.get(s.file) ?? 'ERROR or MISSING node' }));
}

function checkGenerated() {
  const out = join(work, 'generated');
  const result = run(treeSitter, ['generate', '--output', out]);
  if (result.status !== 0) return fail(`tree-sitter generate failed:\n${result.stderr}`);
  for (const file of ['parser.c', 'grammar.json', 'node-types.json', 'tree_sitter/parser.h',
    'tree_sitter/alloc.h', 'tree_sitter/array.h']) {
    const committed = readFileSync(join(grammarDir, 'src', file), 'utf8');
    if (committed !== readFileSync(join(out, file), 'utf8')) {
      fail(`src/${file} is stale: run \`tree-sitter generate\` and commit src/`);
    }
  }
  console.log('generated sources: current');
}

function checkNegativeControls() {
  const broken = join(work, 'broken.spock');
  const missing = join(work, 'missing.spock');
  writeFileSync(broken, 'fn x( -> {\n');
  writeFileSync(missing, 'const N: Int = 1\n');
  const errors = parseErrors([broken, missing]);
  if (errors.length !== 2) fail('the gate no longer sees ERROR or MISSING nodes');
  else console.log('negative controls: ERROR and MISSING both detected');
}

function checkCorpusInputs() {
  const header = /^(={3,})\n(.*?)\n\1\n\n([\s\S]*?)\n\n-{3,}\n/gm;
  let count = 0;
  for (const name of readdirSync(join(grammarDir, 'test/corpus')).sort(byText)) {
    const text = readFileSync(join(grammarDir, 'test/corpus', name), 'utf8');
    for (const match of text.matchAll(header)) {
      count += 1;
      const path = join(work, `corpus-${count}.spock`);
      writeFileSync(path, match[3] + '\n');
      const { verdict, said } = rustVerdict(path);
      if (verdict !== 'accepted') fail(`corpus ${name}: "${match[2]}" is not Spock (${verdict}: ${said})`);
    }
  }
  console.log(`corpus inputs: ${count} checked against the Rust parser`);
}

function checkRepository() {
  const files = spockFiles(root);
  const accepted = [];
  const excluded = [];
  for (const path of files) {
    const { verdict, said } = rustVerdict(path);
    if (verdict === 'accepted') accepted.push(path);
    else excluded.push({ path, verdict, said });
  }
  const errors = parseErrors(accepted);
  for (const { path, why } of errors) fail(`${relative(root, path)}: ${why}`);
  for (const { path, verdict, said } of excluded) {
    console.log(`excluded (Rust parser ${verdict}): ${relative(root, path)}: ${said}`);
  }
  console.log(`repository: ${files.length} .spock files; ${accepted.length} accepted by the Rust parser `
    + `and parsed, ${errors.length} with ERROR/MISSING; ${excluded.length} excluded`);
  return accepted;
}

function deepFixtures(size) {
  const dir = join(work, `deep-${size}`);
  const script = [
    'import sys',
    `sys.path.insert(0, ${JSON.stringify(join(root, 'redteam/frontend'))})`,
    'import deep_nesting as d',
    `for shape in ${JSON.stringify(DEEP_SHAPES)}:`,
    `    open(f"${dir}/{shape}_${size}.spock", "w").write(d.HEAD + d.body(shape, ${size}) + d.TAIL)`,
  ].join('\n');
  run('mkdir', ['-p', dir]);
  const result = run('python3', ['-c', script]);
  if (result.status !== 0) throw new Error(`deep_nesting.py's shapes: ${result.stderr}`);
  return DEEP_SHAPES.map(shape => join(dir, `${shape}_${size}.spock`));
}

function checkDeepNesting() {
  const gated = deepFixtures(DEEP_GATED);
  let rejected = 0;
  for (const path of gated) {
    const { verdict, said } = rustVerdict(path);
    if (verdict !== 'accepted') {
      rejected += 1;
      console.log(`excluded (Rust parser ${verdict}): ${relative(work, path)}: ${said}`);
    }
  }
  const errors = parseErrors(gated);
  for (const { path, why } of errors) fail(`${relative(work, path)}: ${why}`);
  // Past the Rust parser's limit only the absence of a crash matters; parseErrors throws on one.
  const stress = deepFixtures(DEEP_STRESS);
  const stressErrors = parseErrors(stress);
  console.log(`deep nesting: ${gated.length} shapes at ${DEEP_GATED} levels, ${errors.length} with `
    + `ERROR/MISSING (${rejected} rejected by Rust); ${stress.length} at ${DEEP_STRESS} levels parsed `
    + `without crashing (${stressErrors.length} with ERROR/MISSING)`);
}

function checkHighlightExclusivity(paths) {
  const list = join(work, 'highlight-paths.txt');
  writeFileSync(list, paths.join('\n') + '\n');
  const result = run(treeSitter, ['query', 'queries/highlights.scm', '--paths', list]);
  if (result.status !== 0) return fail(`tree-sitter query failed:\n${result.stderr}`);
  let file = '';
  const seen = new Map();
  let clashes = 0;
  for (const line of result.stdout.split('\n')) {
    const capture = /^\s+capture: \d+ - ([\w.]+), start: \((\d+), (\d+)\), end: \((\d+), (\d+)\)/.exec(line);
    if (capture) {
      const [, name, ...range] = capture;
      const key = `${file}:${range.join(',')}`;
      const before = seen.get(key);
      if (before === undefined) seen.set(key, name);
      else if (before !== name && clashes++ < 20) {
        fail(`${relative(root, file)} ${range.join(',')}: captured both @${before} and @${name}`);
      }
    } else if (line.trim() && !line.startsWith(' ')) {
      file = line.trim();
      seen.clear();
    }
  }
  console.log(`highlights: ${clashes} ranges captured two ways across ${paths.length} files`);
}

try {
  if (!statSync(join(grammarDir, 'grammar.js')).isFile()) throw new Error('no grammar.js');
  checkGenerated();
  checkNegativeControls();
  checkCorpusInputs();
  const accepted = checkRepository();
  checkDeepNesting();
  checkHighlightExclusivity(accepted);
} finally {
  rmSync(work, { recursive: true, force: true });
}
if (failures.length) {
  console.log(`\n${failures.length} failure(s)`);
  process.exit(1);
}
console.log('\nacceptance: ok');
