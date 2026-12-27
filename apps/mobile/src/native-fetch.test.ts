import assert from 'node:assert/strict';
import test from 'node:test';

import { createNativeFetch } from './native-fetch.ts';

test('an aborted signal rejects a native request that never answers', async () => {
  const fetcher = createNativeFetch(() => new Promise(() => {}));
  const pending = new AbortController();
  setTimeout(() => pending.abort(), 20);
  await assert.rejects(
    fetcher('https://r.example/x', { signal: pending.signal }),
    (e: Error) => e.name === 'AbortError'
  );
  const controller = new AbortController();
  controller.abort();
  await assert.rejects(
    fetcher('https://r.example/x', { signal: controller.signal }),
    (e: Error) => e.name === 'AbortError'
  );
});
