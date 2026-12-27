// A core connection's sidebar rows are classified like the desktop's own session rows: a stored classification is kept, a row the core sends with
// none (`classification: {}`) falls back to its folder (`desktopSessionSummaries`).
import assert from 'node:assert/strict';
import test from 'node:test';
import { createThreadRowSummaries } from './thread-rows.ts';

const row = (id, extra) => ({
  id,
  title: 'Titled',
  preview: 'hello',
  messageCount: 2,
  updatedAt: 10,
  classification: {},
  projectPath: null,
  ...extra,
});

test('a core row keeps its incoming tail, so an unread pill counts the messages past the cursor', () => {
  const [kept, none] = createThreadRowSummaries()([
    row('t_home', { readMessageCount: 2, incomingTail: [3, 5, 7, 'x', -1] }),
    row('t_plain', {}),
  ]);
  assert.deepEqual(kept.incomingTail, [3, 5, 7]);
  assert.equal('incomingTail' in none, false);
});
