import assert from 'node:assert/strict';
import test from 'node:test';
import { createCoreLocalPages } from './core-local-pages.ts';

function fakeOwner(id) {
  const listeners = [];
  return {
    id,
    destroyed: false,
    isDestroyed() {
      return this.destroyed;
    },
    once(_event, listener) {
      listeners.push(listener);
    },
    destroy() {
      this.destroyed = true;
      for (const l of listeners) l();
    },
    count: () => listeners.length,
  };
}

function fakeCore() {
  const calls = [];
  const state = { down: false, origin: 'http://127.0.0.1:1' };
  const invoke = async (name, args) => {
    calls.push([name, args]);
    if (state.down) throw new Error('link down');
    if (name === 'localPageOrigin') return state.origin;
    if (name === 'localPageUrlIn') return `${state.origin}/p/${args[3]}`;
    return undefined;
  };
  return { calls, state, invoke };
}

test('a destroyed owner is refused before any core call', async () => {
  const core = fakeCore();
  const pages = createCoreLocalPages(core.invoke);
  const owner = fakeOwner(7);
  owner.destroyed = true;
  await assert.rejects(pages.url('/r', 'a.html', { owner }), /preview owner is closed/);
  assert.equal(core.calls.length, 0);
});

test('no token and no owner send no token or owner id (an empty token is not a grant)', async () => {
  const core = fakeCore();
  const pages = createCoreLocalPages(core.invoke);
  await pages.url('/r', 'a.html', { accessToken: '' });
  await pages.url('/r', 'b.html');
  assert.deepEqual(core.calls[0], ['localPageUrlIn', ['/r', 'a.html', undefined, undefined]]);
  assert.deepEqual(core.calls[1], ['localPageUrlIn', ['/r', 'b.html', undefined, undefined]]);
});

test('a revoke that fails is queued and flushed by the next refresh', async () => {
  const core = fakeCore();
  const pages = createCoreLocalPages(core.invoke);
  const owner = fakeOwner(3);
  await pages.url('/r', 'a.html', { owner, ownerId: 'w' });
  core.state.down = true;
  owner.destroy();
  await new Promise((r) => setImmediate(r));
  core.state.down = false;
  core.calls.length = 0;
  await pages.refresh();
  assert.deepEqual(
    core.calls.map((c) => c[0]),
    ['localPageOrigin', 'localPageRevokeOwner']
  );
  core.calls.length = 0;
  await pages.refresh();
  assert.deepEqual(
    core.calls.map((c) => c[0]),
    ['localPageOrigin']
  );
});

test('virtual sends each file as base64 with its type and revokes with the owner', async () => {
  const core = fakeCore();
  const pages = createCoreLocalPages(core.invoke);
  const owner = fakeOwner(9);
  await pages.virtual({ 'index.html': { type: 'text/html', body: Buffer.from('<p>') } }, { owner, ownerId: 'uuid-9' });
  assert.deepEqual(core.calls[0], [
    'localPageVirtualIn',
    [[{ path: 'index.html', dataBase64: Buffer.from('<p>').toString('base64'), type: 'text/html' }], 'uuid-9'],
  ]);
  owner.destroy();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(core.calls.at(-1), ['localPageRevokeOwner', ['uuid-9']]);
  owner.destroyed = true;
  await assert.rejects(pages.virtual({}, { owner }), /preview owner is closed/);
});

test('revokeOwner revokes one virtual lease immediately and owner destroy revokes only remaining leases', async () => {
  const core = fakeCore();
  const pages = createCoreLocalPages(core.invoke);
  const owner = fakeOwner(11);
  await pages.virtual({ 'a.html': { type: 'text/html', body: Buffer.from('a') } }, { owner, ownerId: 'wc:11:v1' });
  await pages.virtual({ 'b.html': { type: 'text/html', body: Buffer.from('b') } }, { owner, ownerId: 'wc:11:v2' });
  assert.equal(owner.count(), 1, 'destroy listener registered once for multiple ownerIds');

  await pages.revokeOwner('wc:11:v1');
  assert.deepEqual(core.calls.at(-1), ['localPageRevokeOwner', ['wc:11:v1']]);

  core.calls.length = 0;
  owner.destroy();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(core.calls, [['localPageRevokeOwner', ['wc:11:v2']]]);
});
