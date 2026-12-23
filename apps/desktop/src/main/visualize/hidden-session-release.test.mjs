import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, realpathSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeParkStore, parkDirectoryFor, stripParkedHistory } from './park-store.ts';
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
    service.setTurnActive('s1', false);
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

test('MRU keeps recent switches warm, revokes inline virtual leases on park/replace/close, and respects remoteViewing', async () => {
  const root = makeTempRoot('mixdog-vis-mru-');
  const filePath = join(root, 'a.html');
  writeFileSync(filePath, '<p>a</p>', 'utf8');
  const versionsDir = join(root, 'versions');
  const revoked = [];
  const activeWatchers = new Map();
  let watcherSeq = 0;
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 2,
    remoteViewing: async (sessionId) => sessionId === 's-remote',
    revokeInlinePage: (url) => revoked.push(url),
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    prepareInlinePage: async () => `http://127.0.0.1:4100/virtual-${++leaseSeq}/index.html`,
    publish: () => {},
    watch: (path) => {
      const id = ++watcherSeq;
      activeWatchers.set(id, path);
      return () => activeWatchers.delete(id);
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    thumbnail: async () => Buffer.from('PNG'),
    thumbnailOffscreen: async () => Buffer.from('PNG'),
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['a.html'] } });
    const inline1 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'chart', title: 'Chart', source: '{"series":[]}' } },
    });
    const chartTabId = inline1.tabs.find((t) => t.label === 'Chart')?.id;
    assert.ok(chartTabId);
    const firstInlineUrl = service.tabView('s1', chartTabId)?.panes[0]?.url;
    assert.ok(firstInlineUrl);

    // Updating the inline tab revokes the replaced virtual lease.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'chart', title: 'Chart', source: '{"series":[{"type":"bar"}]}' } },
    });
    assert.ok(revoked.includes(firstInlineUrl), 'replaced inline virtual lease is revoked');
    const secondInlineUrl = service.tabView('s1', chartTabId)?.panes[0]?.url;

    // Quick A -> B -> A switch stays inside MRU (limit 2): s1 is NOT parked.
    await service.setShownSessions(['s2']);
    await service.settled();
    assert.equal(activeWatchers.size, 1, 's1 stays warm inside recentShown MRU');
    assert.equal(revoked.includes(secondInlineUrl), false);

    // Switching to s3 evicts s1 from MRU (limit 2 -> s2, s3) and parks s1, revoking its virtual lease.
    await service.setShownSessions(['s3']);
    await service.settled();
    assert.equal(activeWatchers.size, 0, 'evicted MRU session parks and drops file watcher');
    assert.ok(revoked.includes(secondInlineUrl), 'parking revokes inline virtual lease');

    // A session viewed on a paired phone stays unparked even when the desktop window hides.
    await service.setShownSessions(['s-remote']);
    await service.execute({ action: 'open', sessionId: 's-remote', cwd: root, input: { targets: ['a.html'] } });
    assert.equal(activeWatchers.size, 1);
    await service.setShownSessions([]);
    await service.settled();
    assert.equal(activeWatchers.size, 1, 'remoteViewing session stays unparked when desktop window hides');
  } finally {
    service.dispose();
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

test('lease-guard retains minimal policy metadata instead of TabState and syncs network policy updates', async () => {
  const { createLeaseGuard } = await import('./lease-guard.ts');
  const blocked = [];
  const guard = createLeaseGuard((lease, kind, message) => blocked.push({ lease, kind, message }));

  const url = 'http://127.0.0.1:4100/lease-abc/index.html';
  const claimAndDrop = () => {
    const tab = { id: 'v1', allowNetwork: false, inline: { kind: 'html', source: 'x'.repeat(1024) } };
    const ref = new WeakRef(tab);
    guard.claimLeases('s1', tab, [{ kind: 'html', label: 'index.html', target: 'index.html', url }]);

    assert.equal(guard.guardRequest([url], { url: 'https://outside.test/a', resourceType: 'fetch' }), true);
    assert.equal(blocked.length, 1);

    tab.allowNetwork = true;
    guard.updatePolicy('s1', tab);
    assert.equal(guard.guardRequest([url], { url: 'https://outside.test/b', resourceType: 'fetch' }), false);

    tab.allowNetwork = false;
    guard.updatePolicy('s1', tab);
    return ref;
  };
  const ref = claimAndDrop();
  // Last policy remains enforced even after TabState reference is dropped.
  assert.equal(guard.guardRequest([url], { url: 'https://outside.test/c', resourceType: 'fetch' }), true);
  assert.equal(blocked.length, 2);
  if (typeof globalThis.gc === 'function') {
    await new Promise((resolve) => setImmediate(resolve));
    globalThis.gc();
    assert.equal(ref.deref(), undefined, 'TabState is eligible for GC once unreferenced');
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

test('turn starting while session is parked preserves previous tabs in snapshots and after mid-turn hydration', async () => {
  const root = makeTempRoot('mixdog-vis-park-turn-');
  writeFileSync(join(root, 'a.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(root, 'b.html'), '<h1>B</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const events = [];
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: (event) => events.push(event),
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
      input: { targets: ['a.html'] },
    });
    const tabA = first.tabs[0].id;

    // Park s1 while idle.
    await service.setShownSessions(['s2']);
    await service.settled();
    assert.equal(service.tabView('s1', tabA), null);

    // Start a turn while s1 is parked: snapshots must keep s1's previous tab visible and marked held.
    await service.setTurnActive('s1', true);
    const parkedHeldSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(parkedHeldSnap, 'parked session with active turn stays in snapshot()');
    assert.equal(parkedHeldSnap.held, true);
    assert.deepEqual(
      parkedHeldSnap.tabs.map((t) => t.id),
      [tabA],
      'previous tab stays visible while turn runs on parked session'
    );
    const parkedHeldHost = service.hostSnapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(parkedHeldHost?.held, true);
    assert.deepEqual(
      parkedHeldHost?.tabs.map((t) => t.id),
      [tabA]
    );

    // Switch back to s1 mid-turn: hydration refreshes hold.shown with live URLs for previous tabs.
    events.length = 0;
    await service.setShownSessions(['s1']);
    await service.settled();
    const hydratedHeldSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(hydratedHeldSnap?.held, true);
    assert.deepEqual(
      hydratedHeldSnap?.tabs.map((t) => t.id),
      [tabA]
    );
    assert.ok(hydratedHeldSnap?.tabs[0]?.panes[0]?.url, 'hydrated mid-turn tab has a live URL');
    assert.equal(events.at(-1)?.held, true);
    assert.ok(events.at(-1)?.state.tabs[0]?.panes[0]?.url);

    // Agent opens b.html during the same turn: stays held behind a.html until turn end.
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['b.html'] } });
    assert.deepEqual(
      service
        .snapshot()
        .find((entry) => entry.sessionId === 's1')
        ?.tabs.map((t) => t.id),
      [tabA]
    );

    await service.setTurnActive('s1', false);
    const afterEnd = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterEnd?.held, undefined);
    assert.equal(afterEnd?.tabs.length, 2);
  } finally {
    service.dispose();
  }
});

test('hiding window while parked session hydration is pending aborts hydration without leaking watchers or leases', async () => {
  const root = makeTempRoot('mixdog-vis-hide-mid-hydrate-');
  writeFileSync(join(root, 'page.html'), '<h1>live</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const activeWatchers = new Map();
  const revoked = [];
  let watcherSeq = 0;
  let leaseSeq = 0;
  let holdHydrate = false;
  let hydrateBlocked;
  const hydrateWaiting = new Promise((resolve) => (hydrateBlocked = resolve));
  let releaseHydrate;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    prepareInlinePage: async () => {
      const url = `http://127.0.0.1:4100/virtual-${++leaseSeq}/index.html`;
      if (holdHydrate) {
        holdHydrate = false;
        hydrateBlocked();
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
    const fileOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'Inline', source: '<p>x</p>' } },
    });
    const fileTabId = fileOpen.tabs[0].id;

    // Park s1.
    await service.setShownSessions([]);
    await service.settled();
    assert.equal(activeWatchers.size, 0);
    revoked.length = 0;

    // Begin hydrating s1, then hide the window before pane prep resolves.
    holdHydrate = true;
    const showing = service.setShownSessions(['s1']);
    await hydrateWaiting;
    const hiding = service.setShownSessions([]);
    releaseHydrate();
    await Promise.all([showing, hiding]);
    await service.settled();

    assert.equal(activeWatchers.size, 0, 'aborted hydration arms zero file watchers');
    assert.equal(service.tabView('s1', fileTabId), null, 'session stays parked after hide during pending hydration');
    assert.equal(revoked.length, 1, 'prepared inline virtual lease is revoked when hydration aborts on hide');
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs.length, 2);

    // A later show still hydrates cleanly from the preserved parked snapshot.
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(activeWatchers.size, 1);
    assert.ok(service.tabView('s1', fileTabId));
  } finally {
    service.dispose();
  }
});

test('releaseSession during operation-driven hydration aborts pending operation without resurrecting session', async () => {
  const root = makeTempRoot('mixdog-vis-op-release-');
  writeFileSync(join(root, 'a.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(root, 'b.html'), '<h1>B</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const activeWatchers = new Map();
  let watcherSeq = 0;
  let leaseSeq = 0;
  let holdHydrate = false;
  let hydrateStarted;
  const hydrateWaiting = new Promise((resolve) => (hydrateStarted = resolve));
  let releaseHydrate;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      if (holdHydrate) {
        holdHydrate = false;
        hydrateStarted();
        await new Promise((resolve) => (releaseHydrate = resolve));
      }
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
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
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['a.html'] } });
    await service.setShownSessions([]);
    await service.settled();
    assert.equal(activeWatchers.size, 0);

    // Start an operation on parked s1 that suspends during hydration, then delete s1 mid-hydration.
    holdHydrate = true;
    const pendingOp = service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['b.html'] } });
    await hydrateWaiting;

    const releasing = service.releaseSession('s1');
    releaseHydrate();

    await assert.rejects(pendingOp, /released/);
    await releasing;
    await service.settled();

    assert.deepEqual(service.snapshot(), [], 'deleted session is never resurrected by pending operation');
    assert.equal(activeWatchers.size, 0, 'deleted session arms zero file watchers');
  } finally {
    service.dispose();
  }
});

test('non-HTML tab churn does not evict tracked HTML policy boxes across park, hydrate, and updatePolicy', async () => {
  const { createLeaseGuard } = await import('./lease-guard.ts');
  const guard = createLeaseGuard(() => {});

  const preParkUrl = 'http://127.0.0.1:4100/lease-prepark/index.html';
  const preParkTab = { id: 'v1', allowNetwork: true };
  guard.claimLeases('s1', preParkTab, [{ kind: 'html', label: 'index.html', target: 'index.html', url: preParkUrl }]);
  assert.equal(guard.guardRequest([preParkUrl], { url: 'https://outside.test/a', resourceType: 'fetch' }), false);

  // Churn more than MAX_TRACKED_LEASES (4096) distinct non-HTML tabs across sessions.
  for (let i = 0; i < 4200; i += 1) {
    guard.claimLeases(`non-html-${i}`, { id: `t${i}`, allowNetwork: true }, [
      { kind: 'image', label: 'pic.png', target: 'pic.png', url: `http://127.0.0.1:4100/img-${i}/pic.png` },
      { kind: 'inline', label: 'Chart', target: 'Chart', url: '' },
    ]);
  }

  // Simulate park + hydrate with a fresh TabState object and a fresh lease for the same (s1, v1).
  const postHydrateUrl = 'http://127.0.0.1:4100/lease-posthydrate/index.html';
  const hydratedTab = { id: 'v1', allowNetwork: true };
  guard.claimLeases('s1', hydratedTab, [
    { kind: 'html', label: 'index.html', target: 'index.html', url: postHydrateUrl },
  ]);

  // Toggle network off on the hydrated tab: both post-hydrate and retained pre-park leases must block.
  hydratedTab.allowNetwork = false;
  guard.updatePolicy('s1', hydratedTab);
  assert.equal(
    guard.guardRequest([postHydrateUrl], { url: 'https://outside.test/b', resourceType: 'fetch' }),
    true,
    'post-hydrate lease enforces allowNetwork=false'
  );
  assert.equal(
    guard.guardRequest([preParkUrl], { url: 'https://outside.test/c', resourceType: 'fetch' }),
    true,
    'retained pre-park lease still receives updatePolicy after heavy non-HTML tab churn'
  );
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

test('setShownSessions queued behind non-publishing paneText hydration publishes restored pane URLs', async () => {
  const root = makeTempRoot('mixdog-vis-overlap-hydrate-');
  writeFileSync(join(root, 'page.html'), '<h1>restored</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const events = [];
  let leaseSeq = 0;
  let holdPrepare = false;
  let prepareStarted;
  const prepareWaiting = new Promise((resolve) => (prepareStarted = resolve));
  let releasePrepare;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      if (holdPrepare) {
        holdPrepare = false;
        prepareStarted();
        await new Promise((resolve) => (releasePrepare = resolve));
      }
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    publish: (event) => events.push(event),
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

    // Park s1 while hidden.
    await service.setShownSessions([]);
    await service.settled();
    events.length = 0;

    // Start operation-driven hydration (paneText uses publishAfter: false) and overlap setShownSessions(['s1']).
    holdPrepare = true;
    const textPromise = service.paneText('s1', tabId, 0);
    await prepareWaiting;

    const showPromise = service.setShownSessions(['s1']);
    releasePrepare();

    const [textResult] = await Promise.all([textPromise, showPromise]);
    await service.settled();

    assert.equal(textResult.text, '<h1>restored</h1>');
    const published = events.filter((event) => event.sessionId === 's1');
    assert.ok(published.length > 0, 'overlapping setShownSessions publishes restored state once hydration finishes');
    const publishedUrl = published.at(-1)?.state?.tabs?.[0]?.panes?.[0]?.url;
    assert.ok(publishedUrl, 'published restored snapshot carries a live pane URL');
    assert.equal(publishedUrl, service.tabView('s1', tabId)?.panes[0]?.url);
  } finally {
    service.dispose();
  }
});

test('parking strips inline history sources from memory and restores them from parkStore on hydration', async () => {
  const bigSource = `<svg>${'x'.repeat(200_000)}</svg>`;
  const stripped = stripParkedHistory([
    {
      id: 'in-1',
      key: 'inline:Big',
      label: 'Big',
      remoteLabel: 'Big',
      kind: 'svg',
      targets: [],
      content: { kind: 'svg', title: 'Big', source: bigSource },
      at: 1,
      versions: 1,
    },
  ]);
  assert.equal(stripped[0].content?.source, '', 'stripParkedHistory drops inline source bytes');
  assert.equal(stripped[0].content?.deferred, true, 'stripParkedHistory marks inline history deferred');
  assert.equal(stripped[0].content?.title, 'Big');

  // End-to-end: prove a closed inline history entry clicked under a parked hold loads its source from parkStore.
  const root = realpathSync(makeTempRoot('mixdog-vis-parked-inline-history-'));
  const backing = createVisualizeParkStore(join(root, 'parked'));
  const diskMarker = '<svg>restored-from-disk-store</svg>';
  let loadCalls = 0;
  const parkStore = {
    save: (sessionId, data) => backing.save(sessionId, data),
    load: async (sessionId) => {
      loadCalls += 1;
      const loaded = await backing.load(sessionId);
      if (loaded) {
        for (const entry of loaded.history) {
          if (entry.content?.title === 'Big') entry.content = { ...entry.content, source: diskMarker };
        }
      }
      return loaded;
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
    prepareInlinePage: async () => `http://127.0.0.1:4100/lease-${++leaseSeq}/inline.html`,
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
      input: { content: { kind: 'svg', title: 'Big', source: bigSource } },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: opened.tabs[0].id });

    // Park s1 while idle, then start a turn hold while parked.
    await service.setShownSessions([]);
    await service.settled();
    await service.setTurnActive('s1', true);
    const entryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Big')?.id;
    assert.ok(entryId);

    // Click the closed inline history row during the parked hold: hydrates full source from disk store.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: entryId });
    assert.ok(loadCalls > 0, 'hydration loaded full inline history from parkStore');
    const reopenedTab = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(
      reopenedTab?.panes[0]?.inline?.source,
      diskMarker,
      'inline source was hydrated from parkStore on disk rather than retained in parkedSessions memory'
    );
  } finally {
    service.dispose();
    await parkStore.settled();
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

test('inline-only session parked before version-store init survives first file snapshot in another session', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-park-sibling-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>File Session</h1>', 'utf8');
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
    const inlineOpened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: {
        content: {
          kind: 'html',
          source: '<h1>Inline Parked Before Versions Init</h1>',
          title: 'Inline',
        },
      },
    });
    const inlineTabId = inlineOpened.tabs[0].id;

    // Park s1 before any file snapshot has run (versionsDir has not been initialized yet).
    await service.setShownSessions([]);
    await service.settled();
    const parkedDir = parkDirectoryFor(versionsDir);
    assert.equal(
      existsSync(parkedDir) && readdirSync(parkedDir).some((name) => name.endsWith('.json')),
      true,
      'parked inline session is stored in sibling park directory'
    );

    // Open a file in s2, triggering versions.ts first-use wipe of versionsDir.
    await service.setShownSessions(['s2']);
    await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: root,
      input: { targets: ['page.html'], label: 'File' },
    });

    // Hydrate s1: its parked JSON must survive versionsDir initialization intact.
    await service.setShownSessions(['s1']);
    await service.settled();
    const s1Snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(s1Snap?.tabs.length, 1);
    assert.equal(s1Snap?.tabs[0]?.id, inlineTabId);
    assert.equal((await service.paneText('s1', inlineTabId, 0)).text, '<h1>Inline Parked Before Versions Init</h1>');
  } finally {
    service.dispose();
  }
});
