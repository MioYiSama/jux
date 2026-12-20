import * as vscode from 'vscode';
import * as fs from 'fs';
import * as path from 'path';
import * as os from 'os';
import { LanguageClient, LanguageClientOptions, ServerOptions } from 'vscode-languageclient/node';
import { RenameEdit, checkRenameVersions, verifyRename } from './verify';

let client: LanguageClient | undefined;
let status: vscode.StatusBarItem;

function executable(): string {
    const configured = vscode.workspace.getConfiguration('jux').get<string>('server.path');
    if (configured) { return configured; }
    const name = process.platform === 'win32' ? 'jux.exe' : 'jux';
    const candidates = [
        ...(vscode.workspace.isTrusted ? vscode.workspace.workspaceFolders?.map(folder => path.join(folder.uri.fsPath, '.jux', 'bin', name)) ?? [] : []),
        ...(process.env.PATH ?? '').split(path.delimiter).map(dir => path.join(dir, name)),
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

async function start(context: vscode.ExtensionContext): Promise<void> {
    const server: ServerOptions = { command: executable(), args: ['lsp', '--stdio'] };
    const options: LanguageClientOptions = {
        documentSelector: [{ scheme: 'file', language: 'java' }],
        middleware: {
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
    client = new LanguageClient('jux', 'jux Java', server, options);
    client.onNotification('jux/status', (value: { stage: string; gaps?: string[] }) => {
        status.text = `jux: ${value.stage}`;
        status.tooltip = value.gaps?.length ? value.gaps.join('\n') : 'jux workspace ready';
        status.show();
    });
    context.subscriptions.push(client);
    await client.start();
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
    status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
    context.subscriptions.push(status,
        vscode.commands.registerCommand('jux.restartServer', async () => { await client?.stop(); await start(context); }),
        vscode.commands.registerCommand('jux.syncProject', async () => { await client?.sendRequest('workspace/executeCommand', { command: 'jux.syncProject', arguments: [] }); }),
        vscode.commands.registerCommand('jux.showOutput', () => client?.outputChannel.show()));
    await start(context);
}
export async function deactivate(): Promise<void> { await client?.stop(); }
