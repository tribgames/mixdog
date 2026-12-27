import assert from 'node:assert/strict';
import test from 'node:test';

test('a stub pool is read through listAgentPool, and a read a newer push overtook is dropped', async () => {
  const { agentPoolStore, startAgentPool } = await import('./agent-activity-model.ts');
  const { sectionStoreFor } = await import('./section-store.ts');
  const rows = [{ sessionId: 'c1', ownerSessionId: 'lead', agent: 'worker', idleSince: 5 }];
  let reads = 0;
  let push = () => {};
  let release = () => {};
  const entry = (revision, value) => ({ section: 'agentPool', key: null, revision, value });
  const host = {
    sections: {
      snapshot: async () => ({ status: 'ready', entries: [entry(2, null)] }),
      subscribe: (next) => {
        push = next;
        return () => {};
      },
    },
    listAgentPool: () => {
      reads += 1;
      return reads === 1
        ? new Promise((resolve) => (release = () => resolve([{ ...rows[0], stale: true }])))
        : Promise.resolve(rows);
    },
  };
  await sectionStoreFor(host).ready();
  const store = agentPoolStore(host);
  startAgentPool(store);
  assert.equal(store.getSnapshot(), null);
  assert.equal(store.getListing(), null);
  // A second stub push overtakes the first, still pending, read.
  push({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry: entry(3, null) }] });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(store.getSnapshot(), rows);
  assert.deepEqual(store.getListing(), rows);
  release();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(store.getSnapshot(), rows);
  assert.ok(reads >= 2);
});
