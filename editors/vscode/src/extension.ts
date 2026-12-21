import * as vscode from 'vscode';
import * as fs from 'fs';
import * as path from 'path';
import * as os from 'os';
import { CodeActionRequest, LanguageClient, LanguageClientOptions, ServerOptions } from 'vscode-languageclient/node';
import { RenameEdit, checkRenameVersions, verifyRename } from './verify';

let client: LanguageClient | undefined;
let status: vscode.StatusBarItem;
let outputChannel: vscode.OutputChannel;

function executable(): string {
    const configured = vscode.workspace.getConfiguration('jux').get<string>('server.path');
    if (configured) { return configured; }
    const name = process.platform === 'win32' ? 'jux.exe' : 'jux';
    const candidates = [
        ...(vscode.workspace.isTrusted ? vscode.workspace.workspaceFolders?.map(folder => path.join(folder.uri.fsPath, '.jux', 'bin', name)) ?? [] : []),
        ...(process.env.PATH ?? '').split(path.delimiter).map(dir => path.join(dir, name)),
        path.join(os.homedir(), '.local', 'bin', name),
        path.join(os.homedir(), '.jux', 'bin', name)
    ];
    return candidates.find(candidate => { try { fs.accessSync(candidate, fs.constants.X_OK); return true; } catch { return false; } }) ?? 'jux';
}

function openVersion(uri: string): number | undefined {
    return vscode.workspace.textDocuments.find(doc => doc.uri.toString() === uri)?.version;
}

async function verify(edit: RenameEdit): Promise<void> {
    await verifyRename(edit, openVersion, uri => {
        const resource = vscode.Uri.parse(uri);
        if (resource.scheme !== 'file') { throw new Error(`Not a local file: ${uri}`); }
        return resource.fsPath;
    }, digests => client ? client.sendRequest('workspace/executeCommand', { command: 'jux.verifyUnopenedDigests', arguments: [digests] }) : Promise.resolve(false));
}

async function stopClient(): Promise<void> {
    const previous = client;
    client = undefined;
    if (previous) {
        await previous.stop();
    }
}

function isReadOnlyExternalError(error: unknown): boolean {
    const message = error instanceof Error ? error.message : String(error);
    return message.includes('external source is read-only');
}

async function start(): Promise<void> {
    const server: ServerOptions = { command: executable(), args: ['lsp', '--stdio'] };
    const options: LanguageClientOptions = {
        documentSelector: [{ scheme: 'file', language: 'java' }],
        outputChannel,
        middleware: {
            async provideCodeActions(document, range, context, token) {
                const active = client;
                if (!active) { return null; }
                const params = {
                    textDocument: active.code2ProtocolConverter.asTextDocumentIdentifier(document),
                    range: active.code2ProtocolConverter.asRange(range),
                    context: active.code2ProtocolConverter.asCodeActionContextSync(context)
                };
                try {
                    const values = await active.sendRequest(CodeActionRequest.type, params, token);
                    if (token.isCancellationRequested || values === null || values === undefined) { return null; }
                    return await active.protocol2CodeConverter.asCodeActionResult(values, token);
                } catch (error) {
                    if (token.isCancellationRequested) { return null; }
                    if (isReadOnlyExternalError(error)) { return []; }
                    return active.handleFailedRequest(CodeActionRequest.type, token, error, null);
                }
            },
            async provideRenameEdits(document, position, newName, token) {
                try {
                    if (!client) { return null; }
                    const params = { textDocument: { uri: document.uri.toString() }, position: { line: position.line, character: position.character }, newName };
                    const edit = await client.sendRequest<RenameEdit | null>('textDocument/rename', params, token);
                    if (!edit) { return null; }
                    await verify(edit);
                    const converted = await client.protocol2CodeConverter.asWorkspaceEdit(edit, token);
                    checkRenameVersions(edit, openVersion);
                    return converted;
                } catch (error) {
                    void vscode.window.showErrorMessage(`jux rename aborted: ${String(error)}`);
                    return null;
                }
            }
        }
    };
    // jux lsp advertises executeCommandProvider commands (including jux.syncProject),
    // so vscode-languageclient registers and disposes them automatically.
    const next = new LanguageClient('jux', 'jux', server, options);
    next.onNotification('jux/status', (value: { stage: string; gaps?: string[] }) => {
        status.text = `jux: ${value.stage}`;
        status.tooltip = value.gaps?.length ? value.gaps.join('\n') : 'jux workspace ready';
        status.show();
    });
    client = next;
    await next.start();
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
    status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
    outputChannel = vscode.window.createOutputChannel('jux');
    context.subscriptions.push(
        status,
        outputChannel,
        vscode.commands.registerCommand('jux.restartServer', async () => { await stopClient(); await start(); }),
        vscode.commands.registerCommand('jux.showOutput', () => outputChannel.show())
    );
    await start();
}

export async function deactivate(): Promise<void> {
    await stopClient();
}
