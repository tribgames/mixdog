import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import vm from 'node:vm';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { createDesktopSnapshotStore } from './desktop-snapshot-store.ts';
import { deleteSessionImagePreviews } from './image-preview-store.ts';
import { totalBudgetedChars } from './renderer-cache-budget.ts';
import { createSessionLaneStore } from './session-lane-store.ts';
import {
  createTranscriptSnapshotDecorator,
  sharedTranscriptSnapshotDecorator,
} from './snapshot-transcript-decoration.ts';
import { createTranscriptIdentityReconciler } from './transcript-identity.ts';
import { loadAttachmentThumbnail } from './transcript-row.tsx';
import { hadLiveActivity, LiveActivity } from './transcript-status.tsx';
import './i18n.ts';

v8.setFlagsFromString('--expose-gc');
const collectGarbage = vm.runInNewContext('gc');
const settleGc = async () => {
  for (let pass = 0; pass < 4; pass += 1) {
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve));
    });
    collectGarbage();
  }
};

const BULK = 'y'.repeat(2_000);
// Rows carry bulky payloads the identity baseline must not need to keep.
const row = (index, prefix) => {
  const turn = Math.floor(index / 4);
  const kind = ['user', 'tool', 'assistant', 'turndone'][index % 4];
  return {
    id: `${prefix}${index}`,
    kind,
    ...(kind === 'user' ? { text: `${turn}: question ${BULK}` } : {}),
    ...(kind === 'assistant' ? { text: `${turn}: answer ${BULK}` } : {}),
    ...(kind === 'tool' ? { name: 'read', args: { blob: BULK }, result: BULK } : {}),
    ...(kind === 'turndone' ? { status: 'done', label: `Worked ${turn}s` } : {}),
  };
};
const rows = (from, to, prefix) => Array.from({ length: to - from }, (_, i) => row(from + i, prefix));
const ids = (snapshot) => snapshot.items.map((item) => item.id);

test('identity stays stable across tail-window frames with the reduced baseline record', () => {
  const reconciler = createTranscriptIdentityReconciler();
  reconciler.reconcile({ sessionId: 's', items: rows(0, 40, 'a') });
  // A tail window from another id namespace adopts the displayed ids.
  const windowed = reconciler.reconcile({ sessionId: 's', items: rows(20, 40, 'b') });
  assert.deepEqual(
    ids(windowed),
    rows(20, 40, 'a').map((item) => item.id)
  );
  // The merged superset survives: the full frame in the other namespace still adopts every id.
  const full = reconciler.reconcile({ sessionId: 's', items: rows(0, 40, 'c') });
  assert.deepEqual(
    ids(full),
    rows(0, 40, 'a').map((item) => item.id)
  );
  // A streaming append keeps ids and the same array arriving again is a no-op.
  const appended = rows(0, 41, 'd');
  assert.deepEqual(ids(reconciler.reconcile({ sessionId: 's', items: appended })), [
    ...rows(0, 40, 'a').map((item) => item.id),
    'd40',
  ]);
  const again = reconciler.reconcile({ sessionId: 's', items: appended });
  assert.equal(again.items.length, 41);
});

test('a positioned window lends ids only for rows it still holds when an older page arrives', () => {
  const reconciler = createTranscriptIdentityReconciler();
  const display = (items) => ids(reconciler.reconcile({ sessionId: 's', transcriptPositioned: true, items }));
  display(rows(0, 40, 'original'));
  const tail = display(rows(20, 40, 'tail'));
  assert.deepEqual(
    tail,
    rows(20, 40, 'original').map((item) => item.id)
  );
  assert.deepEqual(display(rows(0, 40, 'older')), [...rows(0, 20, 'older').map((item) => item.id), ...tail]);
});

test('long texts sharing the clipped prefix never align to each other', () => {
  const prefix = 'shared prompt prefix '.repeat(40); // > 512 chars
  const turn = (name, u, t) => [
    { id: u, kind: 'user', text: `${prefix}Task ${name}` },
    { id: t, kind: 'tool', name: 'read', args: { blob: BULK } },
  ];
  const seeded = () => {
    const reconciler = createTranscriptIdentityReconciler();
    reconciler.reconcile({ sessionId: 's', items: [...turn('A', 'u1', 't1'), ...turn('B', 'u2', 't2')] });
    return reconciler;
  };
  assert.deepEqual(ids(seeded().reconcile({ sessionId: 's', items: turn('A', 'x1', 'x2') })), ['u1', 't1']);
  assert.deepEqual(ids(seeded().reconcile({ sessionId: 's', items: turn('B', 'y1', 'y2') })), ['u2', 't2']);
});

test('a 750-char common prefix with different endings never aligns, in either direction', () => {
  const prefix = 'p'.repeat(750);
  const A = `${prefix}Task A long version`;
  const B = `${prefix}Task B`;
  const rowsOf = (text, tag, count = 120) =>
    Array.from({ length: count }, (_, i) => ({
      id: `${tag}${i}`,
      kind: i % 2 ? 'tool' : 'user',
      name: 'read',
      text: i === 0 ? text : `q${i}`,
    }));
  for (const [baseText, incomingText] of [
    [A, B],
    [B, A],
  ]) {
    const reconciler = createTranscriptIdentityReconciler();
    reconciler.reconcile({ sessionId: 's', items: rowsOf(baseText, 'a') });
    // Tail window whose first row is the other text: it must keep its own id.
    const tail = reconciler.reconcile({ sessionId: 's', items: rowsOf(incomingText, 'b').slice(0, 1) });
    assert.equal(ids(tail)[0], 'b0');
    const fresh = createTranscriptIdentityReconciler();
    fresh.reconcile({ sessionId: 's', items: rowsOf(baseText, 'a') });
    const full = fresh.reconcile({ sessionId: 's', items: rowsOf(incomingText, 'c') });
    assert.ok(
      ids(full).every((id, i) => id === `c${i}`),
      'a different history keeps every id'
    );
  }
});

test('a long streaming prefix still aligns to its grown text', () => {
  const prefix = 'streamed answer '.repeat(80);
  const reconciler = createTranscriptIdentityReconciler();
  reconciler.reconcile({
    sessionId: 's',
    items: [{ id: 'a1', kind: 'assistant', text: `${prefix}${'x'.repeat(700)}` }],
  });
  const grown = reconciler.reconcile({
    sessionId: 's',
    items: [{ id: 'z9', kind: 'assistant', text: `${prefix}${'x'.repeat(900)}` }],
  });
  assert.deepEqual(ids(grown), ['a1']);
});

test('every visible lane (9+) keeps stable row ids while sources alternate', () => {
  const reconciler = createTranscriptIdentityReconciler();
  const lanes = Array.from({ length: 10 }, (_, lane) => `lane-${lane}`);
  for (const sessionId of lanes) reconciler.reconcile({ sessionId, items: rows(0, 12, `${sessionId}-a`) });
  for (const sessionId of lanes) {
    const next = reconciler.reconcile({ sessionId, items: rows(4, 12, `${sessionId}-b`) });
    assert.deepEqual(
      ids(next),
      rows(4, 12, `${sessionId}-a`).map((item) => item.id)
    );
  }
});

test('forgetting a session frees its identity baseline', () => {
  const reconciler = createTranscriptIdentityReconciler();
  reconciler.reconcile({ sessionId: 's', items: rows(0, 12, 'a') });
  reconciler.forget('s');
  const next = reconciler.reconcile({ sessionId: 's', items: rows(0, 12, 'b') });
  assert.equal(ids(next)[0], 'b0', 'no baseline left to adopt from');
});

test('the decorator forgets a session and its failure scope; scopes are on the shared budget', () => {
  const decorator = createTranscriptSnapshotDecorator({ register: false });
  const failed = (prefix) => [
    { id: `${prefix}0`, kind: 'user', text: 'go' },
    { id: `${prefix}1`, kind: 'turndone', status: 'failed' },
  ];
  const first = decorator.decorate({ sessionId: 's', items: failed('a') });
  assert.equal(first.failedTurnKeys.length, 1);
  assert.deepEqual(ids(decorator.decorate({ sessionId: 's', items: failed('b') })), ['a0', 'a1']);
  decorator.forget('s');
  const fresh = decorator.decorate({ sessionId: 's', items: failed('c') });
  assert.deepEqual(ids(fresh), ['c0', 'c1']);
  assert.equal(fresh.failedTurnKeys.length, 1);
  for (let index = 0; index < 30; index += 1)
    decorator.decorate({ sessionId: `many-${index}`, items: failed(`m${index}`) });
  assert.equal(decorator.decorate({ sessionId: 's', items: failed('c') }).failedTurnKeys.length, 1);

  sharedTranscriptSnapshotDecorator.decorate({ sessionId: 'shared', items: failed('z') });
  assert.ok(totalBudgetedChars() > 0);
});

test('the lane store forgets a session on lane teardown and on an uncached unmount', () => {
  const forgotten = [];
  const decorator = { decorate: (snapshot) => snapshot, clear() {}, forget: (id) => forgotten.push(id) };
  const store = createSessionLaneStore({ decorator });
  store.apply({ sessionId: 'kept', snapshot: { sessionId: 'kept', items: [] }, frameSource: 'session.read' });
  store.subscribe('kept', () => {})();
  assert.deepEqual(forgotten, [], 'a cached lane keeps its baseline for re-entry');
  store.subscribe('never-cached', () => {})();
  assert.deepEqual(forgotten, ['never-cached']);
  store.apply({ sessionId: 'kept', snapshot: null, laneEnd: 'gone', frameSource: 'session.read' });
  assert.deepEqual(forgotten, ['never-cached', 'kept']);
});

test('a deleted session drops its failed-thumbnail and live-turn records', async () => {
  globalThis.window ??= {};
  const calls = [];
  globalThis.window.mixdogDesktop = {
    readAttachmentThumbnail: (ref) => {
      calls.push(ref);
      return Promise.resolve(null);
    },
  };
  const asIs = async (value) => value;
  assert.equal(await loadAttachmentThumbnail('chat-gone', 'ref-1', asIs), undefined);
  assert.equal(await loadAttachmentThumbnail('chat-gone', 'ref-1', asIs), undefined);
  assert.deepEqual(calls, ['ref-1'], 'a miss is remembered while the session lives');
  deleteSessionImagePreviews('chat-gone');
  assert.equal(await loadAttachmentThumbnail('chat-gone', 'ref-1', asIs), undefined);
  assert.deepEqual(calls, ['ref-1', 'ref-1'], 'deleting the session forgot the miss');

  const { restore } = installTestDom(null, { jsdom: { url: 'http://localhost/' }, expose: ['navigator'] });
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => {
      root.render(
        React.createElement(LiveActivity, {
          snapshot: { sessionId: 'sess-gone', spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } },
          turnKey: 'turn:1',
        })
      );
    });
    await act(async () => root.render(null));
    assert.equal(hadLiveActivity('sess-gone', 'turn:1'), true);
    deleteSessionImagePreviews('sess-gone');
    assert.equal(hadLiveActivity('sess-gone', 'turn:1'), false, 'the ended session was forgotten');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a hidden utility dock neither subscribes nor re-renders on snapshot updates, keeps no snapshot, and shows the current one again', async (t) => {
  const { root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
    expose: ['Node', 'HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent', 'navigator'],
    globals: {
      React,
      ResizeObserver: class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    },
  });
  window.mixdogDesktop = {
    listProjectDir: async () => [],
    listProjects: async () => [],
    gitStatus: async () => null,
    rendererDiagnostic() {},
  };
  const { SnapshotUtilityDock, selectDesktopSnapshot, useDesktopSnapshotSelector, utilityDockModule } = await import(
    './app-snapshot-views.tsx'
  );
  await utilityDockModule.load();
  const store = createDesktopSnapshotStore();
  let subscribed = 0;
  const subscribe = store.subscribe;
  store.subscribe = (listener) => {
    subscribed += 1;
    const off = subscribe(listener);
    return () => {
      subscribed -= 1;
      off();
    };
  };
  const publish = (tag) => {
    const snapshot = {
      sessionId: 'dock',
      currentProject: 'C:/demo',
      retentionProbe: `${tag}:`.padEnd(256 * 1024, 'x'),
    };
    store.publish(snapshot);
    return new WeakRef(snapshot);
  };
  let renders = 0;
  const dock = (hidden, title = 'Search') =>
    React.createElement(
      React.Profiler,
      { id: 'dock', onRender: () => (renders += 1) },
      React.createElement(SnapshotUtilityDock, {
        snapshotStore: store,
        hidden,
        open: !hidden,
        tab: 'search',
        title,
        contentReady: true,
      })
    );
  t.after(() => delete window.mixdogDesktop);

  // With no project of its own, the dock's project is the snapshot's: hiding it must not drop its file tree.
  const unprojected = () => /Open a project to browse its files/.test(document.body.textContent);
  const firstRef = publish('one');
  await act(async () => root.render(dock(false)));
  assert.equal(subscribed, 1, 'the shown dock follows the store');
  assert.equal(unprojected(), false, 'the shown dock browses the snapshot project');
  await act(async () => root.render(dock(true)));
  assert.equal(unprojected(), false, 'the hidden dock keeps the project it showed');
  // A second hidden commit leaves no fiber of the shown one behind.
  await act(async () => root.render(dock(true, 'Search ')));
  assert.equal(subscribed, 0, 'the hidden dock does not follow the store');
  const hiddenRenders = renders;
  await act(async () => {
    publish('two');
    publish('three');
  });
  assert.equal(renders, hiddenRenders, 'snapshot updates do not render the hidden dock');
  await settleGc();
  assert.equal(firstRef.deref(), undefined, 'the hidden dock keeps no snapshot it showed');

  await act(async () => root.render(dock(false)));
  assert.equal(subscribed, 1, 'shown again, the dock follows the store');
  assert.equal(unprojected(), false, 'shown again, the dock browses its project in its first commit');
  await act(async () => root.render(null));

  // The selector the dock reads: disabled it holds nothing live, enabled again it reads the current snapshot at once.
  let selected = null;
  function Probe({ enabled }) {
    selected = useDesktopSnapshotSelector(store, selectDesktopSnapshot, () => true, enabled);
    return null;
  }
  await act(async () => root.render(React.createElement(Probe, { enabled: false })));
  assert.equal(selected.retentionProbe, undefined, 'a disabled selector returns no live snapshot');
  publish('four');
  await act(async () => root.render(React.createElement(Probe, { enabled: true })));
  assert.equal(selected, store.getSnapshot(), 'enabled again, the first commit reads the current snapshot');
  await act(async () => root.render(null));
});
