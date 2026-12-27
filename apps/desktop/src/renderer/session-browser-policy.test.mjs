import assert from 'node:assert/strict';
import test from 'node:test';

import { surfaceOwnerChain, surfaceRevealTarget } from './session-browser-policy.ts';
import {
  roomMemberSessionId,
  roomSessionId,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';

const member = roomMemberSessionId('abc123', 'watcher');
const room = roomSessionId('abc123');
const sources = {
  sessions: [{ id: 'task-1', taskAgent: 'watcher', taskFrom: 'home', title: 'Report' }],
  pool: [
    { sessionId: 'sub-2', parentSessionId: 'sub-1', ownerSessionId: 'lead', title: '', tag: 'w2' },
    { sessionId: 'sub-1', parentSessionId: 'lead', ownerSessionId: 'lead', title: '시장 조사', tag: 'w1' },
    { sessionId: 'task-sub', parentSessionId: 'task-1', ownerSessionId: 'task-1', title: '', tag: 'reviewer' },
    { sessionId: 'room-sub', parentSessionId: member, ownerSessionId: member, title: '', tag: 'helper' },
  ],
};

test('a surface reveals in the nearest owner conversation on screen, never a guessed pane', () => {
  const chain = surfaceOwnerChain('sub-2', sources);
  assert.deepEqual(surfaceRevealTarget([{ leafId: 'pane-a', sessionId: 'lead' }], chain, 'pane-a'), {
    leafId: 'pane-a',
    sessionId: 'lead',
  });
  // The nearest shown conversation of the chain wins.
  assert.deepEqual(
    surfaceRevealTarget(
      [
        { leafId: 'pane-a', sessionId: 'lead' },
        { leafId: 'pane-b', sessionId: 'sub-1' },
      ],
      chain,
      'pane-a'
    ),
    { leafId: 'pane-b', sessionId: 'sub-1' }
  );
  assert.deepEqual(
    surfaceRevealTarget([{ leafId: 'pane-r', sessionId: room }], surfaceOwnerChain('room-sub', sources), 'x'),
    { leafId: 'pane-r', sessionId: room }
  );
  assert.deepEqual(surfaceRevealTarget([{ leafId: 'pane-x', sessionId: 'other' }], chain, 'pane-x'), {
    leafId: null,
    sessionId: 'sub-2',
  });
});
