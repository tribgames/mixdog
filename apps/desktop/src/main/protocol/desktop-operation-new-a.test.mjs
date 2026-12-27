// The first half of the operations that had no Rust op: section reads, ignored deletions, refused deletions and
// the browser surface notification.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createOperationLane } from './desktop-operation-route.ts';

const entry = (section, key, value) => ({ section, key, revision: 1, value });
function lane(entries, host = {}, status = 'ready') {
  const notified = [];
  const calls = [];
  return {
    notified,
    calls,
    lane: createOperationLane({
      protocol: {
        whenAppSnapshot: async () => ({ status, entries }),
        notify: (method, params) => notified.push({ method, params }),
        call: async (method, params) => calls.push({ method, params }),
      },
      host,
    }),
  };
}

const CONFIG = [
  entry('config', 'desktop', {
    keepAwake: false,
    activityRailPins: { revision: 4 },
    editor: { markdownDefaultView: 'rich' },
  }),
  entry('config', 'agent', { autoClear: { enabled: false } }),
  entry('config', 'notifications', {
    migratedAt: 100,
    devices: { pc: { scope: 'bots' } },
    overrides: [
      { target: { kind: 'agent', id: 'a1' }, setting: { mode: 'muted', until: null } },
      { target: { kind: 'agent', id: 'a2' }, setting: { mode: 'muted', until: 1 } },
      { target: { kind: 'bad', id: 'x' }, setting: { mode: 'always' } },
    ],
  }),
];

test('a section read that arrives before the first snapshot waits for it instead of failing', async () => {
  let settle;
  const folded = new Promise((resolve, reject) => (settle = { resolve, reject }));
  const l = createOperationLane({
    protocol: {
      whenAppSnapshot: () => folded,
      notify() {},
      call: async () => ({}),
    },
  });
  let answered;
  const reads = ['readSettings', 'listConversationNotifications'].map((name) =>
    l.invoke(name, []).then((value) => (answered = [name, value]))
  );
  // An operation that reads no section is answered without the snapshot.
  assert.equal(await l.invoke('readZoom', []), 1);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(answered, undefined, 'nothing is answered from an empty store before the first snapshot');
  settle.resolve({ status: 'ready', entries: CONFIG });
  await Promise.all(reads);
  assert.equal((await l.invoke('readSettings', [])).keepAwake, false, 'read from the snapshot that was folded');
  // A handshake that failed is every waiting read's failure.
  const failed = createOperationLane({
    protocol: {
      whenAppSnapshot: () => Promise.reject(new Error('core refused')),
      notify() {},
      call: async () => ({}),
    },
  });
  await assert.rejects(failed.invoke('readSettings', []), /core refused/);
  // After the first snapshot a link that went down keeps answering from its last values.
  assert.equal((await lane(CONFIG, {}, 'reconnecting').lane.invoke('readSettings', [])).keepAwake, false);
});
