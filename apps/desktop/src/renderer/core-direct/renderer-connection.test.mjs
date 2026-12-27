// RendererConnection over a fake ProtocolClient: the shared lanes run against it, the watches and the ports feed are this
// connection own, and a core failure comes out as the IPC path returned it.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createRendererConnection } from './renderer-connection.ts';

function fakeClient(answer = async () => ({ ok: true })) {
  const calls = [];
  const listeners = new Set();
  const storeListeners = new Set();
  const entries = [];
  return {
    calls,
    status: { state: 'ready' },
    store: {
      sections: (name) => entries.filter((e) => e.section === name),
      section: (name, key = null) => entries.find((e) => e.section === name && e.key === key),
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: (l) => {
        storeListeners.add(l);
        return () => storeListeners.delete(l);
      },
    },
    async call(method, params) {
      calls.push({ method, params });
      return answer(method, params);
    },
    notify: (method, params) => calls.push({ notify: method, params }),
    subscribeApp: async () => undefined,
    resumeThread: async (threadId, win) => {
      calls.push({ method: 'thread/resume', params: { threadId, window: win } });
      return {};
    },
    unsubscribeThread: async (threadId) => void calls.push({ method: 'thread/unsubscribe', params: { threadId } }),
    respond: () => undefined,
    pendingServerRequests: () => [],
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    close: async () => undefined,
    foldAppSnapshot: (next = []) => {
      entries.splice(0, entries.length, ...next);
      for (const entry of next) {
        storeListeners.forEach((l) => {
          l({ type: 'section', section: entry.section, key: entry.key });
        });
      }
      storeListeners.forEach((l) => {
        l({ type: 'appSnapshot' });
      });
    },
    emit: (event) =>
      listeners.forEach((l) => {
        l(event);
      }),
  };
}
async function opened(answer) {
  const client = fakeClient(answer);
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  return { client, connection };
}
const win = () => ({
  seen: [],
  lost: [],
  fsLost: [],
  pushes: [],
  push(p) {
    this.pushes.push(p);
  },
  notification(m, p) {
    this.seen.push([m, p]);
  },
  loginFeedLost(f) {
    this.lost.push(f);
  },
  fsWatchLost(id) {
    this.fsLost.push(id);
  },
});

test('watches_restored_after_reconnect', async () => {
  const { client, connection } = await opened();
  const w = win();
  connection.attach(w);
  await connection.watchFiles(w, { watchId: 'w1' });
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  assert.equal(client.calls.filter((c) => c.method === 'fs/watch').length, 2);
});

test('a watch whose restore the connection dropped again is restored at the next ready; one the core refused is let go', async () => {
  let failRestore = null;
  const { client, connection } = await opened(async (method, params) => {
    if (method === 'fs/watch' && failRestore) throw failRestore(params.watchId);
    return {};
  });
  const w = win();
  connection.attach(w);
  await connection.watchFiles(w, { watchId: 'w1', path: '/a' });
  await connection.watchFiles(w, { watchId: 'w2', path: '/b' });
  failRestore = (watchId) =>
    Object.assign(new Error(watchId), {
      detail:
        watchId === 'w1'
          ? { kind: 'connectionLost' }
          : { kind: 'rpc', code: -32603, reason: undefined, message: 'ENOENT', data: undefined },
    });
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(w.fsLost, ['w2'], 'a watch the core refused notifies its window that it is lost');
  failRestore = null;
  client.calls.length = 0;
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  assert.deepEqual(
    client.calls.filter((c) => c.method === 'fs/watch').map((c) => c.params.watchId),
    ['w1']
  );
});

const absent = Object.assign(new Error('x'), {
  detail: { kind: 'rpc', code: -32602, data: { reason: 'invalidParams' } },
});
const mediaUpdate = (value) => ({
  method: 'job/section',
  params: { section: 'mediaJobs', key: 'j1', revision: 1, value },
  feed: { id: 'media:j1' },
});

test('scoped_feed_absent_and_resubscribed_after_reconnect', async () => {
  let missing = true;
  const { client, connection } = await opened(async (method) => {
    if (method === 'feed/subscribe' && missing) throw absent;
    return { ok: true };
  });
  const w = win();
  connection.attach(w);
  assert.deepEqual(await connection.watchFeed(w, 'media:j9'), { absent: true });
  missing = false;
  await connection.watchFeed(w, 'media:j1');
  client.emit({ type: 'notification', notification: mediaUpdate({ s: 1 }) });
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  assert.equal(client.calls.filter((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:j1').length, 2);
  missing = true;
  client.emit({ type: 'status', status: { state: 'reconnecting' } });
  client.emit({ type: 'status', status: { state: 'ready' } });
  await new Promise((r) => setImmediate(r));
  assert.equal(w.pushes.at(-1).changes[0].entry, null, 'a feed the core no longer holds is removed');
  missing = false;
});

test('a first open that fails is opened again by the next call, once for the callers waiting', async () => {
  let opens = 0;
  const client = fakeClient();
  const connection = createRendererConnection({
    open: async () => {
      opens += 1;
      if (opens === 1) throw new Error('the port did not arrive');
      return client;
    },
  });
  await assert.rejects(connection.start(), /port did not arrive/);
  assert.equal(connection.status, 'closed');
  assert.equal(connection.link().closed?.cause, 'failed');
  assert.match(connection.link().closed?.message ?? '', /port did not arrive/);
  const [a, b] = await Promise.all([
    connection.call('thread/read', { threadId: 't' }),
    connection.call('thread/read', { threadId: 't' }),
  ]);
  assert.deepEqual([a, b], [{ ok: true }, { ok: true }]);
  assert.equal(opens, 2, 'one new open served both calls');
  assert.equal(connection.status, 'ready');
  assert.equal(connection.link().closed, null);
});

test('a connection the core refused for its version says why, and a call or a reconnect opens it anew', async () => {
  let opens = 0;
  const clients = [fakeClient(), fakeClient()];
  const connection = createRendererConnection({ open: async () => clients[opens++] });
  await connection.start();
  clients[0].emit({
    type: 'status',
    status: {
      state: 'closed',
      reason: { kind: 'versionRefused', reason: 'clientOutdated', serverVersion: '2', clientVersion: '1' },
    },
  });
  assert.equal(connection.status, 'closed');
  assert.equal(connection.link().closed?.cause, 'clientOutdated');
  await connection.reopen();
  assert.equal(connection.status, 'ready');
  assert.equal(connection.link().closed, null);
  clients[1].emit({ type: 'status', status: { state: 'reconnecting', attempt: 3 } });
  assert.deepEqual(connection.link(), { attempt: 3, closed: null });
  assert.equal(opens, 2);
});
