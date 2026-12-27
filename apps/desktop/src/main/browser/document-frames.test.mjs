import assert from 'node:assert/strict';
import test from 'node:test';
import { EventEmitter } from 'node:events';
import { createBrowserFrameCollector } from './document-frames.ts';

// Drains the already-resolved microtasks of the mocked CDP calls (no real I/O)
// before asserting that a pending collection has not finished.
const tick = () => new Promise((resolve) => setImmediate(resolve));

test('a failed frame drains in-flight sibling reads and never becomes empty page text', async () => {
  const sibling = Promise.withResolvers();
  const failure = new Error('frame lost');
  let finished = false;
  const collect = createBrowserFrameCollector({
    sessions: () => new Map(),
    cdp: {
      guestDebugger: async () => new EventEmitter(),
      call: async (_guest, method, args) => {
        if (method === 'Page.getFrameTree')
          return {
            frameTree: {
              frame: { id: 'root' },
              childFrames: [{ frame: { id: 'child' } }],
            },
          };
        if (method === 'Page.createIsolatedWorld') return { executionContextId: args.frameId };
        if (args.contextId === 'root') throw failure;
        await sibling.promise;
        return { result: { value: 'child text' } };
      },
    },
  });
  const pending = collect(new EventEmitter(), 'test-expression');
  void pending.then(
    () => {
      finished = true;
    },
    () => {
      finished = true;
    }
  );
  await tick();
  assert.equal(finished, false);
  sibling.resolve();
  await assert.rejects(pending, (error) => error === failure);
});
