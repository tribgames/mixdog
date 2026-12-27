// A wait for a thread's fold never leaves its listener behind, whichever way the wait ends.
import assert from 'node:assert/strict';
import test from 'node:test';
import { foldTranscript } from './remote-protocol-chat.ts';

function fake(resume) {
  const store = new Set();
  const status = new Set();
  const origin = {};
  return {
    store: {
      subscribe: (listener) => {
        store.add(listener);
        return () => store.delete(listener);
      },
      thread: () => ({ state: { origin, history: 'older', coreItems: [1], held: undefined } }),
    },
    on: (listener) => {
      status.add(listener);
      return () => status.delete(listener);
    },
    resumeThread: resume,
    call: async () => ({}),
    pendingServerRequests: () => [],
    emitStore: (change) => {
      for (const listener of [...store]) listener(change);
    },
    emitStatus: (event) => {
      for (const listener of [...status]) listener(event);
    },
    listeners: () => store.size + status.size,
  };
}

test('a page waits through a reconnect for its snapshot and ends, unsubscribed, when the client closes', async () => {
  const client = fake(async () => ({ subscription: { mode: 'snapshot' } }));
  const page = foldTranscript(client).page('t', { items: [] }, 10);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(client.listeners(), 2);
  client.emitStatus({ type: 'status', status: { state: 'reconnecting' } });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(client.listeners(), 2, 'a reconnect is not the end of the wait: the snapshot may still land');
  client.emitStatus({ type: 'status', status: { state: 'closed' } });
  assert.equal(await page, false);
  assert.equal(client.listeners(), 0);
});
