import assert from 'node:assert/strict';
import test from 'node:test';
import { startRestoredSessionReads } from './boot-session-read.ts';
import { previewSessionTranscript, requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { createPaneLeaf } from './pane-layout.ts';

const PANE_LAYOUT_KEY = 'mixdog.desktop.pane-layout.v1';

function storedLayout(selection) {
  const leaf = createPaneLeaf(selection, 'leaf_a');
  return JSON.stringify({ layout: leaf, focusedLeafId: leaf.id });
}

function fixture(
  t,
  {
    layout = null,
    file = null,
    remote = false,
    prefetchSession,
    previewSession,
    innerWidth = 1460,
    innerHeight = 864,
    storage = {},
  }
) {
  const prior = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const values = new Map([...Object.entries(storage), ...(layout === null ? [] : [[PANE_LAYOUT_KEY, layout]])]);
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      setTimeout,
      clearTimeout,
      innerWidth,
      innerHeight,
      localStorage: { getItem: (key) => values.get(key) ?? null },
      ...(remote ? { mixdogRemoteServer: 'https://relay.example' } : {}),
      mixdogDesktop: { prefetchSession, previewSession, readPaneLayoutFile: () => file },
    },
  });
  defaultSessionLaneStore.clear();
  t.after(() => {
    defaultSessionLaneStore.clear();
    if (prior) Object.defineProperty(globalThis, 'window', prior);
    else delete globalThis.window;
  });
}

/** Past one 120 ms retry pause on a mocked clock, once the failed attempt has settled. */
async function backoff(t) {
  await new Promise((resolve) => setImmediate(resolve));
  t.mock.timers.tick(120);
}
test('boot starts exactly one read for the restored session and the pane read joins it', async (t) => {
  const calls = [];
  const pending = Promise.withResolvers();
  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'restored' }),
    prefetchSession: (id) => {
      calls.push(id);
      return pending.promise;
    },
  });
  startRestoredSessionReads();
  assert.deepEqual(calls, ['restored'], 'started synchronously at boot, before any pane exists');
  // The pane mounts later and asks for the same session.
  const paneRead = requestSessionRead('restored');
  assert.deepEqual(calls, ['restored'], 'the pane read reuses the in-flight request');
  pending.resolve(true);
  assert.equal(await paneRead, true);
  assert.deepEqual(calls, ['restored']);
});

test('core-direct boot previews a restored transcript before registration without activating it', async (t) => {
  const calls = [];
  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'restored' }),
    prefetchSession: async (id) => calls.push(['activate', id]) > 0,
    previewSession: async (id) => {
      calls.push(['preview', id]);
      return { sessionId: id, items: [{ id: 'stored', kind: 'user', text: 'stored prompt' }] };
    },
  });
  startRestoredSessionReads();
  assert.equal(await previewSessionTranscript('restored'), true);
  assert.deepEqual(calls, [['preview', 'restored']]);
  assert.equal(defaultSessionLaneStore.get('restored').items[0].id, 'stored');
  assert.equal(defaultSessionLaneStore.liveSessionIds().has('restored'), false);
});

test('host not ready at boot: the pane that joined the failed boot read still loads', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls = [];
  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'early' }),
    // The host answers only from the fourth call on: the boot read's three
    // attempts all hit a host that is not ready.
    prefetchSession: async (id) => {
      calls.push(id);
      if (calls.length <= 3) throw new Error('Mixdog service startup timed out.');
      return true;
    },
  });
  startRestoredSessionReads();
  const paneRead = requestSessionRead('early');
  assert.equal(calls.length, 1, 'the pane joined the boot read');
  await backoff(t);
  await backoff(t);
  assert.equal(await paneRead, true, 'the boot read failed; the pane read its own');
  assert.equal(calls.length, 4, 'three failed boot attempts, then one fresh pane read');
});

test('an in-flight preview returns false and does not recreate a lane deleted and closed before it resolves', async (t) => {
  let resolvePreview;
  fixture(t, {
    previewSession: () =>
      new Promise((resolve) => {
        resolvePreview = resolve;
      }),
  });
  defaultSessionLaneStore.setShownSessionIds(['gone-preview']);
  const off = defaultSessionLaneStore.subscribe('gone-preview', () => {});
  const pending = previewSessionTranscript('gone-preview');
  await Promise.resolve();
  defaultSessionLaneStore.apply({ sessionId: 'gone-preview', snapshot: null, laneEnd: 'gone' });
  defaultSessionLaneStore.setShownSessionIds([]);
  off();
  defaultSessionLaneStore.sweepHidden();

  resolvePreview({ sessionId: 'gone-preview', items: [{ id: 'u1', kind: 'user', text: 'late' }] });
  assert.equal(await pending, false, 'rejected preview reports false');
  assert.equal(defaultSessionLaneStore.get('gone-preview'), null, 'deleted lane stays absent');
});
