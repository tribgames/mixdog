import assert from 'node:assert/strict';
import test from 'node:test';
import { startRestoredSessionReads } from './boot-session-read.ts';
import { previewSessionTranscript, requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { enforceRendererCacheBudget } from './renderer-cache-budget.ts';
import { createPaneLeaf } from './pane-layout.ts';

const PANE_LAYOUT_KEY = 'mixdog.desktop.pane-layout.v1';

function storedLayout(selection) {
  const leaf = createPaneLeaf(selection, 'leaf_a');
  return JSON.stringify({ layout: leaf, focusedLeafId: leaf.id });
}

function fixture(t, { layout = null, file = null, remote = false, prefetchSession, previewSession }) {
  const prior = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const values = new Map(layout === null ? [] : [[PANE_LAYOUT_KEY, layout]]);
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      setTimeout,
      clearTimeout,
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

test('a warm-up preview of a recent session is not held for a pane, while a preview a pane is about to show is', async (t) => {
  fixture(t, {
    previewSession: async (id) => ({
      sessionId: id,
      items: [{ id: `${id}-row`, kind: 'user', text: 'x'.repeat(20_000) }],
    }),
  });
  assert.equal(await previewSessionTranscript('recent', { warmup: true }), true);
  assert.equal(await previewSessionTranscript('restored'), true);
  // A navigation that joins a warm-up still in flight holds what it lands.
  const joinedWarmup = previewSessionTranscript('joined', { warmup: true });
  const joined = previewSessionTranscript('joined');
  assert.equal(await joinedWarmup, true);
  assert.equal(await joined, true);
  enforceRendererCacheBudget(1_000);
  assert.equal(defaultSessionLaneStore.get('recent'), null, 'the warm-up seed makes room');
  assert.notEqual(defaultSessionLaneStore.get('restored'), null, 'the pending seed waits for the shown set');
  assert.notEqual(defaultSessionLaneStore.get('joined'), null, 'the joined seed waits for the shown set');
});

test('the profile-file layout restores when localStorage has none', (t) => {
  const calls = [];
  fixture(t, {
    file: storedLayout({ kind: 'session', id: 'from_file' }),
    prefetchSession: async (id) => calls.push(id) > 0,
  });
  startRestoredSessionReads();
  assert.deepEqual(calls, ['from_file']);
});

for (const [name, layout] of [
  ['nothing stored', null],
  ['the stored pane shows New task', storedLayout({ kind: 'new' })],
  ['a malformed layout', '{not json'],
]) {
  test(`no read without a restored session: ${name}`, (t) => {
    const calls = [];
    fixture(t, { layout, prefetchSession: async (id) => calls.push(id) > 0 });
    startRestoredSessionReads();
    assert.deepEqual(calls, []);
  });
}

test('a remote renderer leaves the read to its view sync', (t) => {
  const calls = [];
  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'restored' }),
    remote: true,
    prefetchSession: async (id) => calls.push(id) > 0,
  });
  startRestoredSessionReads();
  assert.deepEqual(calls, []);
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

test('a boot read that fails with nobody waiting leaves a later pane read a fresh request', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls = [];
  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'flaky' }),
    prefetchSession: async (id) => {
      calls.push(id);
      return calls.length > 3;
    },
  });
  startRestoredSessionReads();
  await backoff(t);
  await backoff(t);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.length, 3);
  assert.equal(await requestSessionRead('flaky'), true);
  assert.equal(calls.length, 4);
});

test('a pane that fails its own read is not retried again', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls = [];
  fixture(t, { prefetchSession: async (id) => calls.push(id) < 0 });
  const read = requestSessionRead('plain');
  await backoff(t);
  await backoff(t);
  assert.equal(await read, false);
  assert.equal(calls.length, 3);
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
