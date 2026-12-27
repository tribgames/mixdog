import assert from 'node:assert/strict';
import test from 'node:test';
import { ipcErrorEnvelope, ipcErrorFromEnvelope } from './coded-error.ts';

test('a structured refusal crosses the IPC boundary with its code and its unchanged message', () => {
  for (const code of ['SELECTED_FILE_GRANT_UNAVAILABLE', 'PROJECT_UNAVAILABLE', 'ENOENT', 'EACCES']) {
    const original = Object.assign(new Error('Shown to the user: C:/a b.txt'), { code });
    // Electron keeps only structured-cloneable data: the envelope survives, the Error's code does not.
    const arrived = ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(original)));
    assert.equal(arrived.code, code);
    assert.equal(arrived.message, original.message);
    assert.ok(arrived instanceof Error);
  }
});
