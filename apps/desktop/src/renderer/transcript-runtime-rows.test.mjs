import assert from 'node:assert/strict';
import test from 'node:test';

import { rowOf } from '../../../../packages/protocol-client/src/rows.ts';
import { isVisibleTranscriptItem } from './transcript-row.tsx';

const userItem = (text, details = {}, ext = {}) => ({
  type: 'userMessage',
  id: `u-${Math.random()}`,
  content: [{ type: 'text', text }],
  details,
  meta: { at: 1, ext },
});
const shown = (item) => isVisibleTranscriptItem(rowOf(item));

test('a runtime-written user message has no row; a typed, imported or steered one keeps its row', () => {
  assert.equal(shown(userItem('Work on the goal.', { source: 'goal-continuation' })), false);
  assert.equal(shown(userItem('Keep going.', { source: 'max-output-recovery' })), false);
  assert.equal(shown(userItem('Keep going.', {}, { retryContinuation: true })), false);
  assert.equal(shown(userItem('Keep going.', { source: 'goal-continuation', typed: true })), true);
  assert.equal(shown(userItem('Keep going.', { source: 'import' })), true);
  assert.equal(shown(userItem('Keep going.', { source: 'steering' })), true);
  assert.equal(shown(userItem('Keep going.')), true);
});
