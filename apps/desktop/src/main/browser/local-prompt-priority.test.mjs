import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserCommandQueue } from './command-queue.ts';

import { USER_STILL_USING } from './command-queue-local-input.ts';

test('a human picker keeps foreground automation paused beyond the idle interval without locking other pages, up to the command ceiling', async (t) => {
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const ran = [];
  const queue = createBrowserCommandQueue({
    chains: new Map(),
    pendingReads: new Map(),
    sessionId: (command) => command.session_id,
    backgroundEntryByPageId: () => null,
    readOnlyActions: new Set(),
    commandTimeoutMs: 42_000,
    bounded: async (work) => work,
    run: async (command) => {
      ran.push(command.session_id);
      return { text: 'ran' };
    },
  });
  const command = { session_id: 'owner', action: 'read' };
  const release = queue.holdLocal(command);
  let done = false;
  const paused = queue.executeSerialized(command).then((result) => {
    done = true;
    return result;
  });
  assert.equal((await queue.executeSerialized({ ...command, session_id: 'other' })).text, 'ran');
  now += 30_000;
  t.mock.timers.tick(30_000);
  await flush();
  assert.equal(done, false);
  release();
  release();
  now += 1_000;
  t.mock.timers.tick(1_000);
  assert.equal((await paused).text, 'ran');

  // A picker left open past the ceiling: the command ends unsent and never runs later.
  const forgotten = queue.holdLocal(command);
  const expired = assert.rejects(queue.executeSerialized(command), (error) => error.message === USER_STILL_USING);
  now += 42_000;
  t.mock.timers.tick(42_000);
  await expired;
  forgotten();
  now += 1_000;
  t.mock.timers.tick(1_000);
  await flush();
  assert.deepEqual(ran, ['other', 'owner']);
});
