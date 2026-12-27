import assert from 'node:assert/strict';
import test from 'node:test';
import { EventEmitter } from 'node:events';
import { BrowserGuestStateStore } from './host-state.ts';
import { observationActions } from './actions/observe.ts';
import { createBrowserPageState } from './page-state.ts';
import { normalizeAgentUrl, assertResolvedAddressAllowed } from './url-policy.ts';

const page = () =>
  Object.assign(new EventEmitter(), {
    getURL: () => 'https://fixture.example/',
    getTitle: () => 'Fixture',
    getZoomFactor: () => 1,
    isLoading: () => false,
  });
test('canonical IPv4-mapped private and metadata addresses are rejected', () => {
  for (const address of ['::ffff:192.168.1.1', '::ffff:c0a8:101', '::ffff:a9fe:a9fe', '0:0:0:0:0:ffff:0a00:0001']) {
    assert.throws(() => normalizeAgentUrl(`http://[${address}]/`), /private|metadata/);
  }
  assert.match(normalizeAgentUrl('http://[::ffff:8.8.8.8]/'), /808:808/);
  assert.throws(() => normalizeAgentUrl('http://[::ffff:a9fe:a9fe]/', { allowPrivateNetwork: true }), /metadata/);
  assert.throws(
    () => assertResolvedAddressAllowed('::ffff:a9fe:a9fe', 'fixture.example', { allowPrivateNetwork: true }),
    /metadata/
  );
});

test('cookie values stay private and known secrets remain masked in reads after navigation', async () => {
  const guest = page();
  const state = new BrowserGuestStateStore();
  const secret = 'opaque-credential-fixture-1234';
  state.rememberSecret(guest, secret);
  state.for(guest).refSet = { snapshotId: 'old' };
  state.beginDocument(guest);
  assert.equal(state.for(guest).refSet, undefined);
  const read = await observationActions.read({
    guest,
    command: { action: 'read' },
    services: {
      state,
      documents: {
        readPage: async () => ({
          url: guest.getURL(),
          title: 'Fixture',
          text: secret,
          total: secret.length,
          offset: 0,
        }),
      },
    },
  });
  assert.ok(!read.text.includes(secret));
  const cookies = createBrowserPageState({
    partitionSession: { cookies: { get: async () => [{ name: 'sid', value: secret, httpOnly: true }] } },
    urlPolicy: () => ({}),
  });
  assert.ok(!(await cookies.cookiesResult(guest, { action: 'cookies' })).text.includes(secret));
});
