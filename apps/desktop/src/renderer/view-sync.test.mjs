import assert from 'node:assert/strict';
import test from 'node:test';
import { createFrameCoordinator } from './interaction-frame-scheduler.ts';
import { recoverableCreation } from './recoverable-creation.ts';

test('one failing pane or diagnostic cannot discard a sibling scheduled update', () => {
  let flush;
  const seen = [];
  const coordinator = createFrameCoordinator({
    requestFrame: (callback) => {
      flush = callback;
      return 1;
    },
    cancelFrame() {},
    onError: () => {
      throw new Error('diagnostic failure');
    },
  });
  coordinator.schedule({}, () => {
    throw new Error('pane failure');
  });
  coordinator.schedule({}, () => seen.push('sibling updated'));
  flush(0);
  assert.deepEqual(seen, ['sibling updated']);
});

test('only interrupted durable creations are retried, not application errors', async () => {
  let attempts = 0,
    recoveries = 0;
  const result = await recoverableCreation(
    async () => {
      attempts++;
      if (attempts === 1)
        throw Object.assign(new Error('lost receipt'), { code: 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED' });
      return 'same-session';
    },
    async () => {
      recoveries++;
    }
  );
  assert.equal(result, 'same-session');
  assert.equal(attempts, 2);
  assert.equal(recoveries, 1);
  await assert.rejects(
    recoverableCreation(
      async () => {
        throw new Error('invalid project');
      },
      async () => {
        throw new Error('must not retry');
      }
    ),
    /invalid project/
  );
});
