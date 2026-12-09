// Starts `spock lsp` for .spock files with vscode-languageclient: the compiler's
// diagnostics, hover, inlay types, formatting, symbols and go to definition (RFD0023).
import * as vscode from 'vscode';
import { LanguageClient, type LanguageClientOptions, type ServerOptions } from 'vscode-languageclient/node';
import { resolveServer, SERVER_PATH_SETTING, type ServerLaunch } from './server';

const RESTART_COMMAND = 'spock.restartServer';
const OPEN_SETTINGS = 'Open Settings';

let client: LanguageClient | undefined;
// Commands, setting changes and deactivation must not overlap server lifetimes.
let lifecycle: Promise<void> = Promise.resolve();

function serialize(operation: () => Promise<void>): Promise<void> {
  lifecycle = lifecycle.then(operation, operation);
  return lifecycle;
}

function createClient(launch: ServerLaunch, channel: vscode.OutputChannel): LanguageClient {
  // Without a transport, vscode-languageclient speaks the protocol over the child's stdio.
  const server: ServerOptions = { command: launch.command, args: launch.args };
  const options: LanguageClientOptions = {
    documentSelector: [{ scheme: 'file', language: 'spock' }],
    outputChannel: channel,
  };
  return new LanguageClient('spock', 'Spock', server, options);
}

function workingDirectory(): string {
  return vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? process.cwd();
}

async function explain(message: string): Promise<void> {
  const choice = await vscode.window.showErrorMessage(message, OPEN_SETTINGS);
  if (choice === OPEN_SETTINGS) {
    await vscode.commands.executeCommand('workbench.action.openSettings', SERVER_PATH_SETTING);
  }
}

async function stop(): Promise<void> {
  const running = client;
  client = undefined;
  await running?.dispose();
}

/** Stops any running server, then starts the one the setting names now. */
async function start(channel: vscode.OutputChannel): Promise<void> {
  await stop();
  const setting = vscode.workspace.getConfiguration().get<unknown>(SERVER_PATH_SETTING);
  const resolution = await resolveServer(setting, process.env, workingDirectory());
  if (resolution.kind !== 'ready') {
    channel.appendLine(resolution.message);
    void explain(resolution.message);
    return;
  }
  channel.appendLine(`Starting ${resolution.launch.command} ${resolution.launch.args.join(' ')}`);
  const next = createClient(resolution.launch, channel);
  client = next;
  try {
    await next.start();
  } catch (error) {
    if (client === next) client = undefined;
    await next.dispose();
    void explain(`Spock: the language server did not start: ${String(error)}`);
  }
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const channel = vscode.window.createOutputChannel('Spock');
  context.subscriptions.push(
    channel,
    vscode.commands.registerCommand(RESTART_COMMAND, () => serialize(() => start(channel))),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration(SERVER_PATH_SETTING)) {
        void serialize(() => start(channel)).catch(error => explain(`Spock: restart failed: ${String(error)}`));
      }
    }),
  );
  await serialize(() => start(channel));
}

export async function deactivate(): Promise<void> {
  await serialize(stop);
}
