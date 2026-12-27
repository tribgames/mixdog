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
