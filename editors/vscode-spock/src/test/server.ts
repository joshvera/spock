// Node-level tests of how the extension finds and starts `spock lsp`, and of the manifest
// that wires it into VS Code. The launch test starts the real server with the exact command
// and arguments the client would use, and speaks the protocol to it.
//
// Needs a spock with `spock lsp`: SPOCK=/path/to/spock, or `spock` on PATH.
import { strict as assert } from 'node:assert';
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { after, describe, test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { createMessageConnection, StreamMessageReader, StreamMessageWriter } from 'vscode-jsonrpc/node';
import { findExecutable, parseServerPath, resolveServer, SERVER_ARGS } from '../server';

const extension = resolve(__dirname, '../..');
const manifest = JSON.parse(readFileSync(join(extension, 'package.json'), 'utf8'));
const work = mkdtempSync(join(tmpdir(), 'spock-vscode-'));
after(() => rmSync(work, { recursive: true, force: true }));

function spockBinary(): string {
  const named = process.env.SPOCK ?? findExecutable('spock', process.env, process.cwd());
  assert(named && spawnSync(named, ['lsp', '--help']).status === 0,
    'Set SPOCK to a spock with `spock lsp`, such as one built from this repository');
  return resolve(named);
}

/** A directory to use as the whole PATH, holding `files` (name to contents or a symlink target). */
function pathWith(name: string, files: Record<string, { script: string } | { link: string }>): string {
  const dir = join(work, name);
  mkdirSync(dir);
  for (const [file, entry] of Object.entries(files)) {
    if ('link' in entry) symlinkSync(entry.link, join(dir, file));
    else {
      writeFileSync(join(dir, file), entry.script);
      chmodSync(join(dir, file), 0o755);
    }
  }
  return dir;
}

describe('the spock.server.path setting', () => {
  test('defaults to spock when unset or blank', () => {
    assert.equal(parseServerPath(undefined), 'spock');
    assert.equal(parseServerPath(''), 'spock');
    assert.equal(parseServerPath('  /opt/spock/bin/spock '), '/opt/spock/bin/spock');
  });

  test('rejects anything but a string', () => {
    assert.deepEqual(parseServerPath(3), { invalid: 'spock.server.path must be a string, the path of spock' });
    assert.deepEqual(parseServerPath(['spock']), { invalid: 'spock.server.path must be a string, the path of spock' });
  });
});

describe('finding the executable', () => {
  const bin = pathWith('find', { spock: { script: '#!/bin/sh\n' } });
  writeFileSync(join(bin, 'plain'), '');

  test('looks names up on PATH and skips files that are not executable', () => {
    assert.equal(findExecutable('spock', { PATH: bin }, '/'), join(bin, 'spock'));
    assert.equal(findExecutable('plain', { PATH: bin }, '/'), undefined);
    assert.equal(findExecutable('spock', { PATH: '' }, '/'), undefined);
  });

  test('reads a path with a separator against the working directory, not PATH', () => {
    assert.equal(findExecutable('find/spock', { PATH: '' }, work), join(bin, 'spock'));
    assert.equal(findExecutable(join(bin, 'spock'), { PATH: '' }, '/'), join(bin, 'spock'));
  });
});

describe('resolving the server', () => {
  test('explains a missing binary and names the setting', async () => {
    const empty = pathWith('empty', {});
    const resolution = await resolveServer(undefined, { PATH: empty }, work);
    assert.equal(resolution.kind, 'missing');
    assert.match(resolution.kind === 'missing' ? resolution.message : '', /`spock` was not found.*spock\.server\.path/);
  });

  test('refuses a spock without the lsp command', async (t) => {
    if (process.platform === 'win32') return t.skip('uses a shell script as the old spock');
    const old = pathWith('old', { spock: { script: '#!/bin/sh\necho "unrecognized subcommand" >&2\nexit 2\n' } });
    const resolution = await resolveServer('spock', { PATH: old }, work);
    assert.equal(resolution.kind, 'no-lsp');
  });

  test('starts spock lsp from PATH by default', async () => {
    const spock = spockBinary();
    const bin = pathWith('ready', { spock: { link: spock } });
    const resolution = await resolveServer(undefined, { PATH: bin }, work);
    assert.deepEqual(resolution, { kind: 'ready', launch: { command: join(bin, 'spock'), args: ['lsp'] } });
  });
});

describe('the launch config starts the language server', () => {
  test('diagnostics, a fix that clears them, hover and formatting over stdio', { timeout: 30_000 }, async t => {
    const spock = spockBinary();
    const resolution = await resolveServer(spock, process.env, work);
    assert.equal(resolution.kind, 'ready');
    if (resolution.kind !== 'ready') return;
    assert.deepEqual(resolution.launch.args, SERVER_ARGS);

    const spec = join(work, 'project', 'spec');
    mkdirSync(spec, { recursive: true });
    const file = join(spec, 'counter.spock');
    const broken = [
      'struct State { count: Int }',
      'impl State {',
      '    action init() -> State { State { count: 0 } }',
      '    action next(self) -> State {',
      '        let bumped = self.count + 1;',
      '        State { count: true }',
      '    }',
      '}',
      'model counter { init = State::init; next = State::next; }',
      '',
    ].join('\n');
    writeFileSync(file, broken);
    const uri = pathToFileURL(file).href;

    // The same command, arguments and stdio transport vscode-languageclient uses.
    const child = spawn(resolution.launch.command, resolution.launch.args, { stdio: ['pipe', 'pipe', 'inherit'] });
    const exited = new Promise<number | null>(done => child.on('exit', code => done(code)));
    const connection = createMessageConnection(new StreamMessageReader(child.stdout), new StreamMessageWriter(child.stdin));
    t.after(() => {
      connection.dispose();
      if (child.exitCode === null) child.kill();
    });
    const published: Array<{ version?: number; diagnostics: Array<{ message: string; source?: string }> }> = [];
    connection.onNotification('textDocument/publishDiagnostics', params => published.push(params));
    connection.listen();
    const until = async (predicate: () => boolean, what: string) => {
      for (let i = 0; i < 200 && !predicate(); i++) await new Promise(r => setTimeout(r, 50));
      assert(predicate(), 'timed out waiting for ' + what + ': ' + JSON.stringify(published));
    };

    const init: any = await connection.sendRequest('initialize', {
      processId: process.pid, rootUri: pathToFileURL(join(work, 'project')).href, capabilities: {},
    });
    assert(init.capabilities.hoverProvider);
    assert(init.capabilities.documentFormattingProvider);
    assert(init.capabilities.inlayHintProvider);
    assert(init.capabilities.definitionProvider);
    assert(init.capabilities.documentSymbolProvider);
    await connection.sendNotification('initialized', {});

    await connection.sendNotification('textDocument/didOpen', {
      textDocument: { uri, languageId: 'spock', version: 1, text: broken },
    });
    await until(() => published.some(p => p.version === 1), 'diagnostics for version 1');
    const errors = published.find(p => p.version === 1)!.diagnostics;
    assert.deepEqual(errors.map(d => [d.message, d.source]), [['expected `Int`, found `Bool`', 'spock']]);

    const fixed = broken.replace('count: true', 'count: bumped');
    await connection.sendNotification('textDocument/didChange', {
      textDocument: { uri, version: 2 }, contentChanges: [{ text: fixed }],
    });
    await until(() => published.some(p => p.version === 2), 'diagnostics for version 2');
    assert.deepEqual(published.find(p => p.version === 2)!.diagnostics, []);

    const hover: any = await connection.sendRequest('textDocument/hover', {
      textDocument: { uri }, position: { line: 5, character: fixed.split('\n')[5].indexOf('bumped') },
    });
    assert.match(hover.contents.value, /\bInt\b/);

    const messy = fixed.replace('struct State { count: Int }', 'struct   State{count:Int}');
    await connection.sendNotification('textDocument/didChange', {
      textDocument: { uri, version: 3 }, contentChanges: [{ text: messy }],
    });
    const edits: any = await connection.sendRequest('textDocument/formatting', {
      textDocument: { uri }, options: { tabSize: 4, insertSpaces: true },
    });
    const expected = spawnSync(spock, ['fmt', '-'], { input: messy, encoding: 'utf8' }).stdout;
    assert.equal(edits.length, 1);
    assert.equal(edits[0].newText, expected);

    await connection.sendRequest('shutdown');
    await connection.sendNotification('exit');
    assert.equal(await exited, 0);
    connection.dispose();
  });
});

describe('the manifest', () => {
  test('stays a private, unpublished package with exact dependency versions', () => {
    assert.equal(manifest.private, true);
    for (const script of Object.keys(manifest.scripts)) assert.doesNotMatch(script, /publish|package/);
    for (const deps of [manifest.dependencies, manifest.devDependencies]) {
      for (const [name, version] of Object.entries(deps)) assert.match(String(version), /^\d+\.\d+\.\d+$/, name);
    }
    assert.equal(manifest.dependencies['vscode-languageclient'], '9.0.1');
  });

  test('activates on Spock files and contributes the setting and restart command', () => {
    assert(manifest.activationEvents.includes('onLanguage:spock'));
    assert(existsSync(join(extension, manifest.main)), manifest.main + ' must be built');
    const setting = manifest.contributes.configuration.properties['spock.server.path'];
    assert.equal(setting.default, 'spock');
    assert.deepEqual(manifest.contributes.commands.map((c: { command: string }) => c.command), ['spock.restartServer']);
  });
});
