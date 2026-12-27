import assert from 'node:assert/strict';
import test from 'node:test';

import { deferredModule } from './deferred-module.ts';

test('a failed import clears itself so the next load retries', async () => {
  let attempts = 0;
  const module = deferredModule(async () => {
    attempts += 1;
    if (attempts === 1) throw new Error('chunk fetch failed');
    return { value: 'surface' };
  });
  await assert.rejects(module.load(), /chunk fetch failed/);
  assert.equal(module.peek(), null);
  assert.deepEqual(await module.load(), { value: 'surface' });
  assert.equal(attempts, 2);
});
