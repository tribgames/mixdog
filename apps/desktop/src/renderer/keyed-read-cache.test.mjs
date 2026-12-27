import assert from 'node:assert/strict';
import test from 'node:test';

import { createKeyedReadCache } from './keyed-read-cache.ts';

/** A host read the test answers by hand, counting how many were made. */
function hostReads() {
  const pending = [];
  return {
    pending,
    reader: () => {
      const answer = Promise.withResolvers();
      pending.push(answer);
      return answer.promise;
    },
  };
}

test('an older read answering after a write never replaces the written value', async () => {
  const cache = createKeyedReadCache();
  const host = hostReads();
  let notified = 0;
  cache.subscribe('bot', () => notified++);
  const read = cache.load('bot', host.reader);
  cache.write('bot', ['toggled off']);
  host.pending[0].resolve(['before the toggle']);
  await read;
  assert.deepEqual(cache.peek('bot'), ['toggled off']);
  assert.equal(notified, 1);
});
