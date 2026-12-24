import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { IRawGrammar } from 'vscode-textmate';

type Rule = IRawGrammar['patterns'][number];
// TextMate adds its internal $self/$base repository entries when loading the JSON.
type SourceGrammar = Omit<IRawGrammar, 'repository'> & { repository: Record<string, Rule> };

export const root = fileURLToPath(new URL('../', import.meta.url));
const project = resolve(root, '..');
const lexer = readFileSync(resolve(project, 'crates/spock_syntax/src/lexer.rs'), 'utf8');

// These literal tables are the lexer contract, not arbitrary Rust source to parse.
function literals(source: string, table: RegExp): string[] {
  const body = table.exec(source)?.[1];
  if (!body) throw new Error(`Spock's literal table no longer matches ${table}`);
  return [...body.matchAll(/"(?:\\.|[^"\\])*"/g)].map(m => {
    const value: unknown = JSON.parse(m[0]);
    if (typeof value !== 'string') throw new Error('Expected a string in the lexer table');
    return value;
  });
}

export const keywords = literals(lexer, /keywords!\s*\{([\s\S]*?)\n\}/);
export const punctuation = literals(lexer, /puncts!\s*\{([\s\S]*?)\n\}/);
export const settings = [
  ...literals(
    readFileSync(resolve(project, 'crates/spock_types/src/lower.rs'), 'utf8'),
    /const SETTINGS:[^=]*=\s*&\[([\s\S]*?)\];/,
  ),
  'mailbox',
  'faults',
];
const declarations = ['action', 'const', 'fn', 'impl', 'model', 'spec', 'struct', 'trait', 'type', 'use'];
const control = ['all', 'any', 'as', 'choose', 'else', 'exists', 'for', 'if', 'in', 'let', 'match', 'require'];
export const types = ['Bool', 'Int', 'Nat', 'Set', 'Map', 'Seq', 'Option', 'Temporal', 'Fairness', 'Self',
  'i8', 'i16', 'i32', 'i64', 'u8', 'u16', 'u32', 'u64'];
export const builtins = ['always', 'eventually', 'leads_to', 'guarantees', 'after', 'weakly_fair',
  'strongly_fair', 'enabled', 'steps_to', 'maps', 'one_of', 'possibly', 'possibly_fair',
  'inevitably', 'within', 'once', 'historically', 'previously', 'weak_previously',
  'prev_distinct', 'since', 'almost_surely'];
const identifier = '[A-Za-z_][A-Za-z0-9_]*';
// `use lib/queue`: a module's path from the source root (RFD0020).
const modulePath = `${identifier}(?:/${identifier})*`;
const operators = punctuation.filter(p => !'{}()[],;:._'.includes(p)).sort((a, b) => b.length - a.length);
const compareWords = (a: string, b: string) => a < b ? -1 : a > b ? 1 : 0;
const classified = [...declarations, ...control, 'self', 'true', 'false'].sort(compareWords);
if (JSON.stringify(classified) !== JSON.stringify([...keywords].sort(compareWords))) {
  throw new Error('Classify every lexer keyword exactly once before generating editor syntax');
}

const regexLiteral = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const words = (values: string[]) => `\\b(?:${values.map(regexLiteral).join('|')})\\b`;
const named = (name: string, match: string): Rule => ({ name: `${name}.spock`, match });
function declaration(prefixes: string[], name: string): Rule {
  return {
    match: `\\b(${prefixes.join('|')})\\s+(${identifier})\\b`,
    captures: { 1: { name: 'keyword.declaration.spock' }, 2: { name: `${name}.spock` } },
  };
}

export function textmate(): SourceGrammar {
  return {
    name: 'Spock', scopeName: 'source.spock',
    patterns: [
      { include: '#line-comment' }, { include: '#block-comment' },
      declaration(['fn', 'action'], 'entity.name.function'),
      declaration(['struct', 'actor', 'trait', 'type', 'impl'], 'entity.name.type'),
      declaration(['model', 'spec'], 'entity.name.namespace'),
      declaration(['const'], 'entity.name.constant'),
      {
        match: `\\b(use)\\s+(${modulePath})\\b`,
        captures: { 1: { name: 'keyword.declaration.spock' }, 2: { name: 'entity.name.namespace.spock' } },
      },
      named('keyword.declaration', words(declarations)),
      named('keyword.control', words(control)),
      named('keyword.control', '\\breceive\\b(?=\\s*\\{)'),
      named('keyword.control', '\\b(?:send|send_all)\\b(?=\\s*\\()'),
      named('keyword.control', `\\b(?:exists_var|forall_var)\\b(?=\\s+${identifier}\\s*(?::|\\bin\\b))`),
      named('variable.language', words(['self'])),
      named('constant.language.boolean', words(['true', 'false'])),
      named('support.type', words(types)),
      named('constant.other.constructor', words(['Some', 'None'])),
      named('variable.other.property', `${words(settings)}(?=\\s*=(?!=|>))`),
      named('support.function', `${words(builtins)}(?=\\s*\\()`),
      named('entity.name.function', `\\b${identifier}\\b(?=\\s*\\()`),
      named('constant.numeric.integer', '(?<![A-Za-z0-9_])[0-9][0-9_]*(?:[iu](?:8|16|32|64))?(?![A-Za-z0-9_])'),
      named('keyword.operator', `(?:${operators.map(regexLiteral).join('|')})`),
      named('punctuation.separator', '[{}()\\[\\],;:.]'),
      named('variable.language.wildcard', '\\b_\\b'),
    ],
    repository: {
      'line-comment': { name: 'comment.line.double-slash.spock', begin: '//', end: '$' },
      'block-comment': {
        name: 'comment.block.spock', begin: '/\\*', end: '\\*/',
        patterns: [{ include: '#block-comment' }],
      },
    },
  };
}

export function vimSyntax(): string {
  const lines = [
    '" Generated by editors/scripts/generate.ts; change the generator, not this file.',
    "if exists('b:current_syntax')", '  finish', 'endif', '', 'syntax case match',
    'syntax iskeyword 48-57,65-90,_,97-122',
    `syntax keyword spockDeclaration ${declarations.join(' ')}`,
    `syntax keyword spockControl ${control.join(' ')}`,
    'syntax keyword spockSelf self', 'syntax keyword spockBoolean true false',
    `syntax keyword spockType ${types.join(' ')}`, 'syntax keyword spockConstructor Some None',
    `syntax match spockFunction "\\<${identifier}\\>\\ze\\s*("`,
    `syntax match spockBuiltin "\\<\\%(${builtins.join('\\|')}\\)\\>\\ze\\s*("`,
    'syntax match spockControl "\\<receive\\>\\ze\\s*{"',
    'syntax match spockControl "\\<\\%(send\\|send_all\\)\\>\\ze\\s*("',
    `syntax match spockControl "\\<\\%(exists_var\\|forall_var\\)\\>\\ze\\s\\+${identifier}\\s*\\%(:\\|\\<in\\>\\)"`,
    `syntax match spockSetting "\\<\\%(${settings.join('\\|')}\\)\\>\\ze\\s*=\\%([=>]\\)\\@!"`,
    'syntax match spockNumber "\\<[0-9][0-9_]*\\%([iu]\\%(8\\|16\\|32\\|64\\)\\)\\?\\>"',
    'syntax match spockDelimiter "[{}()\\[\\],;:.]"',
    `syntax match spockOperator "\\v(${operators.map(p => p.replace(/[^A-Za-z0-9_]/g, '\\$&')).join('|')})"`,
    'syntax match spockWildcard "\\<_\\>"',
    `syntax match spockFunctionName "${identifier}" contained`,
    `syntax match spockTypeName "${identifier}" contained`,
    `syntax match spockModelName "${identifier}" contained`,
    `syntax match spockConstantName "${identifier}" contained`,
    `syntax match spockModuleName "${identifier}\\%(/${identifier}\\)*" contained`,
    'syntax keyword spockDeclaration fn action nextgroup=spockFunctionName skipwhite',
    'syntax keyword spockDeclaration struct trait type impl nextgroup=spockTypeName skipwhite',
    `syntax match spockDeclaration "\\<actor\\>\\ze\\s\\+${identifier}" nextgroup=spockTypeName skipwhite`,
    'syntax keyword spockDeclaration model spec nextgroup=spockModelName skipwhite',
    'syntax keyword spockDeclaration const nextgroup=spockConstantName skipwhite',
    'syntax keyword spockDeclaration use nextgroup=spockModuleName skipwhite',
    'syntax keyword spockTodo TODO FIXME XXX contained',
    'syntax match spockLineComment "//.*$" contains=spockTodo',
    'syntax region spockBlockComment start="/\\*" end="\\*/" contains=spockBlockComment,spockTodo', '',
  ];
  const links: Record<string, string> = {
    Declaration: 'Keyword', Control: 'Conditional', Self: 'Identifier', Boolean: 'Boolean',
    Type: 'Type', Constructor: 'Constant', Function: 'Function', Builtin: 'Function',
    Setting: 'Identifier', Number: 'Number', Operator: 'Operator', Delimiter: 'Delimiter',
    Wildcard: 'Special', FunctionName: 'Function', TypeName: 'Type', ModelName: 'Type',
    ConstantName: 'Constant', ModuleName: 'Type', LineComment: 'Comment', BlockComment: 'Comment', Todo: 'Todo',
  };
  for (const [group, target] of Object.entries(links)) lines.push(`highlight default link spock${group} ${target}`);
  lines.push('', "let b:current_syntax = 'spock'", '');
  return lines.join('\n');
}

export function generatedFiles(): Record<string, string> {
  return {
    'vscode-spock/syntaxes/spock.tmLanguage.json': JSON.stringify(textmate(), null, 2) + '\n',
    'spock.nvim/syntax/spock.vim': vimSyntax(),
    ...Object.fromEntries(['highlights', 'folds', 'indents', 'locals', 'injections'].map(name => [
      `spock.nvim/queries/spock/${name}.scm`,
      '; Generated from editors/tree-sitter-spock/queries; edit the source there.\n'
        + readFileSync(resolve(root, `tree-sitter-spock/queries/${name}.scm`), 'utf8'),
    ])),
  };
}

if (import.meta.main) {
  for (const [file, content] of Object.entries(generatedFiles())) {
    const path = resolve(root, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, content);
  }
}
