import assert from 'node:assert/strict';
import test from 'node:test';

import { AgentAwakeService } from './agent-awake.ts';

const HOUR = 60 * 60 * 1000;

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

test('the setting lets the PC go while work runs, and holds it again once it is back on', () => {
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  service.setEnabled(false);
  service.holdUntil(Infinity);
  assert.deepEqual(blocker.held(), []);
  service.setEnabled(true);
  assert.equal(blocker.held().length, 1);
  service.setEnabled(false);
  assert.deepEqual(blocker.held(), []);
});

test('work without a limit holds the PC for as long as it runs', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  service.holdUntil(Infinity);
  t.mock.timers.tick(5 * HOUR);
  assert.equal(blocker.held().length, 1);
});

test('work with a limit lets the PC go at its time with nothing more said, and later work holds again', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 10 * HOUR });
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  service.holdUntil(11 * HOUR);
  t.mock.timers.tick(HOUR - 1);
  assert.equal(blocker.held().length, 1);
  t.mock.timers.tick(1);
  assert.deepEqual(blocker.held(), []);
  service.holdUntil(12 * HOUR);
  assert.equal(blocker.held().length, 1);
  service.holdUntil(Infinity);
  t.mock.timers.tick(5 * HOUR);
  assert.equal(blocker.held().length, 1, 'the limit replaced by work without one no longer ends the hold');
});

test('a limit that passed while the PC slept ends the hold on resume', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10 * HOUR });
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  t.after(() => service.dispose());
  service.holdUntil(11 * HOUR);
  t.mock.timers.setTime(13 * HOUR);
  service.reevaluate();
  assert.deepEqual(blocker.held(), []);
});

test('a request the system dropped across sleep is made again on resume; disposal ends it', () => {
  const blocker = powerSaveBlocker();
  const service = new AgentAwakeService(blocker);
  service.holdUntil(Infinity);
  blocker.drop();
  service.reevaluate();
  assert.equal(blocker.held().length, 1);
  service.dispose();
  assert.deepEqual(blocker.held(), []);
});
