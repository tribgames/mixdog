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

test("an untyped row of the quota retry's continuation prompt has no row; the same words typed keep theirs", () => {
  assert.equal(shown(userItem('Continue from where you left off.')), false);
  assert.equal(shown(userItem('Continue from where you left off.', { typed: true })), true);
  assert.equal(shown(userItem('Continue from where you left off, then summarize.')), true);
});

test('task notifications, schedule results and held requests keep their cards and notices', () => {
  const card = rowOf({
    type: 'userMessage',
    id: 'n1',
    content: [{ type: 'text', text: 'done' }],
    details: { source: 'task-notification' },
    meta: { at: 1, ext: { execution: { id: 't1', surface: 'agent', status: 'completed' } } },
  });
  assert.equal(card?.kind, 'tool');
  assert.equal(isVisibleTranscriptItem(card), true);
  const notice = rowOf({
    type: 'userMessage',
    id: 'n2',
    content: [],
    details: { source: 'schedule-result' },
    meta: { at: 1, ext: { routine: { kind: 'schedule', name: 'nightly', status: 'ok', summary: 'green' } } },
  });
  assert.equal(notice?.kind, 'notice');
  assert.equal(isVisibleTranscriptItem(notice), true);
});

test('a thought whose words are kept from the reader has a row, one that says nothing has none', () => {
  const thought = { kind: 'thought', id: 'r1', text: '', startedAt: 5_000, at: 11_000 };
  assert.equal(isVisibleTranscriptItem({ ...thought, redacted: true }), true);
  assert.equal(isVisibleTranscriptItem(thought), false);
});
