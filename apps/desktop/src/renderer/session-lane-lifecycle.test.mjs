import assert from 'node:assert/strict';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { enforceRendererCacheBudget, registerBudgetedCache, totalBudgetedChars } from './renderer-cache-budget.ts';
import { RendererLruCache } from './renderer-lru-cache.ts';
import { createSessionLaneStore } from './session-lane-store.ts';
import { createTranscriptSnapshotDecorator } from './snapshot-transcript-decoration.ts';

const decorator = { decorate: (snapshot) => snapshot, clear() {} };
function update(store, sessionId, text = '') {
  const snapshot = { sessionId, items: text ? [{ id: 'answer', text }] : [] };
  store.apply({ sessionId, snapshot, frameSource: 'live' });
  return snapshot;
}

test('a grown lane stays mounted until its last pane closes, then releases an oversized frame', () => {
  const store = createSessionLaneStore({ maxBytes: 4_096, decorator });
  const first = store.subscribe('large', () => {});
  const second = store.subscribe('large', () => {});
  update(store, 'large');
  const large = update(store, 'large', 'x'.repeat(32_000));
  first();
  assert.equal(store.get('large'), large);
  second();
  assert.equal(store.get('large'), null);
  assert.deepEqual(store.stats(), { entries: 0, estimatedBytes: 0, subscribedSessions: 0, notificationKeys: 0 });
});

test('an oversized release does not evict another useful small cached lane', () => {
  const store = createSessionLaneStore({ maxBytes: 4_096, decorator });
  const small = update(store, 'small', 'keep');
  const close = store.subscribe('large', () => {});
  update(store, 'large');
  update(store, 'large', 'x'.repeat(32_000));
  close();
  assert.equal(store.get('small'), small);
  assert.equal(store.get('large'), null);
  store.clear();
});

test('a large reply arriving immediately after a switch evicts only the oversized background lane', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const store = createSessionLaneStore({ maxBytes: 4_096, decorator });
  t.after(() => store.clear());
  const small = update(store, 'small', 'keep');
  const leave = store.subscribe('pending', () => {});
  update(store, 'pending');
  leave();
  update(store, 'pending', 'x'.repeat(32_000));
  assert.equal(store.get('pending')?.items[0]?.text.length ?? 0, 0);
  assert.equal(store.get('small'), small);
});

test('a shown lane counts in the renderer cache budget, which lets hidden lanes go before it', () => {
  const store = createSessionLaneStore({ decorator, budget: true });
  const baseline = totalBudgetedChars();
  update(store, 'hidden', 'h'.repeat(20_000));
  const close = store.subscribe('shown', () => {});
  update(store, 'shown', 'x'.repeat(40_000));
  const counted = totalBudgetedChars() - baseline;
  assert.ok(counted >= 60_000, `the lanes count ${counted} characters`);
  assert.ok(store.stats().estimatedBytes >= 120_000, 'the shown lane is in the estimate');
  enforceRendererCacheBudget(baseline + 45_000);
  assert.equal(store.get('hidden'), null, 'the hidden lane makes room');
  assert.notEqual(store.get('shown'), null, 'the shown lane stays');
  close();
  store.clear();
});

test('lanes shown past the budget leave the other caches their reserve', () => {
  const store = createSessionLaneStore({ decorator, budget: true });
  const other = new RendererLruCache({
    name: 'lane-reserve-probe',
    maxEntries: 8,
    maxChars: 1_000_000,
    measure: (value) => value.length,
  });
  const close = store.subscribe('shown', () => {});
  update(store, 'shown', 'x'.repeat(40_000));
  other.set('kept', 'y'.repeat(5_000));
  // The shown lane alone is past this budget; a quarter of it stays the other caches'.
  enforceRendererCacheBudget(30_000);
  assert.equal(other.get('kept')?.length, 5_000, 'the other cache keeps what fits its reserve');
  assert.notEqual(store.get('shown'), null);
  other.dispose();
  close();
  store.clear();
});

test('a lane a pane shows, or is about to show, is never let go by the budget', () => {
  const store = createSessionLaneStore({ decorator, budget: true });
  store.setShownSessionIds(['pane-a', 'pane-b']);
  const close = store.subscribe('pane-a', () => {});
  update(store, 'pane-a', 'a'.repeat(20_000));
  // Pane b's frame lands before its pane subscribes; a new task's lane is seeded before its pane shows it.
  update(store, 'pane-b', 'b'.repeat(20_000));
  store.seedCreatedSession('created', { sessionId: 'created', items: [{ id: 'c', text: 'c'.repeat(20_000) }] });
  store.seedPreview('previewed', { sessionId: 'previewed', items: [{ id: 'p', text: 'p'.repeat(20_000) }] });
  update(store, 'hidden', 'h'.repeat(20_000));
  // No shown-set update since the seeds: whether a pane shows them is not settled.
  enforceRendererCacheBudget(1_000);
  assert.notEqual(store.get('pane-b'), null, 'the lane a pane shows stays');
  assert.ok(store.liveSessionIds().has('pane-b'));
  assert.notEqual(store.get('created'), null, 'a seeded lane waits for the shown set');
  assert.notEqual(store.get('previewed'), null, 'a seeded preview waits for the shown set');
  assert.equal(store.get('hidden'), null, 'a lane no pane shows makes room');
  // The next shown set settles the seeds: the one a pane shows stays, the one left out goes like any hidden lane.
  store.setShownSessionIds(['pane-a', 'pane-b', 'created']);
  enforceRendererCacheBudget(1_000);
  assert.notEqual(store.get('created'), null, 'the seed a pane shows is kept as shown');
  assert.equal(store.get('previewed'), null, 'the seed no pane shows makes room');
  assert.notEqual(store.get('pane-b'), null);
  close();
  store.clear();
});

test('a released callback cannot unsubscribe a replacement pane', () => {
  const store = createSessionLaneStore({ decorator });
  const old = store.subscribe('same', () => {});
  old();
  let calls = 0;
  const current = store.subscribe('same', () => {
    calls += 1;
  });
  old();
  update(store, 'same');
  assert.equal(calls, 1);
  assert.deepEqual(store.subscribedSessionIds(), ['same']);
  current();
  store.clear();
});

// A decorated renderer lane as the desktop host publishes it: a transcript
// window of user / tool-card / assistant rows (a live tool card carries both
// the shown and the raw result text), plus the host-injected read-outs.
function toolCardRow(sessionId, turn, resultChars) {
  const output = `PS C:\\Project\\sample> npm test # ${sessionId} ${turn}\n`.padEnd(resultChars, 'ok 1 - passes\n');
  return {
    id: `${sessionId}-t${turn}`,
    kind: 'tool',
    name: 'shell',
    count: 1,
    completedCount: 1,
    headerFinalized: true,
    calls: [
      {
        callId: `${sessionId}-c${turn}`,
        name: 'shell',
        args: { command: 'npm test', cwd: 'C:\\Project\\sample' },
        category: 'shell',
        summary: 'npm test',
        isError: false,
        exitCode: 0,
        resultText: output,
        rawResultText: `${output}\n`,
        resolved: true,
        startedAt: 1,
        completedAt: 2,
      },
    ],
  };
}

function laneFrame(sessionId, rows, resultChars) {
  const items = [];
  for (let index = 0; index < rows; index += 1) {
    const turn = Math.floor(index / 3);
    if (index % 3 === 0) items.push({ id: `${sessionId}-u${turn}`, kind: 'user', text: `Fix step ${turn}` });
    else if (index % 3 === 1) items.push(toolCardRow(sessionId, turn, resultChars));
    else items.push({ id: `${sessionId}-a${turn}`, kind: 'assistant', text: `Step ${turn} is done.`.repeat(20) });
  }
  return {
    sessionId,
    items,
    transcriptHasOlder: true,
    busy: false,
    provider: 'openai',
    model: 'gpt-5.5',
    effort: 'high',
    cwd: 'C:\\Project\\sample',
    stats: { inputTokens: 120_000, outputTokens: 8_000 },
    contextWindow: 400_000,
    promptHistoryList: ['Fix step 1', 'Fix step 2'],
    shellJobs: { count: 0, elapsedLabel: '', jobs: [], finished: [] },
    hostShellJobs: { count: 0, elapsedLabel: '', jobs: [], finished: [] },
    remoteEnabled: false,
    remoteSessionId: null,
  };
}

function realisticStore() {
  return createSessionLaneStore({ decorator: createTranscriptSnapshotDecorator({ register: false }) });
}

test('mounted panes never starve the lane the user just left out of the background budget', () => {
  const store = realisticStore();
  // Three split panes and the pet's Mixy chat stay mounted with grown live
  // transcripts that together fill most of the default background budget.
  const mounted = ['pane-a', 'pane-b', 'pane-c'].map((id) => {
    const release = store.subscribe(id, () => {});
    store.apply({ sessionId: id, snapshot: laneFrame(id, 268, 24_000), frameSource: 'replay' });
    return release;
  });
  // The user opens a session in the fourth pane (a first 32-row tail) and
  // moves that pane on to another task.
  const leave = store.subscribe('viewed', () => {});
  store.apply({ sessionId: 'viewed', snapshot: laneFrame('viewed', 32, 6_000), frameSource: 'replay' });
  leave();
  assert.notEqual(store.get('viewed'), null, 'returning to the session must not re-read it from the host');
  for (const release of mounted) release();
  store.clear();
});

test('inactive lanes stay within the byte budget, least recently viewed first', () => {
  const store = realisticStore();
  const view = (id) => {
    const leave = store.subscribe(id, () => {});
    store.apply({ sessionId: id, snapshot: laneFrame(id, 186, 20_000), frameSource: 'replay' });
    return leave;
  };
  const leaveFirst = view('first');
  // A background lane refreshes while the pane still shows `first`.
  for (const id of ['second', 'third', 'fourth', 'fifth']) view(id)();
  leaveFirst();
  const { estimatedBytes } = store.stats();
  assert.ok(estimatedBytes <= 24 * 1024 * 1024, `background lanes retain ${estimatedBytes} bytes`);
  assert.equal(store.get('second'), null, 'the least recently viewed lane is evicted');
  assert.notEqual(store.get('first'), null, 'the lane just left is the most recently viewed');
  store.clear();
});

test('repeated pane open/grow/close cycles release snapshots, subscriptions and frame work', {
  skip: typeof globalThis.gc !== 'function' && 'requires node --expose-gc (globalThis.gc is not exposed)',
}, async () => {
  const store = createSessionLaneStore({ maxEntries: 64, maxBytes: 4_096, decorator });
  const refs = [];
  for (let index = 0; index < 2_000; index += 1) {
    const id = `cycle-${index}`;
    const close = store.subscribe(id, () => {});
    update(store, id);
    refs.push(new WeakRef(update(store, id, `message-${index} ${'x'.repeat(8_000)}`)));
    close();
  }
  assert.deepEqual(store.stats(), { entries: 0, estimatedBytes: 0, subscribedSessions: 0, notificationKeys: 0 });
  for (let index = 0; index < 3; index += 1) {
    await setImmediate();
    globalThis.gc();
  }
  assert.ok(
    refs.every((ref) => !ref.deref()),
    'a live store must not pin closed oversized snapshots'
  );
  store.clear();
});

test('high-frequency activeTools, agentWorkers, agentJobs, and shellJobs updates coalesce while user-blocking changes notify urgently', async () => {
  const store = createSessionLaneStore({ decorator });
  let notifications = 0;
  const off = store.subscribe('coalesce', () => {
    notifications += 1;
  });
  const push = (patch) =>
    store.apply({
      sessionId: 'coalesce',
      frameSource: 'live',
      snapshot: { sessionId: 'coalesce', items: [], busy: true, ...patch },
    });
  // Initial snapshot is urgent.
  push({});
  assert.equal(notifications, 1);

  // Burst of high-frequency activity updates coalesces onto scheduleLayoutFrame.
  push({ activeTools: { shell: { count: 1, startedAt: 1 } } });
  push({ activeTools: { shell: { count: 2, startedAt: 2 }, agent: { count: 1, startedAt: 2 } } });
  push({ agentWorkers: [{ id: 'w1', stage: 'running', status: 'running' }] });
  push({ agentJobs: [{ task_id: 'j1', stage: 'running', status: 'running' }] });
  push({ shellJobs: { count: 3, jobs: [{ taskId: 'sh1' }] } });
  assert.equal(notifications, 1, 'activity updates do not flush synchronously');

  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(notifications, 2, 'coalesced burst delivers one layout-frame notification');

  // User-blocking changes (toolApproval, queued, busy) notify synchronously.
  push({ toolApproval: { id: 'ap-1', tool: 'shell' } });
  assert.equal(notifications, 3, 'toolApproval notifies immediately');
  push({ toolApproval: { id: 'ap-1', tool: 'shell' }, queued: [{ id: 'q1' }] });
  assert.equal(notifications, 4, 'queued change notifies immediately');
  push({ toolApproval: null, queued: [{ id: 'q1' }], busy: false });
  assert.equal(notifications, 5, 'busy change notifies immediately');

  off();
  store.clear();
});

test('budget enforcement is deferred to an idle callback (with timer fallback) and cancelled cleanly on clear/stop', async (t) => {
  const originalRequestIdle = Object.getOwnPropertyDescriptor(globalThis, 'requestIdleCallback');
  const originalCancelIdle = Object.getOwnPropertyDescriptor(globalThis, 'cancelIdleCallback');
  const idleQueue = new Map();
  let nextId = 1;
  const cancelled = [];
  Object.defineProperty(globalThis, 'requestIdleCallback', {
    configurable: true,
    value: (callback) => {
      const id = nextId++;
      idleQueue.set(id, callback);
      return id;
    },
  });
  Object.defineProperty(globalThis, 'cancelIdleCallback', {
    configurable: true,
    value: (id) => {
      cancelled.push(id);
      idleQueue.delete(id);
    },
  });
  t.after(() => {
    if (originalRequestIdle) Object.defineProperty(globalThis, 'requestIdleCallback', originalRequestIdle);
    else delete globalThis.requestIdleCallback;
    if (originalCancelIdle) Object.defineProperty(globalThis, 'cancelIdleCallback', originalCancelIdle);
    else delete globalThis.cancelIdleCallback;
  });

  let fakeChars = 25 * 1024 * 1024;
  let trims = 0;
  const unregister = registerBudgetedCache({
    name: 'deferred-budget-probe',
    chars: () => fakeChars,
    trim(target) {
      trims += 1;
      fakeChars = Math.min(fakeChars, target);
    },
  });
  t.after(unregister);

  const store = createSessionLaneStore({ decorator, budget: true });
  update(store, 's1', 'hello');
  update(store, 's2', 'world');
  assert.equal(idleQueue.size, 1, 'multiple frames coalesce into one idle budget enforcement');
  assert.equal(trims, 0, 'budget enforcement does not run synchronously on apply');

  const [[id, runIdle]] = [...idleQueue.entries()];
  idleQueue.delete(id);
  runIdle();
  assert.equal(trims, 1, 'deferred idle callback enforces the renderer cache budget');

  // Pending idle callback is cancelled cleanly on clear().
  fakeChars = 25 * 1024 * 1024;
  update(store, 's3', 'again');
  assert.equal(idleQueue.size, 1);
  const [pendingId] = [...idleQueue.keys()];
  store.clear();
  assert.equal(idleQueue.size, 0);
  assert.ok(cancelled.includes(pendingId), 'clear cancels pending idle budget callback');

  // Without requestIdleCallback, a short timer fallback runs deferred enforcement.
  delete globalThis.requestIdleCallback;
  delete globalThis.cancelIdleCallback;
  fakeChars = 25 * 1024 * 1024;
  update(store, 's4', 'fallback');
  assert.equal(trims, 1, 'timer fallback does not run synchronously on apply');
  await new Promise((resolve) => setTimeout(resolve, 70));
  assert.equal(trims, 2, 'timer fallback enforces budget shortly after apply');
  store.clear();
});

test('only the last ten unowned lanes remain even when the last frame was busy', (t) => {
  const store = createSessionLaneStore({ decorator });
  t.after(() => store.clear());
  t.after(store.subscribe('subscribed', () => {}));
  store.setShownSessionIds(['shown', 'busy']);
  update(store, 'shown');
  update(store, 'subscribed');
  store.apply({ sessionId: 'busy', frameSource: 'live', snapshot: { sessionId: 'busy', busy: true, items: [] } });
  store.setShownSessionIds(['shown']);
  store.apply({ sessionId: 'busy', frameSource: 'live', snapshot: null });
  assert.equal(store.get('busy')?.busy, true);
  store.seedPreview('seed', { sessionId: 'seed', items: [] });
  for (let i = 0; i < 10; i += 1) update(store, `s-${i}`);
  assert.equal(store.get('busy'), null);
  assert.equal(store.stats().entries, 13);
  for (const id of ['shown', 'subscribed', 'seed', 's-0', 's-9']) assert.ok(store.get(id), id);

  store.setShownSessionIds(['shown', 's-0']);
  store.setShownSessionIds(['shown']);
  update(store, 's-10');
  assert.equal(store.get('seed'), null);
  assert.equal(store.get('s-1'), null);
  assert.ok(store.get('s-0'), 'revisiting a lane refreshes recency');
});

test('background traffic and derived reads do not refresh ordinary inactive recency', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const store = createSessionLaneStore({ decorator });
  t.after(() => store.clear());

  const viewAndLeave = (sessionId) => {
    t.mock.timers.tick(1_000);
    const off = store.subscribe(sessionId, () => {});
    store.apply({
      sessionId,
      frameSource: 'live',
      contentRevision: 1,
      streamPosition: { epoch: 'e', seq: 1, order: 1 },
      snapshot: { sessionId, items: [{ id: `${sessionId}-1`, text: 'hello' }] },
    });
    off();
  };

  for (let i = 0; i < 10; i += 1) viewAndLeave(`s-${i}`);

  // Derived work reads s-0 and background traffic updates s-0 (still ordinary inactive).
  t.mock.timers.tick(60_000);
  assert.notEqual(store.get('s-0'), null);
  assert.equal(store.revision('s-0'), 1);
  assert.ok(store.replayOwner('s-0'));
  assert.deepEqual(store.streamPosition('s-0'), { epoch: 'e', seq: 1, order: 1 });
  assert.equal(store.stats().entries, 10);
  assert.equal(store.hiddenRows(), 10);
  store.apply({
    sessionId: 's-0',
    frameSource: 'live',
    contentRevision: 2,
    snapshot: { sessionId: 's-0', items: [{ id: 's-0-1', text: 'hello' }], stats: { turns: 2 } },
  });
  store.apply({
    sessionId: 's-0',
    frameSource: 'replay',
    contentRevision: 3,
    snapshot: { sessionId: 's-0', items: [{ id: 's-0-1', text: 'hello' }], model: 'm2' },
  });

  // Leaving an 11th session must evict s-0 (the oldest viewed), not s-1.
  viewAndLeave('s-10');
  assert.equal(store.get('s-0'), null, 'derived reads and background traffic must not refresh s-0 recency');
  assert.notEqual(store.get('s-1'), null, 's-1 stays ahead of s-0');
  assert.notEqual(store.get('s-10'), null, 's-10 is retained');
});

test('the byte limit evicts an older busy snapshot before a more recent idle one', () => {
  const store = createSessionLaneStore({ maxBytes: 12_000, decorator });
  const offBusy = store.subscribe('busy-lane', () => {});
  store.apply({
    sessionId: 'busy-lane',
    frameSource: 'live',
    snapshot: { sessionId: 'busy-lane', busy: true, items: [{ id: 'b', text: 'b'.repeat(2_000) }] },
  });
  offBusy();

  for (const id of ['idle-1', 'idle-2']) {
    const off = store.subscribe(id, () => {});
    store.apply({
      sessionId: id,
      frameSource: 'live',
      snapshot: { sessionId: id, items: [{ id, text: 'x'.repeat(2_000) }] },
    });
    off();
  }
  assert.equal(store.get('busy-lane'), null);
  assert.notEqual(store.get('idle-1'), null);
  assert.notEqual(store.get('idle-2'), null, 'newer ordinary inactive lane fits');
  store.clear();
});

test('settling an oversized unshown seed drops it without evicting another useful small cached lane', () => {
  const store = createSessionLaneStore({ maxBytes: 4_096, decorator });
  const small = update(store, 'small', 'keep');
  store.seedPreview('huge-seed', {
    sessionId: 'huge-seed',
    items: [{ id: 'h1', text: 'x'.repeat(20_000) }],
  });
  assert.notEqual(store.get('huge-seed'), null, 'valid pre-registration seed stays while unsettled');
  store.setShownSessionIds(['other']);
  assert.equal(store.get('huge-seed'), null, 'oversized unshown seed is dropped when settled');
  assert.equal(store.get('small'), small, 'settling an oversized unshown seed does not evict a small cached lane');
  store.clear();
});

test('evictInactive clears pending seed protection so a later frame counts as ordinary inactive', () => {
  const store = createSessionLaneStore({ decorator });
  store.seedPreview('stale-seed', {
    sessionId: 'stale-seed',
    items: [{ id: 's1', text: 'preview' }],
  });
  store.evictInactive();
  assert.equal(store.get('stale-seed'), null);
  // A later background frame for the same id before any setShownSessionIds must not inherit stale seed pinning.
  update(store, 'stale-seed', 'late');
  for (let i = 0; i < 10; i += 1) update(store, `ord-${i}`, `v${i}`);
  assert.equal(store.get('stale-seed'), null, 'evicted seed no longer pins future frames against the 10-entry cap');
  store.clear();
});
