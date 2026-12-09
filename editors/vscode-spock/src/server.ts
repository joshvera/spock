// How the extension finds and starts `spock lsp` (RFD0023). No `vscode` import, so tests
// run it under plain Node.
import { execFile } from 'node:child_process';
import { accessSync, constants, statSync } from 'node:fs';
import { delimiter, isAbsolute, join } from 'node:path';

/** The setting that names the spock executable. */
export const SERVER_PATH_SETTING = 'spock.server.path';
export const DEFAULT_SERVER_PATH = 'spock';
/** Arguments that make spock serve the protocol on stdin and stdout. */
export const SERVER_ARGS: readonly string[] = ['lsp'];

/** A command vscode-languageclient runs, speaking the protocol over stdio. */
export interface ServerLaunch {
  command: string;
  args: string[];
}

export type Resolution =
  | { kind: 'ready'; launch: ServerLaunch }
  | { kind: 'invalid'; message: string }
  | { kind: 'missing'; message: string }
  | { kind: 'no-lsp'; message: string };

/** The configured path, or the default when unset or blank. Anything but a string is invalid. */
export function parseServerPath(setting: unknown): string | { invalid: string } {
  if (setting === undefined || setting === null) return DEFAULT_SERVER_PATH;
  if (typeof setting !== 'string') return { invalid: `${SERVER_PATH_SETTING} must be a string, the path of spock` };
  return setting.trim() === '' ? DEFAULT_SERVER_PATH : setting.trim();
}

function isExecutableFile(path: string): boolean {
  try {
    if (!statSync(path).isFile()) return false;
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * The absolute executable `name` refers to: itself when it contains a path separator (relative
 * paths against `cwd`), otherwise the first match on `PATH`, trying each `PATHEXT` suffix on
 * Windows. Undefined when there is none.
 */
export function findExecutable(name: string, env: NodeJS.ProcessEnv, cwd: string): string | undefined {
  const windows = process.platform === 'win32';
  const suffixes = windows ? ['', ...(env.PATHEXT ?? '.EXE;.CMD;.BAT').split(';')] : [''];
  const candidates = name.includes('/') || (windows && name.includes('\\'))
    ? [isAbsolute(name) ? name : join(cwd, name)]
    : (env.PATH ?? '').split(delimiter).filter(dir => dir !== '').map(dir => join(dir, name));
  for (const candidate of candidates) {
    for (const suffix of suffixes) {
      if (isExecutableFile(candidate + suffix)) return candidate + suffix;
    }
  }
  return undefined;
}

/** Whether `path lsp --help` succeeds: spock 0.13.0 and earlier have no `lsp` subcommand. */
export function servesLsp(path: string, env: NodeJS.ProcessEnv): Promise<boolean> {
  return new Promise(resolve => {
    execFile(path, [...SERVER_ARGS, '--help'], { env, timeout: 10_000 }, error => resolve(error === null));
  });
}

/** Resolves the setting to a command the client can start, or explains why there is none. */
export async function resolveServer(setting: unknown, env: NodeJS.ProcessEnv, cwd: string): Promise<Resolution> {
  const configured = parseServerPath(setting);
  if (typeof configured !== 'string') return { kind: 'invalid', message: configured.invalid };
  const path = findExecutable(configured, env, cwd);
  if (path === undefined) {
    return {
      kind: 'missing',
      message: `Spock: \`${configured}\` was not found, so .spock files get no diagnostics, hover or formatting. ` +
        `Install the spock CLI or set ${SERVER_PATH_SETTING} to its path.`,
    };
  }
  if (!(await servesLsp(path, env))) {
    return {
      kind: 'no-lsp',
      message: `Spock: ${path} has no \`lsp\` command (spock 0.13.0 and earlier). ` +
        `Install a newer spock or set ${SERVER_PATH_SETTING} to one.`,
    };
  }
  return { kind: 'ready', launch: { command: path, args: [...SERVER_ARGS] } };
}
