import { describe, expect, test } from 'bun:test';
import { readFileSync, writeFileSync, mkdtempSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { Registry, parseRawGrammar, INITIAL, type StateStack } from 'vscode-textmate';
import { loadWASM, createOnigScanner, createOnigString } from 'vscode-oniguruma';
import { generatedFiles, root, keywords, punctuation, settings } from '../scripts/generate';

interface Probe {
  line: number;
  column: number;
  scope: string;
  group: string;
}
const fixture = readFileSync(resolve(root, 'test/fixtures/highlights.spock'), 'utf8');
const lines = fixture.trimEnd().split('\n');
const probes: Probe[] = [];
function probe(lineText: string, token: string, scope: string, group: string) {
  const line = lines.indexOf(lineText);
  expect(line).toBeGreaterThanOrEqual(0);
  const column = lineText.indexOf(token);
  expect(column).toBeGreaterThanOrEqual(0);
  probes.push({ line: line + 1, column, scope, group });
}

probe(lines[0], 'require', 'comment.line.double-slash.spock', 'spockLineComment');
probe(lines[1], 'model', 'comment.block.spock', 'spockBlockComment');
probe(lines[2], 'require', 'comment.block.spock', 'spockBlockComment');
probe(lines[2], 'true', 'comment.block.spock', 'spockBlockComment');
probe('use lib/queue as q;', 'use', 'keyword.declaration.spock', 'spockDeclaration');
probe('use lib/queue as q;', 'lib/queue', 'entity.name.namespace.spock', 'spockModuleName');
probe('use lib/queue as q;', 'queue', 'entity.name.namespace.spock', 'spockModuleName');
probe('const CAPACITY: Int = 2;', 'const', 'keyword.declaration.spock', 'spockDeclaration');
probe('const CAPACITY: Int = 2;', 'CAPACITY', 'entity.name.constant.spock', 'spockConstantName');
probe('const CAPACITY: Int = 2;', 'Int', 'support.type.spock', 'spockType');
probe('const CAPACITY: Int = 2;', '2', 'constant.numeric.integer.spock', 'spockNumber');
probe('    action enter(self, who: Visitor) -> State {', 'enter', 'entity.name.function.spock', 'spockFunctionName');
probe('        require self.inside.len() < CAPACITY;', 'self', 'variable.language.spock', 'spockSelf');
probe('        require self.inside.len() < CAPACITY;', 'len', 'entity.name.function.spock', 'spockFunction');
probe('        require !(who in self.inside);', 'in ', 'keyword.control.spock', 'spockControl');
probe('    fn safe() -> Temporal { always(State::fits) }', 'always', 'support.function.spock', 'spockBuiltin');
probe('model small {', 'small', 'entity.name.namespace.spock', 'spockModelName');
probe('    init = State::init;', 'init', 'variable.other.property.spock', 'spockSetting');
probe('    deadlock = false;', 'false', 'constant.language.boolean.spock', 'spockBoolean');

function append(token: string, scope: string, group: string) {
  lines.push(token);
  probes.push({ line: lines.length, column: 0, scope, group });
}
for (const keyword of keywords) {
  const declaration = ['action', 'const', 'fn', 'impl', 'model', 'spec', 'struct', 'trait', 'type', 'use'].includes(keyword);
  if (['true', 'false'].includes(keyword)) append(keyword, 'constant.language.boolean.spock', 'spockBoolean');
  else if (keyword === 'self') append(keyword, 'variable.language.spock', 'spockSelf');
  else append(keyword, declaration ? 'keyword.declaration.spock' : 'keyword.control.spock', declaration ? 'spockDeclaration' : 'spockControl');
}
for (const setting of settings) append(setting + ' = value;', 'variable.other.property.spock', 'spockSetting');
for (const punct of punctuation) {
  const delimiter = '{}()[],;:.'.includes(punct);
  append(punct, punct === '_' ? 'variable.language.wildcard.spock' : delimiter ? 'punctuation.separator.spock' : 'keyword.operator.spock',
    punct === '_' ? 'spockWildcard' : delimiter ? 'spockDelimiter' : 'spockOperator');
}
for (const literal of ['1_000', '0u8', '12i16', '4_294_967_295u32', '18446744073709551615u64']) {
  append(literal, 'constant.numeric.integer.spock', 'spockNumber');
}
for (const type of ['Bool', 'Int', 'Nat', 'Set', 'Map', 'Seq', 'Option', 'Temporal', 'Fairness', 'Self',
  'i8', 'i16', 'i32', 'i64', 'u8', 'u16', 'u32', 'u64']) append(type, 'support.type.spock', 'spockType');
for (const constructor of ['Some', 'None']) append(constructor, 'constant.other.constructor.spock', 'spockConstructor');
for (const call of ['eventually(x)', 'almost_surely(x)', 'possibly(x)', 'weak_previously(x)', 'guarantees(a, b)', 'after(x)']) append(call, 'support.function.spock', 'spockBuiltin');
append('actor Worker(State) {}', 'keyword.declaration.spock', 'spockDeclaration');
append('receive { Ping => self }', 'keyword.control.spock', 'spockControl');
append('send(self, Ping);', 'keyword.control.spock', 'spockControl');
append('send_all(RM, Commit);', 'keyword.control.spock', 'spockControl');
append('exists_var x: Bool { true }', 'keyword.control.spock', 'spockControl');
append('forall_var x in S { true }', 'keyword.control.spock', 'spockControl');
for (const plain of ['trueish', 'model_name', '_require', '123garbage', '0xff', '9u128', 'init == value', 'init => value', 'actor', 'receive', 'send', 'exists_var', 'forall_var', 'hiding', 'guarantees', 'after', 'exists_var in S']) append(plain, '', '');

const wasm = readFileSync(resolve(root, 'node_modules/vscode-oniguruma/release/onig.wasm'));
await loadWASM(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));
const grammarPath = resolve(root, 'vscode-spock/syntaxes/spock.tmLanguage.json');
const registry = new Registry({
  onigLib: Promise.resolve({ createOnigScanner, createOnigString }),
  loadGrammar: async scope => scope === 'source.spock' ? parseRawGrammar(readFileSync(grammarPath, 'utf8'), grammarPath) : null,
});
const grammar = await registry.loadGrammar('source.spock');
if (!grammar) throw new Error('Spock grammar did not load');

describe('Spock editor support', () => {
  test('generated editor syntax agrees with the lexer and model setting tables', () => {
    expect(keywords.length).toBeGreaterThan(20);
    expect(punctuation.length).toBeGreaterThan(30);
    for (const [file, content] of Object.entries(generatedFiles())) expect(readFileSync(resolve(root, file), 'utf8')).toBe(content);
  });

  test('the real TextMate/Oniguruma tokenizer colors the fixture and lexical probes', () => {
    let stack: StateStack = INITIAL;
    const tokens = lines.map(line => {
      const result = grammar.tokenizeLine(line, stack);
      stack = result.ruleStack;
      return result.tokens;
    });
    for (const p of probes) {
      const scopes = tokens[p.line - 1].find(t => t.startIndex <= p.column && t.endIndex > p.column)?.scopes ?? [];
      if (p.scope) expect(scopes, JSON.stringify(p)).toContain(p.scope);
      else expect(scopes, JSON.stringify(p)).toEqual(['source.spock']);
    }
  });

  test('Neovim detects files, highlights the same probes and restores local options', () => {
    if (!Bun.which('nvim')) throw new Error('Install Neovim 0.9+ to run the editor tests');
    const dir = mkdtempSync(resolve(tmpdir(), 'spock editors '));
    try {
      const source = resolve(dir, 'fixture.spock');
      const result = resolve(dir, 'result.json');
      const config = resolve(dir, 'config.json');
      writeFileSync(source, lines.join('\n') + '\n');
      const byteProbes = probes.map(p => ({ line: p.line, byteColumn: Buffer.byteLength(lines[p.line - 1].slice(0, p.column), 'utf8') }));
      writeFileSync(config, JSON.stringify({ plugin: resolve(root, 'spock.nvim'), fixture: source, new_file: resolve(dir, 'new.spock'), probes: byteProbes, result }));
      const child = Bun.spawnSync(['nvim', '--headless', '-u', 'NONE', '-i', 'NONE', '-n', '-l', resolve(root, 'test/nvim.lua')], {
        env: { ...process.env, SPOCK_EDITOR_TEST: config, NVIM_LOG_FILE: resolve(dir, 'nvim.log') }, timeout: 15000,
      });
      expect(child.exitCode, child.stderr.toString()).toBe(0);
      const groups: string[] = JSON.parse(readFileSync(result, 'utf8'));
      for (const [i, p] of probes.entries()) expect(groups[i], JSON.stringify(p)).toBe(p.group);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test('VS Code keeps its declarative language support alongside the client', () => {
    const extension = JSON.parse(readFileSync(resolve(root, 'vscode-spock/package.json'), 'utf8'));
    expect(extension.main).toBe('./out/extension.js');
    expect(extension.private).toBe(true);
    expect(extension.contributes.configuration.properties['spock.server.path'].default).toBe('spock');
    expect(extension.contributes.languages[0].extensions).toEqual(['.spock']);
    expect(extension.contributes.grammars[0].scopeName).toBe('source.spock');
    expect(existsSync(resolve(root, 'vscode-spock', extension.contributes.grammars[0].path))).toBe(true);
    const config = JSON.parse(readFileSync(resolve(root, 'vscode-spock', extension.contributes.languages[0].configuration), 'utf8'));
    expect(config.comments).toEqual({ lineComment: '//', blockComment: ['/*', '*/'] });
    expect(config.brackets).toEqual([['{', '}'], ['[', ']'], ['(', ')']]);
  });
});
