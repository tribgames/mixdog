import test from 'node:test';
import assert from 'node:assert/strict';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';

test('a delayed live item whose id already settled is not projected twice', () => {
  const settled = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [{ kind: 'assistant', id: 'a1', text: 'done' }],
    turnKeys: ['turn'],
    failedTurns: new Set(),
  });
  const rows = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled,
    liveItem: { kind: 'assistant', id: 'a1', text: 'late replay' },
  });
  assert.equal(rows.length, 1);
  assert.equal(rows[0].item.text, 'done');
});
