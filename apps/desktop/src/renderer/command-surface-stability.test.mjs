import assert from 'node:assert/strict';
import test from 'node:test';

import { commandSurfaceDisplaySnapshot, commandSurfaceSessionId } from './command-surface-state.ts';

test('cold context surfaces keep their explicitly addressed session', () => {
  assert.equal(commandSurfaceSessionId('context', 'session-a', {}), 'session-a');
  assert.equal(commandSurfaceSessionId('inherit', 'session-b', null), 'session-b');
  assert.equal(commandSurfaceSessionId('context', '', { sessionId: 'snapshot-session' }), 'snapshot-session');
});

// A conversation's /doctor is about that conversation; Settings → Doctor names none, never the session on screen.
test('the doctor surface names only the session that asked', () => {
  assert.equal(commandSurfaceSessionId('doctor', 'pane-1', { sessionId: 'other' }), 'pane-1');
  assert.equal(commandSurfaceSessionId('doctor', '', { sessionId: 'on-screen' }), '');
});

test('capability snapshots win over empty lane placeholders', () => {
  const authoritative = { sessionId: 'session-a', stats: { currentContextTokens: 50 } };
  assert.equal(commandSurfaceDisplaySnapshot({ snapshot: authoritative }, {}), authoritative);
});
