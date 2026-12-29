import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, realpathSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeParkStore, parkDirectoryFor } from './park-store.ts';
import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('hidden session releases file watchers, inline sources and thumbnails, then restores from disk when shown', async () => {
  const root = makeTempRoot('mixdog-vis-park-');
  const filePath = join(root, 'page.html');
  writeFileSync(filePath, '<h1>v1</h1>', 'utf8');
  const versionsDir = join(root, 'versions');

  const activeWatchers = new Map();
  let watcherSeq = 0;
  const events = [];
  let leaseSeq = 0;
  const pngBytes = Buffer.from('PNG-THUMB-DATA');
  const expectedDataUrl = `data:image/png;base64,${pngBytes.toString('base64')}`;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    prepareInlinePage: async () => `http://127.0.0.1:4100/lease-${++leaseSeq}/inline.html`,
    publish: (event) => events.push(event),
    watch(path, onChange) {
      const id = ++watcherSeq;
      activeWatchers.set(id, { path, onChange });
      return () => {
        activeWatchers.delete(id);
      };
    },
    annotate: async () => [],
    capture: async () => pngBytes,
    onScreen: async () => 'visible',
    thumbnail: async () => pngBytes,
    thumbnailOffscreen: async () => pngBytes,
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    service.setTurnActive('s1', true);

    const fileOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    const fileTabId = fileOpen.tabs[0].id;
    const inlineOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'mermaid', title: 'Flow', source: 'graph TD; A-->B;' } },
    });
    const inlineTabId = inlineOpen.tabs.find((t) => t.kind === 'inline').id;
    // Open a second version of the inline tab so inlineHistory has 2 entries.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'mermaid', title: 'Flow', source: 'graph TD; A-->C;' } },
    });
    await service.setTurnActive('s1', false);
    await service.settled();
    assert.equal(activeWatchers.size, 1, 'open file tab holds an fs.watch while shown');
    assert.equal(service.snapshot().length, 1);

    // Hide s1: switch to another session.
    await service.setShownSessions(['s2']);
    await service.settled();

    assert.equal(activeWatchers.size, 0, 'hidden session keeps no file watchers');
    assert.equal(service.tabView('s1', fileTabId), null);
    assert.equal(service.tabView('s1', inlineTabId), null);
    // Parked session remains listed in snapshot/hostSnapshot with deferred inline & no thumbnails/urls.
    const parkedSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(parkedSnap, 'parked session stays visible in snapshot for renderer reload');
    assert.equal(parkedSnap.tabs.length, 2);
    const parkedInline = parkedSnap.tabs.find((tab) => tab.id === inlineTabId);
    assert.equal(parkedInline?.thumbnail, undefined);
    assert.equal(parkedInline?.panes[0]?.url, '');
    assert.equal(parkedInline?.panes[0]?.inline?.source, '');
    assert.equal(parkedInline?.panes[0]?.inline?.deferred, true);
    const parkedHost = service.hostSnapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(parkedHost, 'parked session stays visible in hostSnapshot for paired phones');
    assert.equal(parkedHost.tabs.length, 2);
    assert.equal(parkedHost.tabs.find((tab) => tab.id === inlineTabId)?.panes[0]?.inline?.deferred, true);

    // Thumbnail command can still read from disk without rehydrating the session.
    const thumb = await service.command({
      action: 'thumbnail',
      sessionId: 's1',
      tabId: fileTabId,
      version: 1,
    });
    assert.equal(thumb.thumbnail, expectedDataUrl);
    assert.equal(activeWatchers.size, 0, 'thumbnail read on hidden session does not re-arm watchers');
    assert.equal(service.tabView('s1', fileTabId), null, 'thumbnail read leaves hidden session parked');

    // Show s1 again: tabs, inline source, history and watcher return from disk.
    await service.setShownSessions(['s1']);
    await service.settled();

    assert.equal(activeWatchers.size, 1, 'showing session again re-arms its file watcher');
    const restored = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(restored, 'restored session appears in snapshot');
    assert.equal(restored.tabs.length, 2);
    const restoredInline = restored.tabs.find((tab) => tab.id === inlineTabId);
    assert.equal(restoredInline?.panes[0]?.inline?.source, 'graph TD; A-->C;');
    assert.equal(restoredInline?.versions?.length, 2);

    // Closing all tabs and hiding releases watchers while keeping history in snapshot; releasing the session drops it completely.
    await service.execute({ action: 'close', sessionId: 's1', cwd: root, input: {} });
    await service.setShownSessions([]);
    assert.equal(activeWatchers.size, 0);
    assert.equal(service.snapshot()[0]?.tabs.length, 0);
    await service.releaseSession('s1');
    assert.deepEqual(service.snapshot(), []);
  } finally {
    service.dispose();
  }
});

test('a hidden session keeps the address of a page a window still has loaded, and releases it once that is gone', async (t) => {
  const root = makeTempRoot('mixdog-vis-park-loaded-');
  writeFileSync(join(root, 'page.html'), '<input>', 'utf8');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const loaded = new Set();
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: join(root, 'versions') },
    preparePane: async (target) => `http://127.0.0.1:4100/lease/${target.label}`,
    panesLoaded: (urls) => urls.some((url) => loaded.has(url)),
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    thumbnail: async () => Buffer.from('PNG'),
    thumbnailOffscreen: async () => Buffer.from('PNG'),
    delay: async () => {},
  });
  const url = () => service.snapshot().find((entry) => entry.sessionId === 's1').tabs[0].panes[0].url;
  try {
    await service.setShownSessions(['s1']);
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['page.html'] } });
    await service.settled();
    const address = url();
    loaded.add(address);
    await service.setShownSessions([]);
    await service.settled();
    t.mock.timers.tick(60_000);
    await service.settled();
    assert.equal(url(), address);
    loaded.clear();
    t.mock.timers.tick(60_000);
    await service.settled();
    assert.equal(url(), '');
  } finally {
    await service.dispose();
  }
});

test('failed park save preserves live tabs and watchers instead of dropping them', async () => {
  const root = makeTempRoot('mixdog-vis-park-fail-');
  const filePath = join(root, 'page.html');
  writeFileSync(filePath, '<h1>live</h1>', 'utf8');
  const versionsDir = join(root, 'versions');

  const activeWatchers = new Map();
  let watcherSeq = 0;
  let leaseSeq = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch(path) {
      const id = ++watcherSeq;
      activeWatchers.set(id, path);
      return () => activeWatchers.delete(id);
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    const tabId = opened.tabs[0].id;
    assert.equal(activeWatchers.size, 1);

    // Place a regular file at the sibling park directory so parkStore.save fails.
    writeFileSync(parkDirectoryFor(versionsDir), 'blocker', 'utf8');

    await service.setShownSessions(['s2']);
    await service.settled();

    assert.equal(activeWatchers.size, 1, 'failed park save keeps live watcher intact');
    assert.ok(service.tabView('s1', tabId), 'failed park save never destroys live tab');
  } finally {
    service.dispose();
  }
});

test('concurrent wake during parkNow preserves live tabs and removes unused parked file', async () => {
  const root = makeTempRoot('mixdog-vis-park-wake-');
  const filePath = join(root, 'page.html');
  writeFileSync(filePath, '<h1>live</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const activeWatchers = new Map();
  let watcherSeq = 0;
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch(path) {
      const id = ++watcherSeq;
      activeWatchers.set(id, path);
      return () => activeWatchers.delete(id);
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    const tabId = opened.tabs[0].id;

    // Trigger parkNow (enters async parkStore.save), then immediately wake s1 before save completes.
    const parking = service.setShownSessions(['s2']);
    const waking = service.setShownSessions(['s1']);
    await Promise.all([parking, waking]);
    await service.settled();

    assert.equal(activeWatchers.size, 1, 'woken session keeps its live watcher');
    assert.ok(service.tabView('s1', tabId), 'woken session keeps its live tab');
    const parkedDir = parkDirectoryFor(versionsDir);
    const leftover = existsSync(parkedDir) ? readdirSync(parkedDir).filter((name) => name.endsWith('.json')) : [];
    assert.deepEqual(leftover, [], 'unused parked file from aborted park is cleaned up');
  } finally {
    service.dispose();
  }
});

test('releaseSession and dispose mid-hydration do not resurrect sessions or leak watchers and inline leases', async () => {
  for (const mode of ['release', 'dispose']) {
    const root = makeTempRoot(`mixdog-vis-hydrate-${mode}-`);
    const filePath = join(root, 'page.html');
    writeFileSync(filePath, '<h1>live</h1>', 'utf8');
    const versionsDir = join(root, 'versions');
    const activeWatchers = new Map();
    const revoked = [];
    let watcherSeq = 0;
    let leaseSeq = 0;
    let holdHydrate = false;
    let releaseHydrate;
    let inlineStarted;
    const inlineWaiting = new Promise((resolve) => (inlineStarted = resolve));

    const service = createVisualizeService({
      windowAvailable: () => true,
      browserAvailable: () => false,
      recentShownLimit: 0,
      versions: { directory: versionsDir },
      preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
      prepareInlinePage: async () => {
        const url = `http://127.0.0.1:4100/virtual-${++leaseSeq}/index.html`;
        if (holdHydrate) {
          inlineStarted();
          await new Promise((resolve) => (releaseHydrate = resolve));
        }
        return url;
      },
      revokeInlinePage: (url) => revoked.push(url),
      publish: () => {},
      watch(path) {
        const id = ++watcherSeq;
        activeWatchers.set(id, path);
        return () => activeWatchers.delete(id);
      },
      annotate: async () => [],
      capture: async () => Buffer.from('PNG'),
      onScreen: async () => 'visible',
      delay: async () => {},
    });

    try {
      await service.setShownSessions(['s1']);
      await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['page.html'] } });
      await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: root,
        input: { content: { kind: 'html', title: 'Inline', source: '<p>x</p>' } },
      });
      await service.setShownSessions([]);
      await service.settled();
      assert.equal(activeWatchers.size, 0);
      revoked.length = 0;

      // Start hydration and suspend mid-flight while prepareInlinePage is awaiting.
      holdHydrate = true;
      const hydrating = service.setShownSessions(['s1']);
      await inlineWaiting;

      let finishing = Promise.resolve();
      if (mode === 'release') finishing = service.releaseSession('s1');
      else service.dispose();

      releaseHydrate();
      await Promise.all([hydrating, finishing]);
      await service.settled();

      assert.equal(service.snapshot().length, 0, `${mode} mid-hydration never resurrects the session`);
      assert.equal(activeWatchers.size, 0, `${mode} mid-hydration leaks zero file watchers`);
      assert.equal(revoked.length, 1, `${mode} mid-hydration revokes newly created inline lease`);
    } finally {
      service.dispose();
    }
  }
});

test('fast commands mutating live state while parkStore.save is in flight are not overwritten on rehydration', async () => {
  const root = makeTempRoot('mixdog-vis-park-mutate-');
  const fileA = join(root, 'a.html');
  const fileB = join(root, 'b.html');
  writeFileSync(fileA, '<h1>A</h1>', 'utf8');
  writeFileSync(fileB, '<h1>B</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const innerStore = createVisualizeParkStore(join(versionsDir, 'parked'));

  let holdFirstSave = true;
  let firstSaveStarted;
  const firstSaveWaiting = new Promise((resolve) => (firstSaveStarted = resolve));
  let releaseFirstSave;
  const parkStore = {
    ...innerStore,
    async save(sessionId, data) {
      if (holdFirstSave) {
        holdFirstSave = false;
        firstSaveStarted();
        await new Promise((resolve) => (releaseFirstSave = resolve));
      }
      return innerStore.save(sessionId, data);
    },
  };

  let leaseSeq = 0;
  let mutationsApplied;
  const bothMutationsDone = new Promise((resolve) => (mutationsApplied = resolve));
  let tabA;
  let tabB;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    parkStore,
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: (event) => {
      if (
        tabA &&
        tabB &&
        event.sessionId === 's1' &&
        event.state.tabs.length === 1 &&
        event.state.tabs[0].id === tabA &&
        event.state.tabs[0].networkAllowed === undefined
      ) {
        mutationsApplied();
      }
    },
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const openA = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['a.html'] },
    });
    const openB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['b.html'] },
    });
    tabA = openA.tabs[0].id;
    tabB = openB.tabs[0].id;
    assert.equal(service.tabView('s1', tabA)?.networkAllowed, true);

    // Start parking s1 and suspend while parkStore.save is writing the pre-mutation snapshot.
    const parking = service.setShownSessions(['s2']);
    await firstSaveWaiting;

    // Mutate state in place while the first park save is still in flight: close tabB and disable network on tabA.
    const closeCmd = service.command({ action: 'close', sessionId: 's1', tabId: tabB });
    const networkCmd = service.command({ action: 'network', sessionId: 's1', tabId: tabA, allow: false });
    await bothMutationsDone;
    // Let both withSessionOp finally blocks drop activeOps back to 0 before the first save resolves.
    await Promise.resolve();

    // Release the stale first save so parking finishes cleanly.
    releaseFirstSave();
    await Promise.all([parking, closeCmd, networkCmd]);
    await service.settled();

    // Session should now be parked with the post-mutation state; rehydrate and verify.
    await service.setShownSessions(['s1']);
    await service.settled();

    const restored = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(restored, 'session rehydrates cleanly');
    assert.deepEqual(
      restored.tabs.map((tab) => tab.id),
      [tabA],
      'closed tabB is never resurrected by stale park snapshot'
    );
    assert.equal(
      restored.tabs[0].networkAllowed,
      undefined,
      'networkAllowed=false mutation is preserved across park and rehydrate'
    );
  } finally {
    service.dispose();
  }
});

test('hydrating a kept-version inline tab claims the live lease so Back to live keeps enforcing disabled network', async () => {
  const root = makeTempRoot('mixdog-vis-hydrate-lease-');
  const versionsDir = join(root, 'versions');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    prepareInlinePage: async () => `http://127.0.0.1:4100/virtual-${++leaseSeq}/index.html`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'App', source: '<p>v1</p>' } },
    });
    const tabId = first.tabs[0].id;
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'App', source: '<p>v2</p>' } },
    });
    await service.command({ action: 'network', sessionId: 's1', tabId, allow: false });
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });

    // Park while viewing kept version 1 (compare off), then rehydrate.
    await service.setShownSessions([]);
    await service.settled();
    await service.setShownSessions(['s1']);
    await service.settled();

    const keptUrl = service.tabView('s1', tabId)?.panes[0]?.url;
    assert.ok(keptUrl);
    assert.equal(
      service.guardRequest([keptUrl], { url: 'https://evil.example/data', resourceType: 'xhr' }),
      true,
      'kept version lease blocks external network after hydrate'
    );

    // Click "Back to live" and verify the live inline HTML lease is claimed and blocks external network.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: null, compare: false });
    const liveUrl = service.tabView('s1', tabId)?.panes[0]?.url;
    assert.ok(liveUrl && liveUrl !== keptUrl);
    assert.equal(
      service.guardRequest([liveUrl], { url: 'https://evil.example/data', resourceType: 'xhr' }),
      true,
      'live inline lease prepared during hydrate enforces disabled network after Back to live'
    );
  } finally {
    service.dispose();
  }
});

test('pre-park leases enforce network restrictions toggled off after park and rehydrate', async () => {
  const root = makeTempRoot('mixdog-vis-prepark-policy-');
  writeFileSync(join(root, 'page.html'), '<h1>page</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    const tabId = opened.tabs[0].id;
    const preParkUrl = service.tabView('s1', tabId)?.panes[0]?.url;
    assert.ok(preParkUrl);
    assert.equal(service.guardRequest([preParkUrl], { url: 'https://outside.test/a', resourceType: 'fetch' }), false);

    // Park and rehydrate so a fresh TabState object is created for the same (s1, tabId).
    await service.setShownSessions([]);
    await service.settled();
    await service.setShownSessions(['s1']);
    await service.settled();

    const postHydrateUrl = service.tabView('s1', tabId)?.panes[0]?.url;
    assert.ok(postHydrateUrl && postHydrateUrl !== preParkUrl);

    // Disable network on the rehydrated tab: BOTH pre-park and post-hydrate leases must now block network.
    await service.command({ action: 'network', sessionId: 's1', tabId, allow: false });
    assert.equal(
      service.guardRequest([postHydrateUrl], { url: 'https://outside.test/b', resourceType: 'fetch' }),
      true,
      'post-hydrate lease enforces allowNetwork=false'
    );
    assert.equal(
      service.guardRequest([preParkUrl], { url: 'https://outside.test/c', resourceType: 'fetch' }),
      true,
      'pre-park lease enforces allowNetwork=false toggled after rehydration'
    );
  } finally {
    service.dispose();
  }
});

test('releaseSession during await recordVersion aborts open without recreating or publishing deleted session', async () => {
  const root = makeTempRoot('mixdog-vis-release-record-ver-');
  writeFileSync(join(root, 'page.html'), '<h1>hello</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const activeWatchers = new Map();
  const events = [];
  let watcherSeq = 0;
  let leaseSeq = 0;
  let releasePromise = null;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: (event) => events.push(event),
    watch(path) {
      const id = ++watcherSeq;
      activeWatchers.set(id, path);
      if (!releasePromise) {
        // watchTab runs immediately before await recordVersion; release s1 on the next microtask while recordVersion awaits.
        queueMicrotask(() => {
          releasePromise = service.releaseSession('s1');
        });
      }
      return () => activeWatchers.delete(id);
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    await assert.rejects(
      service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['page.html'] } }),
      /released/
    );
    assert.ok(releasePromise, 'releaseSession was triggered while recordVersion was in flight');
    await releasePromise;
    await service.settled();

    assert.deepEqual(service.snapshot(), [], 'deleted session is not recreated by finishOpen after recordVersion');
    assert.deepEqual(
      events.filter((event) => event.sessionId === 's1'),
      [],
      'deleted tab is never published after releaseSession during recordVersion'
    );
    assert.equal(activeWatchers.size, 0, 'watcher created before recordVersion is cleaned up');
  } finally {
    service.dispose();
  }
});

test('transient park-store disk read failure preserves parked session and retries on next show', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-park-transient-read-'));
  const parkDir = join(root, 'parked');
  const directStore = createVisualizeParkStore(parkDir);
  try {
    await directStore.save('s-dir', {
      active: 'v1',
      counter: 1,
      cwd: root,
      history: [],
      tabs: [],
    });
    await directStore.save('s-bad-json', {
      active: null,
      counter: 0,
      cwd: root,
      history: [],
      tabs: [],
    });
    const [fileA, fileB] = readdirSync(parkDir).sort();
    // Corrupt one file and replace the other with a directory so readFile throws non-ENOENT (EISDIR).
    const firstPath = join(parkDir, fileA);
    const secondPath = join(parkDir, fileB);
    const firstContent = JSON.parse(await (await import('node:fs/promises')).readFile(firstPath, 'utf8'));
    const dirTarget = firstContent.active === 'v1' ? firstPath : secondPath;
    const corruptTarget = dirTarget === firstPath ? secondPath : firstPath;
    unlinkSync(dirTarget);
    mkdirSync(dirTarget);
    writeFileSync(corruptTarget, '{not-json', 'utf8');

    assert.equal(await directStore.load('s-missing'), null, 'ENOENT returns null');
    assert.equal(await directStore.load('s-bad-json'), null, 'corrupt JSON returns null');
    await assert.rejects(
      () => directStore.load('s-dir'),
      (error) => error?.code !== 'ENOENT',
      'non-ENOENT filesystem error rejects instead of returning null'
    );
  } finally {
    directStore.dispose();
    await directStore.settled();
  }

  // End-to-end service test with simulated transient EBUSY failures on parkStore.load.
  writeFileSync(join(root, 'page.html'), '<h1>Persisted</h1>', 'utf8');
  const backing = createVisualizeParkStore(join(root, 'service-parked'));
  let remainingFailures = 0;
  const parkStore = {
    save: (sessionId, data) => backing.save(sessionId, data),
    load: async (sessionId) => {
      if (remainingFailures > 0) {
        remainingFailures -= 1;
        const error = Object.assign(new Error('EBUSY: resource busy or locked'), { code: 'EBUSY' });
        throw error;
      }
      return backing.load(sessionId);
    },
    remove: (sessionId) => backing.remove(sessionId),
    dispose: () => backing.dispose(),
    settled: () => backing.settled(),
  };

  let leaseSeq = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    parkStore,
    versions: { directory: join(root, 'versions') },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    inspectOffscreen: async () => ({ result: { findingCount: 0 }, problems: [] }),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Persisted Page' },
    });
    const tabId = opened.tabs[0].id;
    await service.setShownSessions([]);
    await service.settled();

    // First show hits transient EBUSY: parked entry must remain intact in snapshot, not dropped.
    remainingFailures = 1;
    await service.setShownSessions(['s1']);
    const snapAfterTransientShow = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(snapAfterTransientShow, 'parked session survives transient load error on show');
    assert.equal(snapAfterTransientShow.tabs.length, 1);
    assert.equal(snapAfterTransientShow.tabs[0].panes[0].url, '', 'still parked awaiting retry');

    // Operation hitting transient EBUSY rejects without dropping parked state or creating a blank session.
    remainingFailures = 1;
    await assert.rejects(() => service.paneText('s1', tabId, 0), /EBUSY/);
    assert.ok(
      service.snapshot().find((entry) => entry.sessionId === 's1'),
      'parked session survives transient load error on operation'
    );

    // Next show succeeds and restores live tab URLs and history from the intact park file.
    await service.setShownSessions(['s1']);
    const restored = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(restored?.tabs.length, 1);
    assert.equal(restored?.tabs[0]?.id, tabId);
    assert.ok(restored?.tabs[0]?.panes[0]?.url, 'hydrated with live lease URL on retry');
    assert.equal(restored?.history?.length, 1);
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Persisted</h1>');
  } finally {
    service.dispose();
    await parkStore.settled();
  }
});
