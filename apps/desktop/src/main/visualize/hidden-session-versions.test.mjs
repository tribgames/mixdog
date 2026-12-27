import assert from 'node:assert/strict';
import { mkdirSync, readdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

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
