import assert from 'node:assert/strict';
import test from 'node:test';

import { AgentAwakeService } from './agent-awake.ts';

function powerSaveBlocker() {
  const held = new Map();
  let ids = 0;
  return {
    start: (type) => {
      held.set(++ids, type);
      return ids;
    },
    stop: (id) => held.delete(id),
    isStarted: (id) => held.has(id),
    held: () => [...held.values()],
    drop: () => held.clear(),
  };
}

test('the PC is held awake while work runs, by one request, and let go as soon as it ends', () => {
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  assert.deepEqual(blocker.held(), []);
  service.holdUntil(Infinity);
  service.holdUntil(Infinity);
  assert.deepEqual(blocker.held(), ['prevent-app-suspension']);
  service.holdUntil(0);
  assert.deepEqual(blocker.held(), []);
});
