const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { verifyRename } = require('../out/verify');

test('rename aborts if an unopened file changes after the server snapshot', async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'jux-rename-'));
  try {
    const file = path.join(dir, 'A.java');
    await fs.writeFile(file, 'class A {}');
    const digest = createHash('sha256').update('class A {}').digest('hex');
    const edit = { changes: { 'file:///A.java': [] }, experimental: { expectedDigests: { 'file:///A.java': digest } } };
    await verifyRename(edit, () => undefined, () => file, async () => true);
    await fs.writeFile(file, 'class Changed {}');
    await assert.rejects(verifyRename(edit, () => undefined, () => file, async () => true), /changed on disk/);
    await assert.rejects(verifyRename(edit, () => undefined, () => file, async () => false), /Server could not verify/);
    await assert.rejects(verifyRename({ changes: edit.changes }, () => undefined, () => file, async () => true), /Missing snapshot digest/);
  } finally { await fs.rm(dir, { recursive: true, force: true }); }
});

test('public type moves require the same open version after verification', async () => {
  const uri = 'file:///A.java';
  const edit = { documentChanges: [
    { textDocument: { uri, version: 7 }, edits: [] },
    { kind: 'rename', oldUri: uri, newUri: 'file:///B.java' },
  ] };
  await verifyRename(edit, () => 7);
  let version = 7;
  await assert.rejects(verifyRename(edit, () => version++), /version changed/);
});
