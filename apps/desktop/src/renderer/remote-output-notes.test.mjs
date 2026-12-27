import assert from 'node:assert/strict';
import test from 'node:test';

import { REMOTE_TRANSCRIPT_ROW_MAX_BYTES, remoteTranscriptSnapshot } from '../main/remote-transcript.ts';

test('a message row over the per-row ceiling is sent whole', () => {
  const huge = `${'y'.repeat(200_000)}END`;
  const row = { id: 'u', kind: 'user', text: huge };
  const [sent] = remoteTranscriptSnapshot({ items: [row] }).items;
  assert.ok(Buffer.byteLength(JSON.stringify(sent)) > REMOTE_TRANSCRIPT_ROW_MAX_BYTES);
  assert.equal(sent, row, 'no cut, no note: message text has no way back');
});
