// Build with crates/spock_wasm/build.sh. Optional SPOCK_BIN also checks native CLI parity.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { format, initSync } from '../pkg/spock.js';

initSync({ module: readFileSync(new URL('../pkg/spock_wasm_bg.wasm', import.meta.url)) });

const sources = [
  'const A:Int=1;const B:Int=2;type Phase=|Idle|Busy(Int)|Done;',
  'fn f(x:Bool)->Int{if x{1}else{2}}',
  'action a(self)->S{(Self{..self,x:1,y:if ready{2}else{3}}).probe()}',
  'model m{invariants=[State::one,State::two,State::three];}',
  '// 🙂\r\nconst A:Int=1;/* keep this */\r\n',
  'use lib::missing;fn f()->Unknown{not_typechecked}',
];

test('format is model-independent, comment-preserving and idempotent', () => {
  for (const source of sources) {
    const out = format(source);
    assert.equal(format(out), out);
    if (source.includes('keep this')) assert.ok(out.includes('/* keep this */'));
    if (process.env.SPOCK_BIN) {
      const cli = spawnSync(process.env.SPOCK_BIN, ['fmt', '-'], { input: source, encoding: 'utf8' });
      assert.equal(cli.status, 0, cli.stderr);
      assert.equal(out, cli.stdout, 'the browser and spock fmt must print the same source');
    }
  }
  assert.equal(format('type A=|B|C;'), 'type A =\n    | B\n    | C;\n');
  assert.equal(format(' \t\r\n'), '');
});

test('syntax and argument errors do not poison the instance or change the caller source', () => {
  const instance = initSync();
  const source = 'fn incomplete(';
  assert.throws(() => format(source), { name: 'SpockError' });
  assert.equal(source, 'fn incomplete(');
  for (const value of [undefined, null, 42, {}, true]) {
    assert.throws(() => format(value), { name: 'SpockError' });
  }
  assert.equal(initSync(), instance);
  assert.equal(format('const A:Int=1;'), 'const A: Int = 1;\n');
  assert.throws(() => format(`fn f()->Int{${'('.repeat(5000)}1${')'.repeat(5000)}}`), { name: 'SpockError' });
  assert.equal(format('const B:Int=2;'), 'const B: Int = 2;\n');
});
