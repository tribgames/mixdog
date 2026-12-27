// createSectionsApi over a RendererConnection with a fake client: snapshot, store-change pushes, the closed method guard,
// scoped feeds, file watches, ports, and the sign-in feed, as the window IPC served them.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createRendererConnection } from './renderer-connection.ts';
import { createDirectContext } from './context.ts';
import { createSectionsApi } from './sections.ts';
import { createSectionStore } from '../section-store.ts';

function fakeClient() {
  const calls = [];
  const listeners = new Set();
  const storeListeners = new Set();
  const entries = new Map();
  return {
    calls,
    status: { state: 'ready' },
    store: {
      sections: (name) => [...entries.values()].filter((e) => e.section === name),
      section: (section, key = null) => entries.get(`${section}\0${key ?? ''}`),
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: (l) => {
        storeListeners.add(l);
        return () => storeListeners.delete(l);
      },
    },
    async call(method, params) {
      calls.push({ method, params });
      return {};
    },
    notify: () => undefined,
    subscribeApp: async () => undefined,
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    respond: () => undefined,
    pendingServerRequests: () => [],
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    close: async () => undefined,
    emit: (event) =>
      listeners.forEach((l) => {
        l(event);
      }),
    put(entry) {
      entries.set(`${entry.section}\0${entry.key ?? ''}`, entry);
      storeListeners.forEach((l) => {
        l({ type: 'section', section: entry.section, key: entry.key });
      });
    },
    /** An app snapshot of another core folded by the same client: the whole store swapped, each section announced, then `appSnapshot`. */
    refold(next) {
      const announced = [...entries.values(), ...next];
      entries.clear();
      for (const entry of next) entries.set(`${entry.section}\0${entry.key ?? ''}`, entry);
      for (const { section, key } of announced)
        storeListeners.forEach((l) => {
          l({ type: 'section', section, key });
        });
      storeListeners.forEach((l) => {
        l({ type: 'appSnapshot' });
      });
    },
  };
}

async function setup() {
  const client = fakeClient();
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  const { sections } = createSectionsApi(createDirectContext(connection));
  return { client, connection, sections };
}

/** The turn after a burst of store changes: the window is pushed once, then. */
const afterBurst = () => new Promise((resolve) => setTimeout(resolve, 0));

test('snapshot_and_store_change_push', async () => {
  const { client, sections } = await setup();
  client.put({ section: 'config', key: null, revision: 1, value: { a: 1 } });
  const snap = await sections.snapshot();
  assert.equal(snap.status, 'ready');
  assert.deepEqual(
    snap.entries.map((e) => e.section),
    ['config']
  );
  const pushes = [];
  sections.subscribe((p) => pushes.push(p));
  client.put({ section: 'config', key: null, revision: 2, value: { a: 2 } });
  await afterBurst();
  const change = pushes.find((p) => p.kind === 'sections');
  assert.equal(change.changes[0].entry.revision, 2);
});

test('replaced_connection_swaps_the_whole_store', async () => {
  const first = fakeClient();
  first.put({ section: 'config', key: null, revision: 5, value: 'old' });
  first.put({ section: 'projects', key: null, revision: 1, value: 'gone' });
  const clients = [first];
  const connection = createRendererConnection({ open: async () => clients.shift() });
  await connection.start();
  const store = createSectionStore(createSectionsApi(createDirectContext(connection)).sections);
  await store.ready();
  assert.equal(store.get('projects')?.value, 'gone');
  const next = fakeClient();
  clients.push(next);
  await connection.reopen();
  assert.equal(store.get('config')?.value, 'old', 'the new client holds nothing before it folds its snapshot');
  next.refold([{ section: 'config', key: null, revision: 1, value: 'new' }]);
  assert.equal(store.get('config')?.value, 'new', 'a restarted core numbers its revisions again');
  assert.equal(store.get('projects'), undefined, 'what the new store lacks is dropped');
  store.dispose();
});

test('a leg that came back to a restarted core hands the window the whole store', async () => {
  const { client, sections } = await setup();
  client.put({ section: 'config', key: null, revision: 5, value: 'old' });
  client.put({ section: 'projects', key: null, revision: 1, value: 'gone' });
  const store = createSectionStore(sections);
  await store.ready();
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  client.refold([{ section: 'config', key: null, revision: 1, value: 'new' }]);
  assert.equal(store.get('config')?.value, 'new', 'lower revisions of a restarted core are taken');
  assert.equal(store.get('projects'), undefined);
  assert.equal(store.status(), 'ready');
  store.dispose();
});

test('a reconnect that fails publishes the closed state with its reason: the window never keeps showing "reconnecting"', async () => {
  const client = fakeClient();
  let opens = 0;
  const connection = createRendererConnection({
    open: async () => {
      opens += 1;
      if (opens === 2) throw new Error('the core is still down');
      return client;
    },
  });
  await connection.start();
  const { sections } = createSectionsApi(createDirectContext(connection));
  const pushes = [];
  sections.subscribe((p) => p.kind === 'status' && pushes.push(p));
  client.emit({
    type: 'status',
    status: {
      state: 'closed',
      reason: { kind: 'versionRefused', reason: 'clientOutdated', serverVersion: '2', clientVersion: '1' },
    },
  });
  pushes.length = 0;
  await assert.rejects(sections.reconnect(), /still down/);
  assert.deepEqual(
    pushes.map((p) => p.status),
    ['reconnecting', 'closed']
  );
  assert.match(pushes.at(-1).link.closed.message, /still down/);
  assert.equal((await sections.snapshot()).status, 'closed');
});
