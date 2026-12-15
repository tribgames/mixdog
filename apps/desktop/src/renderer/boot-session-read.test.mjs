import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  restoredUncoveredRailSessionIds,
  startRestoredSessionReads,
  storedRightDockCoversSession,
} from './boot-session-read.ts';
import { previewSessionTranscript, requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { enforceRendererCacheBudget } from './renderer-cache-budget.ts';
import { createPaneLeaf } from './pane-layout.ts';
import {
  PANE_DOCK_FILE_SURFACE,
  PANE_DOCK_FILES_SURFACE,
  PANE_DOCK_TERMINAL_SURFACE,
  PANE_SIDE_DOCK_KEY,
} from './pane-side-dock-model.ts';
import { SESSION_DOCK_SURFACES_KEY } from './session-side-surface-policy.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { useVisibleSessions } from './use-visible-sessions.ts';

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
  const values = new Map([
    ...Object.entries(storage),
    ...(layout === null ? [] : [[PANE_LAYOUT_KEY, layout]]),
  ]);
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

test('a pane joining a restored preview shares the read and keeps the seed until the next shown set', async (t) => {
  const reads = [];
  fixture(t, {
    previewSession: async (id) => {
      reads.push(id);
      return { sessionId: id, items: [{ id: `${id}-row`, kind: 'user', text: 'x'.repeat(20_000) }] };
    },
  });
  const restoring = previewSessionTranscript('restored');
  const joined = previewSessionTranscript('restored');
  assert.equal(await restoring, true);
  assert.equal(await joined, true);
  assert.deepEqual(reads, ['restored']);
  enforceRendererCacheBudget(1_000);
  assert.notEqual(defaultSessionLaneStore.get('restored'), null, 'the pending seed waits for the shown set');
});

test('the profile-file layout restores when localStorage has none', (t) => {
  const calls = [];
  fixture(t, {
    file: storedLayout({ kind: 'session', id: 'from_file' }),
    prefetchSession: async (id) => calls.push(id) > 0,
  });
  startRestoredSessionReads();
  assert.deepEqual(calls, ['from_file']);
  window.localStorage.getItem = () => {
    throw new Error('storage unavailable');
  };
  assert.deepEqual(restoredUncoveredRailSessionIds(), ['from_file']);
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

test('a delayed restored preview after shown then closed is discarded and leaves no pinned seed', async (t) => {
  const { window: win, root } = installTestDom(t, { rootId: 'root' });
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());
  const pending = Promise.withResolvers();
  let calls = 0;
  win.mixdogDesktop = {
    previewSession: () => {
      calls += 1;
      return pending.promise;
    },
    setVisibleSessions: async () => true,
  };
  function Visible({ ids }) {
    useVisibleSessions(ids);
    return null;
  }

  const restoring = previewSessionTranscript('restored-closed');
  const joined = previewSessionTranscript('restored-closed');
  assert.equal(joined, restoring, 'joined preview shares one in-flight request');
  await Promise.resolve();
  assert.equal(calls, 1, 'joined preview shares one IPC read');
  await act(async () => root.render(React.createElement(Visible, { ids: ['restored-closed'] })));
  await act(async () => root.render(React.createElement(Visible, { ids: [] })));

  pending.resolve({
    sessionId: 'restored-closed',
    items: [{ id: 'stale', kind: 'user', text: 'x'.repeat(20_000) }],
  });
  assert.equal(await restoring, false, 'late preview after close resolves false');
  assert.equal(await joined, false, 'joined preview after close resolves false');
  assert.equal(defaultSessionLaneStore.get('restored-closed'), null, 'closed session is not seeded late');
  defaultSessionLaneStore.sweepHidden();
  enforceRendererCacheBudget(1_000);
  assert.equal(defaultSessionLaneStore.get('restored-closed'), null, 'no stale seed survives sweep or budget');
});

test('a boot preview that resolves after registration while still shown seeds normally and releases on close', async (t) => {
  const { window: win, root } = installTestDom(t, { rootId: 'root' });
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());
  const pending = Promise.withResolvers();
  let calls = 0;
  win.mixdogDesktop = {
    previewSession: () => {
      calls += 1;
      return pending.promise;
    },
    setVisibleSessions: async () => true,
  };
  function Visible({ ids }) {
    useVisibleSessions(ids);
    return null;
  }

  const restoring = previewSessionTranscript('restored-shown');
  const joined = previewSessionTranscript('restored-shown');
  assert.equal(joined, restoring);
  await Promise.resolve();
  assert.equal(calls, 1);
  await act(async () => root.render(React.createElement(Visible, { ids: ['restored-shown'] })));
  pending.resolve({
    sessionId: 'restored-shown',
    items: [{ id: 'late-valid', kind: 'user', text: 'x'.repeat(20_000) }],
  });
  assert.equal(await restoring, true, 'late valid preview still seeds a shown session');
  assert.equal(await joined, true, 'joined caller shares the valid preview result');
  assert.equal(defaultSessionLaneStore.get('restored-shown')?.items?.[0]?.id, 'late-valid');
  assert.equal(
    await previewSessionTranscript('unshown-session'),
    false,
    'unshown session does not preview while visibility is registered'
  );
  assert.equal(calls, 1, 'unshown session issues no preview IPC');

  await act(async () => root.render(React.createElement(Visible, { ids: [] })));
  defaultSessionLaneStore.sweepHidden();
  enforceRendererCacheBudget(1_000);
  assert.equal(defaultSessionLaneStore.get('restored-shown'), null, 'closing releases the seed to sweep and budget');
});

test('restoredUncoveredRailSessionIds skips narrow panes and panes covered by an open right-side dock', (t) => {
  const single = storedLayout({ kind: 'session', id: 'wide-open' });

  // Wide window, dock closed -> uncovered.
  fixture(t, { layout: single, innerWidth: 1460, innerHeight: 864 });
  assert.deepEqual(restoredUncoveredRailSessionIds(), ['wide-open']);

  fixture(t, {
    layout: storedLayout({ kind: 'session', id: 'sess_home_lead' }),
    storage: { 'mixdog.desktop.routines-tile-open.v1': 'open' },
  });
  assert.deepEqual(restoredUncoveredRailSessionIds(), [], 'a restored Routines panel covers the home rail');

  // Narrow window where workspace width after rail + sidebar cannot fit sessionRailFit -> covered.
  fixture(t, { layout: single, innerWidth: 960, innerHeight: 864 });
  assert.deepEqual(restoredUncoveredRailSessionIds(), [], 'narrow pane skips boot context warmup');

  // Split panes where one pane is wide enough and the other is too narrow.
  const wideLeaf = createPaneLeaf({ kind: 'session', id: 'wide-side' }, 'leaf_wide');
  const narrowLeaf = createPaneLeaf({ kind: 'session', id: 'narrow-side' }, 'leaf_narrow');
  const split = JSON.stringify({
    layout: { type: 'split', direction: 'row', ratio: 0.65, first: wideLeaf, second: narrowLeaf },
    focusedLeafId: 'leaf_wide',
  });
  fixture(t, { layout: split, innerWidth: 1460, innerHeight: 864 });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    ['wide-side'],
    'only the split pane with enough room for the session rail warms at boot'
  );

  // Wide window, shared right-side dock open on the pane -> covered.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({ leaf_a: { open: true, view: 'pull-requests', surface: '' } }),
    },
  });
  assert.deepEqual(restoredUncoveredRailSessionIds(), [], 'open right-side dock covers rail and skips warmup');

  // Persisted session-owned view (`session-diff`) folds closed on boot, leaving the rail uncovered.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({ leaf_a: { open: true, view: 'session-diff', surface: '' } }),
    },
  });
  assert.deepEqual(restoredUncoveredRailSessionIds(), ['wide-open'], 'session-owned view folds closed on boot');

  // Wide window, dock open at the bottom -> does not cover the right-hand session rail.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({ leaf_a: { open: true, view: 'pull-requests', surface: '' } }),
      'mixdog.desktop.side-panel-position.v1': 'bottom',
    },
  });
  assert.deepEqual(restoredUncoveredRailSessionIds(), ['wide-open'], 'bottom dock leaves session rail uncovered');

  // Side-panel mode keep-open defaults an unseen pane to the first right-side view (`routines`, session-owned),
  // which `sessionSideDockEntryForSession` folds on a plain session, leaving the rail uncovered.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: { 'mixdog.desktop.side-panel-mode.v1': 'keep-open' },
  });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    ['wide-open'],
    'keep-open folds session-owned default view on a plain session'
  );

  // 900px desktop window still keeps the sidebar open (> 760px), leaving too little workspace width for the rail.
  fixture(t, { layout: single, innerWidth: 900, innerHeight: 864 });
  assert.deepEqual(restoredUncoveredRailSessionIds(), [], '900px window accounts for open sidebar and skips warmup');

  // Height-driven collapse of a vertical split leaves only the focused pane visible.
  const topLeaf = createPaneLeaf({ kind: 'session', id: 'top-focused' }, 'leaf_top');
  const bottomLeaf = createPaneLeaf({ kind: 'session', id: 'bottom-collapsed' }, 'leaf_bottom');
  const verticalSplit = JSON.stringify({
    layout: { type: 'split', direction: 'column', ratio: 0.5, first: topLeaf, second: bottomLeaf },
    focusedLeafId: 'leaf_top',
  });
  fixture(t, { layout: verticalSplit, innerWidth: 1460, innerHeight: 300 });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    ['top-focused'],
    'short window collapses vertical split to focused pane only'
  );

  // Destination session with a held open right-side dock is detected as covered even when the current session is uncovered.
  const sampleFolder = { project: 'C:/p', rel: 'src', nonce: 1 };
  const sampleFile = { path: 'C:/p/src/a.ts', rel: 'src/a.ts', label: 'a.ts', project: 'C:/p', nonce: 1, openedAt: 1 };
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({
        leaf_a: {
          open: false,
          owner: 'wide-open',
          folder: sampleFolder,
          surface: PANE_DOCK_FILES_SURFACE,
          held: {
            'dest-with-dock': { open: true, surface: PANE_DOCK_FILES_SURFACE, folder: sampleFolder },
            'dest-closed': { open: false, surface: PANE_DOCK_FILES_SURFACE, folder: sampleFolder },
          },
        },
      }),
    },
  });
  assert.equal(storedRightDockCoversSession('leaf_a', 'dest-with-dock'), true);
  assert.equal(storedRightDockCoversSession('leaf_a', 'dest-closed'), false);

  // Remembered per-session right-side terminal overrides a closed pane dock on both boot and session switches.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({ leaf_a: { open: false, owner: 'wide-open', surface: '' } }),
      [SESSION_DOCK_SURFACES_KEY]: JSON.stringify({
        'wide-open': { surface: PANE_DOCK_TERMINAL_SURFACE },
        'dest-with-terminal': { surface: PANE_DOCK_TERMINAL_SURFACE },
      }),
    },
  });
  assert.deepEqual(restoredUncoveredRailSessionIds(), [], 'remembered right-side terminal covers rail at boot');
  assert.equal(storedRightDockCoversSession('leaf_a', 'dest-with-terminal'), true);
  assert.equal(storedRightDockCoversSession('leaf_a', 'dest-plain'), false);

  // A folded pane-local Files surface (direct or parked) takes precedence over a remembered terminal, leaving the rail uncovered.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({
        leaf_a: { open: false, owner: 'wide-open', surface: PANE_DOCK_FILES_SURFACE, folder: sampleFolder },
      }),
      [SESSION_DOCK_SURFACES_KEY]: JSON.stringify({
        'wide-open': { surface: PANE_DOCK_TERMINAL_SURFACE },
      }),
    },
  });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    ['wide-open'],
    'folded Files surface takes precedence over remembered terminal and keeps rail uncovered'
  );
  assert.equal(storedRightDockCoversSession('leaf_a', 'wide-open'), false);

  // Parked folded Files surface restored for its owner also takes precedence over a remembered terminal.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({
        leaf_a: {
          open: false,
          view: 'session-diff',
          surface: '',
          owner: 'wide-open',
          folder: sampleFolder,
          parked: { open: false, surface: PANE_DOCK_FILES_SURFACE },
        },
      }),
      [SESSION_DOCK_SURFACES_KEY]: JSON.stringify({
        'wide-open': { surface: PANE_DOCK_TERMINAL_SURFACE },
      }),
    },
  });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    ['wide-open'],
    'parked folded Files surface keeps owner rail uncovered over remembered terminal'
  );
  assert.equal(storedRightDockCoversSession('leaf_a', 'wide-open'), false);

  // A foreign owner's file tabs behind an open shared right-side view still keep the shared dock open for another session.
  fixture(t, {
    layout: single,
    innerWidth: 1460,
    innerHeight: 864,
    storage: {
      [PANE_SIDE_DOCK_KEY]: JSON.stringify({
        leaf_a: {
          open: true,
          view: 'pull-requests',
          surface: '',
          owner: 'other-session',
          files: [sampleFile],
          parked: { open: true, surface: PANE_DOCK_FILE_SURFACE },
        },
      }),
    },
  });
  assert.deepEqual(
    restoredUncoveredRailSessionIds(),
    [],
    'open shared view with foreign file owner still covers rail at boot'
  );
  assert.equal(storedRightDockCoversSession('leaf_a', 'wide-open'), true);
});
