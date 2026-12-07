import assert from 'node:assert/strict';
import test from 'node:test';

import { observeCoreForMain } from './core-observers.ts';

function setup() {
  let store;
  let event;
  const applied = [];
  const released = [];
  const forgotten = [];
  const pools = [];
  const listed = [];
  let pool;
  const entries = [
    { section: 'desktop-ignored', key: null, revision: 1, value: {} },
    { section: 'config', key: 'desktop', revision: 1, value: { keepAwake: false } },
  ];
  const connection = {
    onStoreChange: (l) => {
      store = l;
      return () => {
        store = null;
      };
    },
    onEvent: (l) => {
      event = l;
      return () => {
        event = null;
      };
    },
    snapshot: () => ({ status: 'ready', entries }),
    watchSection: (section, l) => {
      assert.equal(section, 'agentPool');
      pool = l;
      return () => {
        pool = null;
      };
    },
  };
  const off = observeCoreForMain({
    connection,
    applyDesktopSettings: (s) => applied.push(s),
    agentPool: (rows) => pools.push(rows),
    listAgentPool: () => new Promise((resolve) => listed.push(resolve)),
    releaseBrowserSession: (id) => released.push(id),
    forgetSuspendedBrowserSession: (id) => forgotten.push(id),
  });
  return {
    push: (c) => store?.(c),
    emit: (e) => event?.(e),
    pool: (entry) => pool?.(entry),
    applied,
    released,
    forgotten,
    pools,
    listed,
    off,
  };
}

test('a pool over the inline limit is read through the list, and a read a newer pool overtook is dropped', async () => {
  const t = setup();
  const held = [{ sessionId: 'child', parentSessionId: 'lead' }];
  t.pool({ section: 'agentPool', key: null, revision: 1, value: held });
  t.pool({ section: 'agentPool', key: null, revision: 2, value: { count: 900 } });
  assert.deepEqual(t.pools, [held], 'the rows held stay while the list is read');
  t.pool({ section: 'agentPool', key: null, revision: 3, value: { count: 901 } });
  t.listed[0]([{ sessionId: 'stale' }]);
  t.listed[1]([{ sessionId: 'a' }, { sessionId: 'b' }]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(t.pools, [held, [{ sessionId: 'a' }, { sessionId: 'b' }]]);
});

test('the agent pool the core pushes reaches main, whole, and an absent section is an empty pool', () => {
  const t = setup();
  const rows = [{ sessionId: 'child', parentSessionId: 'lead' }];
  t.pool({ section: 'agentPool', key: null, revision: 2, value: rows });
  t.pool(undefined);
  assert.deepEqual(t.pools, [rows, []]);
  t.off();
  t.pool({ section: 'agentPool', key: null, revision: 3, value: rows });
  assert.equal(t.pools.length, 2);
});

test('keep_awake_on_config_change', () => {
  const t = setup();
  t.push({ type: 'section', section: 'config', key: 'desktop' });
  assert.equal(t.applied.length, 1);
  assert.equal(t.applied[0].keepAwake, false);
  t.push({ type: 'section', section: 'config', key: 'notifications' });
  t.push({ type: 'section', section: 'usage', key: null });
  t.push({ type: 'thread', threadId: 'a' });
  assert.equal(t.applied.length, 1);
  t.off();
  t.push({ type: 'section', section: 'config', key: 'agent' });
  assert.equal(t.applied.length, 1);
});

test('release_on_thread_removed', () => {
  const t = setup();
  t.emit({ type: 'notification', notification: { method: 'thread/deleted', params: { threadId: 's1' } } });
  t.emit({ type: 'notification', notification: { method: 'thread/archived', params: { threadId: 's2' } } });
  t.emit({ type: 'notification', notification: { method: 'thread/closed', params: { threadId: 's3' } } });
  t.emit({ type: 'notification', notification: { method: 'thread/deleted', params: {} } });
  t.emit({ type: 'status', status: { state: 'ready' } });
  assert.deepEqual(t.released, ['s1']);
  assert.deepEqual(t.forgotten, ['s2', 's3']);
});

test('a paged config read that a newer change or the unsubscribe superseded is discarded', async () => {
  let store;
  let entries = [{ section: 'config', key: 'desktop', revision: 1, value: null }];
  const pending = [];
  const connection = {
    onStoreChange: (l) => {
      store = l;
      return () => {
        store = null;
      };
    },
    onEvent: () => () => undefined,
    snapshot: () => ({ status: 'ready', entries }),
    call: () => new Promise((resolve) => pending.push(resolve)),
    watchSection: () => () => undefined,
  };
  const applied = [];
  const off = observeCoreForMain({
    connection,
    applyDesktopSettings: (s) => applied.push(s),
    agentPool: () => undefined,
    listAgentPool: async () => [],
    releaseBrowserSession: () => undefined,
  });
  store({ type: 'section', section: 'config', key: 'desktop' });
  entries = [{ section: 'config', key: 'desktop', revision: 2, value: { keepAwake: true } }];
  store({ type: 'section', section: 'config', key: 'desktop' });
  assert.equal(applied.length, 1);
  pending[0]({ config: { desktop: { keepAwake: false } } });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(applied.length, 1);
  assert.equal(applied[0].keepAwake, true);
  entries = [{ section: 'config', key: 'desktop', revision: 3, value: null }];
  store({ type: 'section', section: 'config', key: 'desktop' });
  off();
  pending[1]({ config: { desktop: { keepAwake: false } } });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(applied.length, 1);
});
