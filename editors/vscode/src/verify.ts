import * as fs from 'fs';
import { createHash } from 'crypto';
import { WorkspaceEdit } from 'vscode-languageclient';

export type RenameEdit = WorkspaceEdit & { experimental?: { expectedDigests?: Record<string, string> } };
export type OpenVersion = (uri: string) => number | undefined;

/** Validate server versions and ensure every unopened source has a digest. */
export function checkRenameVersions(edit: RenameEdit, openVersion: OpenVersion): void {
    const digests = edit.experimental?.expectedDigests ?? {};
    const sources = new Set<string>(Object.keys(edit.changes ?? {}));
    const versions = new Map<string, number | null>();
    for (const change of edit.documentChanges ?? []) {
        if ('textDocument' in change) {
            const { uri, version } = change.textDocument;
            sources.add(uri);
            if (versions.has(uri) && versions.get(uri) !== version) { throw new Error(`Conflicting versions for ${uri}`); }
            versions.set(uri, version);
        } else if (change.kind === 'rename') {
            sources.add(change.oldUri);
        } else {
            throw new Error('Rename contains unsupported resource operations');
        }
    }
    for (const uri of sources) {
        const actual = openVersion(uri);
        const expected = versions.get(uri);
        if (expected !== undefined && expected !== null) {
            if (actual !== expected) { throw new Error(`Open document version changed for ${uri}`); }
        } else {
            if (actual !== undefined) { throw new Error(`Open document has no snapshot version for ${uri}`); }
            if (!digests[uri]) { throw new Error(`Missing snapshot digest for ${uri}`); }
        }
    }
}

/** Verify unopened rename targets before giving an edit to the editor. */
export async function verifyRename(
    edit: RenameEdit,
    openVersion: OpenVersion,
    filePath: (uri: string) => string,
    verifyServer: (digests: Record<string, string>) => Promise<unknown>
): Promise<void> {
    checkRenameVersions(edit, openVersion);
    const digests = edit.experimental?.expectedDigests ?? {};
    if (Object.keys(digests).length > 0) {
        if (await verifyServer(digests) !== true) { throw new Error('Server could not verify rename snapshots'); }
        for (const [uri, expected] of Object.entries(digests)) {
            if (!/^[a-f0-9]{64}$/.test(expected)) { throw new Error(`Invalid snapshot digest for ${uri}`); }
            const actual = createHash('sha256').update(await fs.promises.readFile(filePath(uri))).digest('hex');
            if (actual !== expected) { throw new Error(`${uri} changed on disk`); }
        }
    }
    checkRenameVersions(edit, openVersion);
}
