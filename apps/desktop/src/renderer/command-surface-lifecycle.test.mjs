import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import {
  clearSurfaceDataCache,
  getStatsDataCache,
  hasStatsDataCache,
  holdStatsDataCache,
  readSurfaceDataCache,
  refreshStatsDataCache,
  setStatsDataCache,
  subscribeStatsDataCache,
  surfaceDataCacheSize,
  writeSurfaceDataCache,
} from './command-surface-cache.ts';
import { resolveInheritBlockedReason } from './command-surface-inherit.tsx';
import { useCommandSurfaceLifecycle } from './command-surface-lifecycle.ts';
import { CommandSurface, commandSurfaceTitle } from './CommandSurface.tsx';
import { t } from './i18n.ts';
import { _runIdleReclaimForTest } from './idle-reclaim.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function setupDomHarness(context, Component = CommandSurface) {
  const dom = new JSDOM('<!doctype html><html><body><main></main></body></html>', {
    url: 'https://mixdog.test/',
  });
  const originalWindow = globalThis.window;
  const originalDoc = globalThis.document;
  const originalElement = globalThis.HTMLElement;
  const originalNode = globalThis.Node;

  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  globalThis.HTMLElement = dom.window.HTMLElement;
  globalThis.Node = dom.window.Node;

  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
    globalThis.window = originalWindow;
    globalThis.document = originalDoc;
    globalThis.HTMLElement = originalElement;
    globalThis.Node = originalNode;
  });

  return async (props) => act(async () => root.render(React.createElement(Component, props)));
}

test('usage getters omit snapshots while context, inheritance and commands retain their transport', async (context) => {
  clearSurfaceDataCache();
  context.after(clearSurfaceDataCache);
  let current;
  function Harness(props) {
    current = useCommandSurfaceLifecycle({ ...props, open: true });
    return null;
  }
  const render = setupDomHarness(context, Harness);
  const reads = [];
  const invokes = [];
  const snapshot = { sessionId: 'session-test', items: [{ id: 'message', text: 'full context' }] };
  const api = {
    async readCapabilities(requests) {
      reads.push(requests);
      return requests.map(({ capability }) => ({ ok: true, value: { capability } }));
    },
    async invokeCapability(request) {
      invokes.push(request);
      return { value: { capability: request.capability }, snapshot };
    },
  };
  await render({ surface: 'stats', api });
  assert.deepEqual(reads[0], [{ capability: 'getUsageStats', args: [{ view: 'hour' }] }]);
  assert.equal(invokes.length, 0);
  await act(async () => current.requestCapability('getUsageStats', [{ view: 'day', anchor: '2026-09-01' }]));
  assert.deepEqual(reads[1], [{ capability: 'getUsageStats', args: [{ view: 'day', anchor: '2026-09-01' }] }]);
  await render({ surface: 'context', sessionId: 'session-test', api });
  // The gauge, then the footer's session spend from the same session.
  assert.deepEqual(invokes.slice(-2), [
    { capability: 'contextStatus', args: [{ inspect: true }], sessionId: 'session-test' },
    { capability: 'getSessionUsage', args: [], sessionId: 'session-test' },
  ]);
  assert.deepEqual(current.data.snapshot, snapshot);
  const metadata = current.data.contextStatus;
  await act(async () =>
    current.requestCapability('contextStatus', [{ inspect: true, entryId: 'message:0', revision: 'first' }])
  );
  assert.equal(current.data.contextStatus, metadata, 'preview reads must not replace cached dashboard metadata');
  await render({ surface: 'inherit', sessionId: 'session-test', api });
  assert.deepEqual(invokes.at(-1), { capability: 'contextStatus', args: [], sessionId: 'session-test' });
  assert.equal(reads.length, 2);
  await render({ surface: 'doctor', api });
  assert.deepEqual(invokes.at(-1), { capability: 'runDoctor', args: [] });
  await act(async () => current.run('cancelMediaJob', ['job']));
  assert.equal(invokes.filter(({ capability }) => capability === 'cancelMediaJob').length, 1);
  assert.equal(reads.length, 2);
});

test('the context reading renders without waiting for the session spend, which fills in when it arrives', async (context) => {
  clearSurfaceDataCache();
  context.after(clearSurfaceDataCache);
  let current;
  function Harness(props) {
    current = useCommandSurfaceLifecycle({ ...props, open: true });
    return null;
  }
  const render = setupDomHarness(context, Harness);
  const snapshot = { sessionId: 'session-test', items: [] };
  const spend = { resolve: null };
  const api = {
    invokeCapability(request) {
      if (request.capability === 'getSessionUsage') {
        return new Promise((resolve) => {
          spend.resolve = resolve;
        });
      }
      return Promise.resolve({ value: { used: 42 }, snapshot });
    },
  };
  await render({ surface: 'context', sessionId: 'session-test', api });
  assert.equal(current.loading, false, 'the reading is not held by the ledger');
  assert.equal(current.refreshing, false);
  assert.deepEqual(current.data.contextStatus, { used: 42 });
  assert.deepEqual(current.data.snapshot, snapshot);
  assert.equal(current.data.getSessionUsage, undefined);

  await act(async () => spend.resolve({ value: { tokens: 7 } }));
  assert.deepEqual(current.data.getSessionUsage, { tokens: 7 });
  assert.deepEqual(current.data.contextStatus, { used: 42 }, 'the reading is kept when the spend lands');
  assert.deepEqual(readSurfaceDataCache(current.cacheKey).getSessionUsage, { tokens: 7 });
});

/** An open context dialog over a core whose reading of `revision` has counts to come; `counted` answers the read that waits. */
async function countingContext(context, inspection = { revision: 'r1', counting: true }) {
  clearSurfaceDataCache();
  context.after(clearSurfaceDataCache);
  const [counted, spend] = [Promise.withResolvers(), Promise.withResolvers()];
  const asked = [];
  const shown = {};
  const states = [];
  const api = {
    invokeCapability({ capability, args }) {
      if (capability === 'getSessionUsage') return spend.promise;
      asked.push(args[0]);
      return args[0].whenCounted
        ? counted.promise
        : Promise.resolve({ value: { used: 1, inspection }, snapshot: 'opened' });
    },
  };
  const renderHarness = setupDomHarness(context, (props) => {
    shown.current = useCommandSurfaceLifecycle({ surface: 'context', sessionId: 's', api, ...props });
    states.push([shown.current.loading, shown.current.refreshing, shown.current.error]);
    return null;
  });
  await renderHarness({ open: true });
  states.length = 0;
  return { asked, counted, spend, shown, states, render: renderHarness };
}

test('an open context dialog takes the counts still to come once, without a loading state', async (context) => {
  const { asked, counted, spend, shown, states } = await countingContext(context);
  assert.deepEqual(asked, [{ inspect: true }, { inspect: true, whenCounted: true }]);
  assert.deepEqual(shown.current.data.contextStatus.used, 1, 'the estimates are shown meanwhile');

  // The core may count again behind this answer; the dialog has had its one.
  const reading = { used: 2, inspection: { revision: 'r1', counting: true } };
  await act(async () => counted.resolve({ value: reading, snapshot: 'later' }));
  assert.deepEqual(shown.current.data.contextStatus, reading);
  assert.equal(shown.current.data.snapshot, 'opened');
  assert.equal(asked.length, 2, 'asked once');
  await act(async () => spend.resolve({ value: { tokens: 7 } }));
  const { contextStatus, getSessionUsage } = readSurfaceDataCache(shown.current.cacheKey);
  assert.deepEqual([contextStatus, getSessionUsage], [reading, { tokens: 7 }], 'the next opening paints both');
  assert.ok(states.every(([loading, refreshing, error]) => !loading && !refreshing && !error));
});

test('counts of another reading, a failed wait or a closed dialog leave the context surface as it is', async (context) => {
  await context.test('another reading', async (each) => {
    const { counted, shown } = await countingContext(each);
    await act(async () => counted.resolve({ value: { used: 2, inspection: { revision: 'r2' } } }));
    assert.equal(shown.current.data.contextStatus.used, 1);
  });
  await context.test('a failed wait', async (each) => {
    const { counted, shown } = await countingContext(each);
    await act(async () => counted.reject(new Error('connection lost')));
    assert.deepEqual([shown.current.data.contextStatus.used, shown.current.error], [1, '']);
  });
  await context.test('a closed dialog', async (each) => {
    const { counted, shown, render } = await countingContext(each);
    await render({ open: false });
    await act(async () => counted.resolve({ value: { used: 2, inspection: { revision: 'r1' } } }));
    assert.equal(shown.current.data.contextStatus.used, 1);
  });
  await context.test('nothing to come', async (each) => {
    const { asked } = await countingContext(each, { revision: 'r1' });
    assert.deepEqual(asked, [{ inspect: true }]);
  });
});

test('idle clears context snapshots without a late usage footer caching them again', async (context) => {
  context.after(clearSurfaceDataCache);
  const footer = Promise.withResolvers();
  const api = {
    invokeCapability: async ({ capability }) =>
      capability === 'getSessionUsage' ? footer.promise : { value: { used: 10 }, snapshot: { sessionId: 'idle' } },
  };
  let current;
  const render = setupDomHarness(context, () => {
    current = useCommandSurfaceLifecycle({ surface: 'context', sessionId: 'idle', api });
    return null;
  });
  await render({});
  assert.equal(readSurfaceDataCache(current.cacheKey).snapshot.sessionId, 'idle');
  _runIdleReclaimForTest();
  await act(async () => footer.resolve({ value: { tokens: 8 } }));
  assert.equal(current.data.getSessionUsage.tokens, 8);
  assert.equal(readSurfaceDataCache(current.cacheKey), undefined);
});

test('command surface cache enforces bounded LRU eviction at limit 64', () => {
  clearSurfaceDataCache();

  for (let i = 0; i < 64; i++) {
    writeSurfaceDataCache(`key-${i}`, { index: i });
  }
  assert.equal(surfaceDataCacheSize(), 64);
  assert.deepEqual(readSurfaceDataCache('key-0'), { index: 0 });

  // Key-0 was accessed, so key-1 is now the oldest unaccessed entry.
  // Adding the 65th entry must evict key-1, while key-0 is preserved.
  writeSurfaceDataCache('key-64', { index: 64 });
  assert.equal(surfaceDataCacheSize(), 64);
  assert.deepEqual(readSurfaceDataCache('key-0'), { index: 0 });
  assert.equal(readSurfaceDataCache('key-1'), undefined);
  assert.deepEqual(readSurfaceDataCache('key-64'), { index: 64 });

  clearSurfaceDataCache();
  assert.equal(surfaceDataCacheSize(), 0);
});

test('per-api statistics cache isolates separate API host instances', () => {
  const api1 = { invokeCapability: async () => ({ value: {} }) };
  const api2 = { invokeCapability: async () => ({ value: {} }) };

  assert.equal(hasStatsDataCache(api1), false);
  assert.equal(hasStatsDataCache(api2), false);

  setStatsDataCache(api1, { stats: { currentContextTokens: 100 } });
  assert.equal(hasStatsDataCache(api1), true);
  assert.equal(hasStatsDataCache(api2), false);
  assert.deepEqual(getStatsDataCache(api1), { stats: { currentContextTokens: 100 } });
  assert.equal(getStatsDataCache(api2), undefined);
});

test('statistics warmup follows usage in host and session lanes, not streaming text or context estimates', async (context) => {
  let stateListener;
  let sessionListener;
  let subscriptions = 0;
  let releases = 0;
  const reads = [];
  const api = {
    async invokeCapability(request) {
      reads.push(request);
      return { value: { totals: { tokens: reads.length * 1000 } } };
    },
    subscribeState(listener) {
      stateListener = listener;
      subscriptions++;
      return () => {
        releases++;
      };
    },
    subscribeSessionState(listener) {
      sessionListener = listener;
      subscriptions++;
      return () => {
        releases++;
      };
    },
  };
  const release = holdStatsDataCache(api);
  const releaseSecond = holdStatsDataCache(api);
  context.after(() => {
    release();
    releaseSecond();
  });
  await refreshStatsDataCache(api);
  assert.equal(reads.length, 1);
  assert.equal(subscriptions, 2, 'holders share the host and session subscriptions');
  assert.deepEqual(reads[0], { capability: 'getUsageStats', args: [{ view: 'hour' }] });

  const snapshot = { sessionId: 'one', stats: { inputTokens: 100, outputTokens: 20, turns: 1 } };
  stateListener(snapshot);
  assert.equal(hasStatsDataCache(api), false, 'known-stale figures are not an opening seed');
  assert.equal(getStatsDataCache(api, true).getUsageStats.totals.tokens, 1000);
  await refreshStatsDataCache(api);
  assert.equal(getStatsDataCache(api).getUsageStats.totals.tokens, 2000);
  stateListener({
    ...snapshot,
    items: [{ text: 'streaming' }],
    stats: { ...snapshot.stats, currentContextTokens: 900 },
  });
  sessionListener({ sessionId: 'one', snapshot });
  assert.equal(reads.length, 2, 'duplicate lane publications and non-usage changes do not read statistics');

  sessionListener({ sessionId: 'two', snapshot: { stats: { inputTokens: 200, outputTokens: 40, turns: 1 } } });
  await refreshStatsDataCache(api);
  assert.equal(getStatsDataCache(api).getUsageStats.totals.tokens, 3000);
  release();
  release();
  assert.equal(releases, 0);
  releaseSecond();
  assert.equal(releases, 2);
});

test('statistics changes during a shared read publish only the newest complete result', async (context) => {
  let update;
  const resolvers = [];
  const api = {
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  const published = [];
  context.after(subscribeStatsDataCache(api, () => published.push(getStatsDataCache(api))));
  const pending = refreshStatsDataCache(api);
  update({ sessionId: 'one', stats: { inputTokens: 100 } });
  update({ sessionId: 'one', stats: { inputTokens: 200 } });
  assert.equal(refreshStatsDataCache(api), pending);
  // The read first asks the section lane whether a section answers it, so the host call follows a few ticks later.
  await new Promise(setImmediate);
  assert.equal(resolvers.length, 1);
  resolvers[0]({ value: { totals: { tokens: 100 } } });
  await new Promise(setImmediate);
  assert.equal(resolvers.length, 2, 'changes coalesce into one follow-up read');
  assert.deepEqual(published, []);
  resolvers[1]({ value: { totals: { tokens: 200 } } });
  await pending;
  assert.deepEqual(published, [{ getUsageStats: { totals: { tokens: 200 } } }]);
});

test('a failed statistics warmup keeps a stale fallback and can be retried on entry', async (context) => {
  let update;
  let fail = false;
  const api = {
    async invokeCapability() {
      if (fail) throw new Error('usage offline');
      return { value: { totals: { tokens: 1000 } } };
    },
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  await refreshStatsDataCache(api);
  fail = true;
  update({ sessionId: 'one', stats: { inputTokens: 100 } });
  await assert.rejects(refreshStatsDataCache(api), /usage offline/);
  assert.equal(getStatsDataCache(api), undefined);
  assert.equal(getStatsDataCache(api, true).getUsageStats.totals.tokens, 1000);
  fail = false;
  await refreshStatsDataCache(api);
  assert.equal(hasStatsDataCache(api), true);
});

test('opening the usage dialog on stale statistics paints the last figures at once and refreshes behind them', async (context) => {
  let update;
  const resolvers = [];
  const api = {
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const release = holdStatsDataCache(api);
  context.after(release);
  const warm = refreshStatsDataCache(api);
  await new Promise(setImmediate);
  resolvers[0]({ value: { totals: { tokens: 1000 } } });
  await warm;
  // A turn lands while the dialog is closed: no re-read, the cache goes stale.
  update({ sessionId: 'one', stats: { inputTokens: 100 } });
  assert.equal(hasStatsDataCache(api), false);
  assert.equal(resolvers.length, 1);

  let latest = null;
  function Probe({ api: hostApi }) {
    latest = useCommandSurfaceLifecycle({ surface: 'stats', open: true, api: hostApi });
    return null;
  }
  const render = setupDomHarness(context, Probe);
  await render({ api });
  assert.equal(latest.loading, false, 'the opening frame is not a placeholder');
  assert.equal(latest.data.getUsageStats.totals.tokens, 1000, 'the last figures paint while the read runs');
  assert.equal(latest.refreshing, true);
  assert.equal(resolvers.length, 2, 'opening still reads fresh figures');

  await act(async () => {
    resolvers[1]({ value: { totals: { tokens: 2000 } } });
  });
  assert.equal(latest.data.getUsageStats.totals.tokens, 2000);
  assert.equal(latest.refreshing, false);
});

test('a hidden desktop window defers statistics re-reads until it is shown', async (context) => {
  const reads = [];
  let update;
  const api = {
    async invokeCapability(request) {
      reads.push(request);
      return { value: { totals: { tokens: reads.length } } };
    },
    subscribeState(listener) {
      update = listener;
      return () => {};
    },
  };
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'document');
  const page = new EventTarget();
  page.visibilityState = 'visible';
  globalThis.document = page;
  context.after(() => {
    if (previous) Object.defineProperty(globalThis, 'document', previous);
    else delete globalThis.document;
  });
  const release = holdStatsDataCache(api);
  context.after(release);
  // An open dialog is what makes a re-read worthwhile.
  context.after(subscribeStatsDataCache(api, () => {}));
  await refreshStatsDataCache(api);
  assert.equal(reads.length, 1);

  page.visibilityState = 'hidden';
  update({ sessionId: 'one', stats: { inputTokens: 100 } });
  update({ sessionId: 'one', stats: { inputTokens: 200 } });
  await new Promise(setImmediate);
  assert.equal(reads.length, 1, 'no usage re-read while the window is hidden');
  assert.equal(hasStatsDataCache(api), false);

  page.visibilityState = 'visible';
  page.dispatchEvent(new Event('visibilitychange'));
  await new Promise(setImmediate);
  assert.equal(reads.length, 2, 'one catch-up read once shown');
  assert.equal(hasStatsDataCache(api), true);
});

test('desktop state warms statistics before the dialog mounts without blocking boot', async (context) => {
  const { useDesktopState } = await import('./app-desktop-state.ts');
  let desktop;
  function Probe() {
    desktop = useDesktopState();
    return null;
  }
  function Harness({ mounted = true }) {
    return mounted ? React.createElement(Probe) : null;
  }
  const render = setupDomHarness(context, Harness);
  const stateListeners = new Set();
  const sessionListeners = new Set();
  const resolvers = [];
  const api = {
    async getSnapshot() {
      return { sessionId: '' };
    },
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
    subscribeState(listener) {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
    subscribeSessionState(listener) {
      sessionListeners.add(listener);
      return () => sessionListeners.delete(listener);
    },
  };
  window.mixdogDesktop = api;
  await render({});
  assert.equal(desktop.hydrated, true, 'boot does not await the statistics read');
  assert.equal(resolvers.length, 1);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  await act(async () => resolvers[0]({ value: { totals: { tokens: 1000 } } }));
  assert.equal(getStatsDataCache(api).getUsageStats.totals.tokens, 1000);
  for (const listener of sessionListeners) {
    listener({
      sessionId: 'background-session',
      snapshot: { stats: { inputTokens: 1500 } },
    });
  }
  await act(async () => {});
  assert.equal(resolvers.length, 1, 'usage changes while the dialog is closed do not read statistics');
  assert.equal(hasStatsDataCache(api), false, 'the unread change leaves the cache stale for the next opening');
  const closeDialog = subscribeStatsDataCache(api, () => {});
  for (const listener of sessionListeners) {
    listener({
      sessionId: 'background-session',
      snapshot: { stats: { inputTokens: 2000 } },
    });
  }
  await act(async () => new Promise(setImmediate));
  await act(async () => resolvers[1]({ value: { totals: { tokens: 2000 } } }));
  closeDialog();
  assert.equal(getStatsDataCache(api).getUsageStats.totals.tokens, 2000);
  await render({ mounted: false });
  assert.equal(stateListeners.size, 0);
  assert.equal(sessionListeners.size, 0);
});

test('a remote client reads statistics only for its open dialog, at a bounded rate', async (context) => {
  context.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { useDesktopState } = await import('./app-desktop-state.ts');
  const { REMOTE_STATS_REFRESH_INTERVAL_MS } = await import('./command-surface-cache.ts');
  let surface;
  function Harness({ open }) {
    useDesktopState();
    surface = useCommandSurfaceLifecycle({ surface: 'stats', open, api: window.mixdogDesktop });
    return null;
  }
  const render = setupDomHarness(context, Harness);
  const sessionListeners = new Set();
  const reads = [];
  const api = {
    async getSnapshot() {
      return { sessionId: '' };
    },
    async invokeCapability(request) {
      reads.push(request);
      return { value: { totals: { tokens: reads.length * 1000 } } };
    },
    subscribeState() {
      return () => {};
    },
    subscribeSessionState(listener) {
      sessionListeners.add(listener);
      return () => sessionListeners.delete(listener);
    },
  };
  window.mixdogRemoteServer = 'https://desktop.test';
  window.mixdogDesktop = api;
  let tokens = 0;
  const turn = async (seconds) => {
    await act(async () => {
      context.mock.timers.tick(seconds * 1000);
      tokens += 100;
      for (const listener of sessionListeners) {
        listener({ sessionId: 'busy-session', snapshot: { stats: { inputTokens: tokens } } });
      }
      await new Promise(setImmediate);
    });
  };
  const usageReads = () => reads.filter(({ capability }) => capability === 'getUsageStats').length;

  // Closed dialog: boot and a stream of per-turn usage changes read nothing.
  await render({ open: false });
  for (const seconds of [2, 5, 15, 3, 8]) await turn(seconds);
  assert.equal(usageReads(), 0);

  // Opening reads once; changes while open coalesce into one read per interval.
  await render({ open: true });
  assert.equal(usageReads(), 1);
  assert.equal(surface.data.getUsageStats.totals.tokens, 1000);
  for (const seconds of [2, 5, 15, 3]) await turn(seconds);
  assert.equal(usageReads(), 1, 'changes inside the interval wait for it');
  await act(async () => {
    context.mock.timers.tick(REMOTE_STATS_REFRESH_INTERVAL_MS - 25_000);
    await new Promise(setImmediate);
  });
  assert.equal(usageReads(), 2);
  assert.equal(surface.data.getUsageStats.totals.tokens, 2000);
  await act(async () => {
    context.mock.timers.tick(REMOTE_STATS_REFRESH_INTERVAL_MS * 2);
    await new Promise(setImmediate);
  });
  assert.equal(usageReads(), 2, 'an unchanged open dialog does not poll');

  // Closing cancels the pending refresh and stops reading again.
  await turn(1);
  await render({ open: false });
  for (const seconds of [2, 30, 60]) await turn(seconds);
  assert.equal(usageReads(), 2);
});

test('inherit blocked reasons evaluate conditions in deterministic sequence', () => {
  // 1. Missing session ID
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: '',
      busy: false,
      spoken: 5,
      onInheritAvailable: true,
      hasRoute: true,
      fit: null,
    }),
    t('This task has not started a session yet.')
  );

  // 2. Busy turn
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: true,
      spoken: 5,
      onInheritAvailable: true,
      hasRoute: true,
      fit: null,
    }),
    t('Wait for the current turn to finish.')
  );

  // 3. Spoken messages = 0
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: false,
      spoken: 0,
      onInheritAvailable: true,
      hasRoute: true,
      fit: null,
    }),
    t('There is no conversation to carry over yet.')
  );

  // 4. OnInherit unavailable
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: false,
      spoken: 5,
      onInheritAvailable: false,
      hasRoute: true,
      fit: null,
    }),
    t('Inheritance is unavailable on this surface.')
  );

  // 5. Unknown route
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: false,
      spoken: 5,
      onInheritAvailable: true,
      hasRoute: false,
      fit: null,
    }),
    t('Unknown')
  );

  // 6. Model context overflow without compaction
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: false,
      spoken: 5,
      onInheritAvailable: true,
      hasRoute: true,
      fit: {
        known: true,
        fits: false,
        willCompact: false,
        used: 1000,
        limit: 500,
        percent: 200,
        provider: 'openai',
        model: 'gpt-4o',
        reason: 'exceeded',
      },
    }),
    t('This conversation no longer fits the model context. Run /compact first.')
  );

  // 7. Ready
  assert.equal(
    resolveInheritBlockedReason({
      sessionId: 'session-123',
      busy: false,
      spoken: 5,
      onInheritAvailable: true,
      hasRoute: true,
      fit: {
        known: true,
        fits: true,
        willCompact: false,
        used: 100,
        limit: 500,
        percent: 20,
        provider: 'openai',
        model: 'gpt-4o',
        reason: 'ok',
      },
    }),
    ''
  );
});

test('command surface titles match supported slash command surfaces', () => {
  assert.equal(commandSurfaceTitle('context'), t('Context'));
  assert.equal(commandSurfaceTitle('doctor'), t('Doctor'));
  assert.equal(commandSurfaceTitle('inherit'), t('Fork session'));
  assert.equal(commandSurfaceTitle('stats'), t('Usage'));
});

test('command surface renders inherit session dialog with facts and cancel button', async (context) => {
  const render = setupDomHarness(context, CommandSurface);
  let closed = false;
  const api = {
    invokeCapability: async () => ({ value: { contextStatus: {} } }),
  };
  const snapshot = {
    sessionId: 'session-inherit-test',
    model: 'gpt-4o',
    provider: 'openai',
    items: [
      { kind: 'user', content: 'Hello' },
      { kind: 'assistant', content: 'Hi there' },
    ],
  };

  await render({
    surface: 'inherit',
    open: true,
    sessionId: 'session-inherit-test',
    snapshot,
    api,
    onInherit: async () => {},
    onClose() {
      closed = true;
    },
  });

  const dialog = document.querySelector('[role="dialog"]');
  assert.ok(dialog);
  assert.ok(document.querySelector('.inherit-surface'));
  const facts = document.querySelectorAll('.command-surface-facts dd');
  assert.ok(facts[0]?.querySelector('button')); // Model row hosts the route picker
  assert.equal(facts[1]?.textContent, '2'); // spoken count = 2

  const cancelBtn = document.querySelector('.inherit-surface-cancel');
  assert.ok(cancelBtn);
  cancelBtn.click();
  assert.equal(closed, true);
});

test('active surface rerender touches MRU cache on every render', async (context) => {
  clearSurfaceDataCache();
  const render = setupDomHarness(context, CommandSurface);
  const api = {
    invokeCapability: async () => ({ value: { getUsageDashboard: { rows: [] } } }),
  };

  // Seed cache with 'inherit:mru'
  await render({ surface: 'inherit', sessionId: 'mru', open: true, onClose() {}, api });
  assert.ok(readSurfaceDataCache('inherit:mru'));

  // Write 63 more keys (inherit + 63 keys = 64 total)
  for (let i = 0; i < 63; i++) {
    writeSurfaceDataCache(`fill-${i}`, { i });
  }
  assert.equal(surfaceDataCacheSize(), 64);

  // Re-render CommandSurface for 'inherit'. This must touch 'inherit:mru' via cachedSurface read.
  await render({ surface: 'inherit', sessionId: 'mru', open: true, onClose() {}, api });

  // Adding 64th fill entry must evict fill-0 (oldest unaccessed), NOT 'inherit:mru'
  writeSurfaceDataCache('fill-63', { i: 63 });
  assert.equal(surfaceDataCacheSize(), 64);
  assert.ok(readSurfaceDataCache('inherit:mru'));
  assert.equal(readSurfaceDataCache('fill-0'), undefined);

  clearSurfaceDataCache();
});

test('stale asynchronous response cannot overwrite newer request state', async (context) => {
  let latestResult = null;
  function LifecycleTestComponent({ surface, api }) {
    const result = useCommandSurfaceLifecycle({ surface, open: true, api });
    latestResult = result;
    return null;
  }

  const render = setupDomHarness(context, LifecycleTestComponent);
  const resolvers = [];
  const api = {
    invokeCapability: ({ capability }) =>
      new Promise((resolve) => {
        resolvers.push({ capability, resolve });
      }),
  };

  // 1. Initial surface: 'doctor' -> triggers request 1 (runDoctor)
  await render({ surface: 'doctor', api });
  assert.equal(resolvers.length, 1);
  assert.equal(resolvers[0].capability, 'runDoctor');
  assert.equal(latestResult.loading, true);

  // 2. Legitimate transition to 'inherit' -> advances sequence and triggers request 2 (contextStatus)
  await render({ surface: 'inherit', api });
  assert.equal(resolvers.length, 2);
  assert.equal(resolvers[1].capability, 'contextStatus');

  // 3. Resolve request 2 (the latest request) with authoritative data
  await act(async () => {
    resolvers[1].resolve({ value: { rows: [{ id: 'provider-active' }] } });
  });
  assert.equal(latestResult.loading, false);
  assert.deepEqual(latestResult.data.contextStatus, { rows: [{ id: 'provider-active' }] });
  assert.equal(latestResult.data.runDoctor, undefined);

  // 4. Resolve stale request 1 (runDoctor) with an older result
  await act(async () => {
    resolvers[0].resolve({ value: 'stale-doctor-output' });
  });

  // 5. Verify the older result did NOT overwrite the latest state
  assert.equal(latestResult.data.runDoctor, undefined);
  assert.deepEqual(latestResult.data.contextStatus, { rows: [{ id: 'provider-active' }] });
});

test('context session and stats API isolation through lifecycle hook', async (context) => {
  clearSurfaceDataCache();
  const render = setupDomHarness(context, CommandSurface);

  const api1 = {
    invokeCapability: async ({ sessionId, capability }) => {
      if (capability === 'getUsageStats') return { value: { totals: { tokens: 1000 } } };
      return { value: { status: `context-data-for-${sessionId}` }, snapshot: { sessionId } };
    },
  };
  const api2 = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'getUsageStats') return { value: { totals: { tokens: 9999 } } };
      return { value: {}, snapshot: {} };
    },
  };

  // Context Session A
  await render({ surface: 'context', open: true, sessionId: 'session-a', api: api1, onClose() {} });
  assert.ok(readSurfaceDataCache('context:session-a'));
  assert.equal(readSurfaceDataCache('context:session-b'), undefined);

  // Context Session B
  await render({ surface: 'context', open: true, sessionId: 'session-b', api: api1, onClose() {} });
  assert.ok(readSurfaceDataCache('context:session-b'));

  // Stats API 1
  await render({ surface: 'stats', open: true, api: api1, onClose() {} });
  assert.equal(hasStatsDataCache(api1), true);
  assert.equal(hasStatsDataCache(api2), false);

  // Stats API 2
  await render({ surface: 'stats', open: true, api: api2, onClose() {} });
  assert.equal(hasStatsDataCache(api2), true);
  assert.notDeepEqual(getStatsDataCache(api1), getStatsDataCache(api2));

  clearSurfaceDataCache();
});

test('an open context surface keeps the reading it opened with while the session keeps moving', async (context) => {
  clearSurfaceDataCache();
  const render = setupDomHarness(context, CommandSurface);

  const listeners = new Set();
  let capabilityInvocations = 0;
  const resolvers = [];

  const api = {
    invokeCapability: () => {
      capabilityInvocations++;
      return new Promise((resolve) => {
        resolvers.push(resolve);
      });
    },
    subscribeState: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };

  await render({ surface: 'context', open: true, sessionId: 'sess-sub', api, onClose() {} });
  // One opening reading: the gauge and the session spend beside it.
  assert.equal(capabilityInvocations, 2);
  await act(async () => {
    resolvers[0]({ value: { initial: true }, snapshot: { sessionId: 'sess-sub' } });
    resolvers[1]({ value: null, snapshot: { sessionId: 'sess-sub' } });
  });

  // A streaming turn pushes state frames continuously. The dialog must not
  // re-read the gauge under the reader; reopening is what takes a new reading.
  await act(async () => {
    for (const listener of listeners) {
      listener();
      listener();
    }
  });
  assert.equal(capabilityInvocations, 2);

  await render({ surface: 'context', open: false, sessionId: 'sess-sub', api, onClose() {} });
  clearSurfaceDataCache();
});
