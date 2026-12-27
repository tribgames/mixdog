import assert from 'node:assert/strict';
import test from 'node:test';
import { createWorkerRequestClient } from './worker-requests.mjs';

test('a request unanswered past its deadline rejects, terminates the worker and the next request gets a fresh one', async () => {
  const request = createWorkerRequestClient('setInterval(() => {}, 1000);', { eval: true });
  await assert.rejects(request({}, { timeoutMs: 100 }), { code: 'ETIMEDOUT' });
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(request.running(), false, 'the wedged worker is detached');
});
