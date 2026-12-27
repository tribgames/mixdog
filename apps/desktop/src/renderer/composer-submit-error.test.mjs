import assert from 'node:assert/strict';
import test from 'node:test';
import { codedErrorParams, ipcErrorEnvelope, ipcErrorFromEnvelope } from '../shared/coded-error';

// What the preload does with an IPC refusal. The relay half (Node's executeRemoteFrame in remote-methods.ts, and its redaction of
// error params) went with the Node relay; a phone now gets the core's error (uncovered-cases.md).
const overIpc = (error) => ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(error)));

test('error params are whitelisted strings, and the IPC envelope drops a param no code declares', () => {
  const code = 'ROOM_MEMBER_SWITCHED_OFF';
  assert.deepEqual(codedErrorParams(code, { name: 'Rel', other: 'x' }), { name: 'Rel' });
  for (const bad of [null, 'x', { name: 3 }, { name: '' }, { name: 'x'.repeat(201) }, {}]) {
    assert.equal(codedErrorParams(code, bad), undefined);
  }
  // Only codes that declare a public display param forward it.
  for (const other of ['ENOENT', 'PROJECT_UNAVAILABLE', 'WORKTREE_DIRTY', '', undefined, 'toString']) {
    assert.equal(codedErrorParams(other, { name: 'C:/secret/path.txt' }), undefined);
  }
  const file = Object.assign(new Error('x'), { code: 'ENOENT', details: { name: 'C:/secret/path.txt' } });
  assert.equal(overIpc(file).details, undefined);
});
