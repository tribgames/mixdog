import assert from 'node:assert/strict';
import { mkdirSync, readdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('rehydrating a parked file tab preserves selected past version and compare targets inside version.dir', async () => {
  const root = makeTempRoot('mixdog-vis-park-ver-');
  const filePath = join(root, 'page.html');
  writeFileSync(filePath, '<h1>v1</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  const preparedTargets = [];
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      preparedTargets.push({ path: target.path, root: target.root, label: target.label });
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    prepareInlinePage: async () => `http://127.0.0.1:4100/lease-${++leaseSeq}/inline.html`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    thumbnail: async () => Buffer.from('PNG'),
    thumbnailOffscreen: async () => Buffer.from('PNG'),
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    const tabId = first.tabs[0].id;
    writeFileSync(filePath, '<h1>v2</h1>', 'utf8');
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'] },
    });
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });
    await service.settled();

    // Park on window hide, then rehydrate.
    await service.setShownSessions([]);
    await service.settled();
    preparedTargets.length = 0;

    await service.setShownSessions(['s1']);
    await service.settled();

    const restored = service.snapshot().find((entry) => entry.sessionId === 's1');
    const restoredTab = restored?.tabs.find((tab) => tab.id === tabId);
    assert.equal(restoredTab?.version, 1, 'selected past version is preserved after park/rehydrate');
    assert.equal(restoredTab?.compare, true, 'compare view is preserved after park/rehydrate');
    const pastTarget = preparedTargets.find((entry) => entry.root.startsWith(versionsDir));
    assert.ok(pastTarget, 'past version pane was prepared from version.dir instead of mangled host root');
    assert.ok(pastTarget.path.startsWith(pastTarget.root));
  } finally {
    service.dispose();
  }
});

test('version store drops in-memory thumbnail after writing <dir>.png and reads it from disk', async () => {
  const { createVisualizeVersionStore } = await import('./versions.ts');
  const root = makeTempRoot('mixdog-vis-ver-thumb-');
  const filePath = join(root, 'pic.png');
  writeFileSync(filePath, 'PNG-BYTES');
  const store = createVisualizeVersionStore({ directory: join(root, 'versions') });
  try {
    await store.snapshot('s1', 'v1', [{ kind: 'image', path: filePath, root }]);
    const pic = `data:image/png;base64,${Buffer.from('CARD-1').toString('base64')}`;
    assert.equal(store.keepThumbnail('s1', 'v1', 1, pic), true);
    await store.settled();
    assert.equal(store.get('s1', 'v1', 1)?.thumbnail, undefined, 'thumbnail cleared from heap once written');
    assert.equal(await store.readThumbnail('s1', 'v1', 1), pic, 'thumbnail read back from disk');
  } finally {
    await store.dropSession('s1');
  }
});

test('editing a file while parked records a new version on hydrate so version 1 stays immutable in normal and compare views', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-parked-edit-version-'));
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>Version One</h1>', 'utf8');

  let leaseSeq = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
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
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0]?.versions?.length, 1);

    // Park s1 (stopping file watcher), edit page.html on disk, then hydrate s1 again.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, '<h1>Version Two Edited While Parked</h1>', 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();

    const hydratedSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(hydratedSnap?.tabs[0]?.versions?.length, 2, 'hydrate recorded disk edit as version 2');
    assert.equal(hydratedSnap?.history?.[0]?.versions, 2, 'history version count updated on hydrate');
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version Two Edited While Parked</h1>');

    // Selecting version 1 (normal view) must display original v1 bytes, NOT the edited live bytes.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version One</h1>');

    // Selecting version 1 with compare must display v1 alongside the live v2 edit consistently.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version One</h1>');
    assert.equal((await service.paneText('s1', tabId, 1)).text, '<h1>Version Two Edited While Parked</h1>');

    // Selecting version 2 returns to the edited live bytes.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 2, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version Two Edited While Parked</h1>');
  } finally {
    service.dispose();
  }
});

test('selected v1 stays pinned and is not evicted when hydration records v21', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-hydrate-pin-v1-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>v1</h1>', 'utf8');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir, maxVersionsPerTab: 20 },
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
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;

    for (let n = 2; n <= 20; n += 1) {
      writeFileSync(page, `<h1>v${n}</h1>`, 'utf8');
      await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: root,
        input: { targets: ['page.html'], label: 'Page' },
      });
    }
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0]?.versions?.length, 20);

    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>v1</h1>');

    // Park s1 while v1 is selected, write v21 on disk, then hydrate.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, '<h1>v21</h1>', 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();

    const hydratedTab = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    const keptNumbers = (hydratedTab?.versions ?? []).map((version) => version.n);
    assert.equal(keptNumbers.includes(1), true, 'selected v1 was preserved during v21 eviction');
    assert.equal(keptNumbers.includes(21), true, 'v21 was recorded on hydrate');
    assert.equal(keptNumbers.length, 20, 'oldest unpinned version was evicted instead of pinned v1');
    assert.equal(hydratedTab?.version, 1, 'hydrated tab remains on selected v1');
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>v1</h1>');

    await service.command({ action: 'version', sessionId: 's1', tabId, version: null, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>v21</h1>');
  } finally {
    service.dispose();
  }
});

test('replacing a parked file with an oversize file keeps v1 selectable instead of conflating too-large with unchanged', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-park-oversize-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  const smallV1 = '<h1>Small V1</h1>';
  const bigLive = `<h1>${'X'.repeat(128)}</h1>`;
  writeFileSync(page, smallV1, 'utf8');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir, maxSnapshotBytes: 64 },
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
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0]?.versions?.length, 1);

    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, bigLive, 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();

    assert.equal((await service.paneText('s1', tabId, 0)).text, bigLive);

    // Selecting v1 (normal view) must render original immutable v1 bytes, not the unkept oversize live file.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, smallV1);

    // Compare mode renders original v1 beside the unkept oversize live file.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });
    assert.equal((await service.paneText('s1', tabId, 0)).text, smallV1);
    assert.equal((await service.paneText('s1', tabId, 1)).text, bigLive);

    // Selecting null returns to live oversize file.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: null, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, bigLive);
  } finally {
    service.dispose();
  }
});

test('cancelled hydration does not drop out-of-root tab versions before commit', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-cancel-hydrate-drop-'));
  const projectDir = join(root, 'project');
  const dirA = join(projectDir, 'dir-a');
  const outsideDir = join(root, 'outside');
  const versionsDir = join(root, 'versions');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(outsideDir, { recursive: true });
  const pageA = join(dirA, 'page.html');
  const page2 = join(projectDir, 'second.html');
  writeFileSync(pageA, '<h1>v1</h1>', 'utf8');
  writeFileSync(join(outsideDir, 'page.html'), '<h1>outside</h1>', 'utf8');
  writeFileSync(page2, '<h1>second</h1>', 'utf8');
  const linkS = join(projectDir, 'link-s');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

  let leaseSeq = 0;
  let holdSecond = false;
  let secondStarted;
  let releaseSecond;
  const secondEntered = new Promise((resolve) => (secondStarted = resolve));
  const secondGate = new Promise((resolve) => (releaseSecond = resolve));

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      if (holdSecond && target.target === 'second.html') {
        secondStarted();
        await secondGate;
      }
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const tab1 = (
      await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: projectDir,
        input: { targets: ['link-s/page.html'], label: 'Link S' },
      })
    ).tabs[0].id;
    writeFileSync(pageA, '<h1>v2</h1>', 'utf8');
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: projectDir,
      input: { targets: ['link-s/page.html'], label: 'Link S' },
    });
    await service.command({ action: 'version', sessionId: 's1', tabId: tab1, version: 1, compare: false });
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: projectDir,
      input: { targets: ['second.html'], label: 'Second' },
    });

    // Park s1, point link-s outside root, begin hydration, and cancel while second tab prepares.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkS);
    symlinkSync(outsideDir, linkS, linkType);

    holdSecond = true;
    const waking = service.setShownSessions(['s1']);
    await secondEntered;
    const hiding = service.setShownSessions([]);
    releaseSecond();
    await Promise.all([waking, hiding]);
    await service.settled();

    // Restore link-s back inside projectDir and wake s1: tab1's [1, 2] history and v1 bytes must survive!
    holdSecond = false;
    unlinkSync(linkS);
    symlinkSync(dirA, linkS, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    const restoredTab1 = snap?.tabs.find((tab) => tab.id === tab1);
    assert.deepEqual(
      restoredTab1?.versions?.map((version) => version.n),
      [1, 2],
      'cancelled hydration preserved tab1 version history'
    );
    assert.equal(restoredTab1?.version, 1);
    assert.equal((await service.paneText('s1', tab1, 0)).text, '<h1>v1</h1>');
  } finally {
    service.dispose();
  }
});

test('turn-end thumbnail on liveUnkept does not overwrite the newest kept version thumbnail', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-unkept-thumb-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>Kept A</h1>', 'utf8');
  let leaseSeq = 0;
  let currentPng = Buffer.from('PNG-KEPT-A');
  const dataUrl = (buf) => `data:image/png;base64,${buf.toString('base64')}`;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir, maxSnapshotBytes: 64 },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => currentPng,
    thumbnailOffscreen: async () => currentPng,
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    await service.setTurnActive('s1', true);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;
    await service.setTurnActive('s1', false);
    await service.settled();

    const thumbV1Before = await service.command({ action: 'thumbnail', sessionId: 's1', tabId, version: 1 });
    assert.equal(thumbV1Before?.thumbnail, dataUrl(Buffer.from('PNG-KEPT-A')));

    // Park, replace with oversized B, hydrate, and let a turn open/end capture B's thumbnail.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, `<h1>${'B'.repeat(128)}</h1>`, 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();

    currentPng = Buffer.from('PNG-OVERSIZED-B');
    await service.setTurnActive('s1', true);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    await service.setTurnActive('s1', false);
    await service.settled();

    const tabView = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(tabView?.liveUnkept, true);
    assert.equal(tabView?.thumbnail, dataUrl(Buffer.from('PNG-OVERSIZED-B')));
    assert.equal(tabView?.thumbnailVersion, 0);

    const thumbV1After = await service.command({ action: 'thumbnail', sessionId: 's1', tabId, version: 1 });
    assert.equal(
      thumbV1After?.thumbnail,
      dataUrl(Buffer.from('PNG-KEPT-A')),
      'kept v1 thumbnail remained PNG-KEPT-A instead of being overwritten by oversized B'
    );
  } finally {
    service.dispose();
  }
});

test('replacing an oversized parked file with different oversized content bumps revision and invalidates stale thumbnail', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-oversize-b-to-c-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>Small V1</h1>', 'utf8');
  let leaseSeq = 0;
  const pngB = Buffer.from('PNG-OVERSIZED-B');
  const expectedThumbB = `data:image/png;base64,${pngB.toString('base64')}`;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir, maxSnapshotBytes: 64 },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => pngB,
    thumbnailOffscreen: async () => pngB,
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;

    // Park, replace with oversized B, hydrate, and capture B's thumbnail at turn end.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, `<h1>${'B'.repeat(128)}</h1>`, 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();
    await service.setTurnActive('s1', true);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    await service.setTurnActive('s1', false);
    await service.settled();

    const snapB = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(snapB?.liveUnkept, true);
    assert.equal(snapB?.thumbnail, expectedThumbB);
    const revB = snapB?.revision ?? 0;

    // Park again, replace oversized B with different oversized C, then hydrate.
    await service.setShownSessions([]);
    await service.settled();
    const contentC = `<h1>${'C'.repeat(192)}</h1>`;
    writeFileSync(page, contentC, 'utf8');
    await service.setShownSessions(['s1']);
    await service.settled();

    const snapC = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(snapC?.liveUnkept, true);
    assert.ok((snapC?.revision ?? 0) > revB, 'revision bumped when oversized B was replaced by oversized C');
    assert.equal(snapC?.thumbnail, undefined, 'stale thumbnail of B was invalidated on hydrate');
    assert.equal((await service.paneText('s1', tabId, 0)).text, contentC);
  } finally {
    service.dispose();
  }
});

test('snapshot write error on hydrate marks liveUnkept so kept v1 still loads its immutable snapshot', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-hydrate-enospc-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>Version One</h1>', 'utf8');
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
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;

    // Park s1, edit page.html, and place a regular file blocking version 2's directory so versions.record fails.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, '<h1>Version Two Unkept</h1>', 'utf8');
    const [sessionHash] = readdirSync(versionsDir);
    assert.ok(sessionHash);
    writeFileSync(join(versionsDir, sessionHash, tabId, '2'), 'block-v2-write', 'utf8');

    await service.setShownSessions(['s1']);
    await service.settled();

    const snap = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(snap?.liveUnkept, true, 'failed snapshot marks liveUnkept');
    assert.equal(snap?.versions?.length, 1);
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version Two Unkept</h1>');

    // Selecting v1 normally must load immutable v1 bytes (matching Compare), not live v2 bytes.
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version One</h1>');

    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Version One</h1>');
    assert.equal((await service.paneText('s1', tabId, 1)).text, '<h1>Version Two Unkept</h1>');
  } finally {
    service.dispose();
  }
});

test('waking with kept v1 selected after oversized replacement computes restoreAssets without reading oversized live pane', async () => {
  const fsp = (await import('node:fs/promises')).default;
  const { syncBuiltinESMExports } = await import('node:module');
  const root = realpathSync(makeTempRoot('mixdog-vis-hydrate-no-oversize-read-'));
  const versionsDir = join(root, 'versions');
  const page = join(root, 'page.html');
  writeFileSync(page, '<h1>V1</h1>', 'utf8');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir, maxSnapshotBytes: 64 },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  const originalReadFile = fsp.readFile;
  const liveReads = [];
  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    const tabId = opened.tabs[0].id;
    writeFileSync(page, '<h1>V2</h1>', 'utf8');
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['page.html'], label: 'Page' },
    });
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });

    // Park with v1 selected, replace live page.html with oversized content, then hydrate while spying on readFile.
    await service.setShownSessions([]);
    await service.settled();
    writeFileSync(page, `<h1>${'Z'.repeat(512)}</h1>`, 'utf8');

    fsp.readFile = function wrappedReadFile(path, ...rest) {
      if (String(path) === page) liveReads.push(String(path));
      return originalReadFile.call(this, path, ...rest);
    };
    syncBuiltinESMExports();

    await service.setShownSessions(['s1']);
    await service.settled();

    assert.deepEqual(liveReads, [], 'hydration never reads oversized live pane into memory');
    const snap = service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0];
    assert.equal(snap?.version, 1);
    assert.equal(snap?.liveUnkept, true);
    assert.equal(snap?.restoreAssets, undefined);
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>V1</h1>');
  } finally {
    fsp.readFile = originalReadFile;
    syncBuiltinESMExports();
    service.dispose();
  }
});
