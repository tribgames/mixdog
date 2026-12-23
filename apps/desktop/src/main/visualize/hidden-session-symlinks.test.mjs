import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('hydration re-resolves original symlink targets and detects missing symlink even when old target remains', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-hydrate-symlink-'));
  const dirV1 = join(root, 'dir-v1');
  const dirV2 = join(root, 'dir-v2');
  mkdirSync(dirV1, { recursive: true });
  mkdirSync(dirV2, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const v2 = join(dirV2, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>v1</h1>', 'utf8');
  writeFileSync(v2, '<h1>v2</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

  const versionsDir = join(root, 'versions');
  const preparedPaths = [];
  const watchedPaths = [];
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      preparedPaths.push(target.path);
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    publish: () => {},
    watch(path) {
      watchedPaths.push(path);
      return () => {};
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
    reloadDebounceMs: 25,
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = opened.tabs[0].id;
    assert.equal(preparedPaths.at(-1), v1);

    // Park s1 and retarget symlink from dir-v1 -> dir-v2 while parked.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirV2, linkDir, linkType);
    preparedPaths.length = 0;
    watchedPaths.length = 0;

    // Hydrate: must re-resolve current/page.html to dir-v2/page.html and watch v2.
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(preparedPaths.at(-1), v2, 'hydration prepares the new symlink target dir-v2/page.html');
    assert.equal(watchedPaths.at(-1), v2, 'hydration watches the new symlink target dir-v2/page.html');

    // Park again and delete the symlink while dir-v2/page.html still exists on disk.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    preparedPaths.length = 0;

    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(preparedPaths.length, 0, 'deleted symlink is not prepared from stale resolved path');
    assert.equal(service.tabView('s1', tabId)?.missing, true, 'deleted symlink hydrates as missing');

    // Recreate symlink -> dir-v1; armed missing-file retry recovers automatically.
    symlinkSync(dirV1, linkDir, linkType);
    while (service.tabView('s1', tabId)?.missing) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.missing, undefined);
    assert.equal(preparedPaths.at(-1), v1, 'recreated symlink recovers to its new target');
  } finally {
    service.dispose();
  }
});

test('missing symlink tab after hydration drops stale target paths and refuses source and read commands', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-missing-symlink-read-'));
  const dirV1 = join(root, 'dir-v1');
  mkdirSync(dirV1, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>old-secret-v1</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    inspect: async () => [{ pane: 'page.html', result: { ok: true } }],
    act: async () => [{ step: 'click', ok: true }],
    onScreen: async () => 'visible',
    delay: async () => {},
    reloadDebounceMs: 60_000,
  });

  try {
    await service.setShownSessions(['s1']);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = opened.tabs[0].id;
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>old-secret-v1</h1>');

    // Park s1 and delete the symlink while dir-v1/page.html still exists on disk.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);

    await service.setShownSessions(['s1']);
    await service.settled();

    assert.equal(service.tabView('s1', tabId)?.missing, true);
    const hostPane = service.hostSnapshot().find((entry) => entry.sessionId === 's1')?.tabs[0]?.panes[0];
    assert.equal(hostPane?.path, '', 'missing hydrated tab retains no stale canonical path');

    await assert.rejects(service.paneText('s1', tabId, 0), /missing/);
    await assert.rejects(
      service.execute({ action: 'check', sessionId: 's1', cwd: root, input: { tab: tabId } }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'inspect', sessionId: 's1', cwd: root, input: { tab: tabId } }),
      /missing/
    );
    await assert.rejects(
      service.execute({
        action: 'act',
        sessionId: 's1',
        cwd: root,
        input: { tab: tabId, steps: [{ do: 'click', selector: 'h1' }] },
      }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'capture', sessionId: 's1', cwd: root, input: { tab: tabId, output: 'out.png' } }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'annotate', sessionId: 's1', cwd: root, input: { tab: tabId, clear: true } }),
      /missing/
    );
  } finally {
    service.dispose();
  }
});

test('retargeted symlink recomputes hydrated tab key so reopening updates existing tab and version history', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-key-'));
  const dirV1 = join(root, 'dir-v1');
  const dirV2 = join(root, 'dir-v2');
  mkdirSync(dirV1, { recursive: true });
  mkdirSync(dirV2, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const v2 = join(dirV2, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>v1</h1>', 'utf8');
  writeFileSync(v2, '<h1>v2</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = first.tabs[0].id;
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 1);

    // Park s1, retarget symlink from dir-v1 -> dir-v2, and hydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirV2, linkDir, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    // Reopening the retargeted path must reuse the hydrated tab and append to its version history.
    const reopened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    assert.equal(reopened.tabs[0].id, tabId, 'reopening retargeted symlink reuses hydrated tab instead of duplicating');
    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snap?.tabs.length, 1, 'no duplicate tab created for retargeted symlink');
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 2, 'version history preserved across retargeted open');
  } finally {
    service.dispose();
  }
});

test('compare mode with missing live symlink refuses capture, annotate, inspect, check, and live paneText', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-compare-missing-'));
  const dirV1 = join(root, 'dir-v1');
  mkdirSync(dirV1, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>v1</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

  const versionsDir = join(root, 'versions');
  let leaseSeq = 0;
  let annotateCalls = 0;
  let captureCalls = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: () => {},
    watch: () => () => {},
    annotate: async () => {
      annotateCalls += 1;
      return [];
    },
    capture: async () => {
      captureCalls += 1;
      return Buffer.from('PNG');
    },
    inspect: async () => [{ pane: 'page.html', result: { ok: true } }],
    onScreen: async () => 'visible',
    delay: async () => {},
    reloadDebounceMs: 60_000,
  });

  try {
    await service.setShownSessions(['s1']);
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = first.tabs[0].id;
    writeFileSync(v1, '<h1>v2</h1>', 'utf8');
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['current/page.html'] } });
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });
    await service.settled();

    // Park while comparing v1 beside live, delete symlink, and rehydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    await service.setShownSessions(['s1']);
    await service.settled();

    const restored = service.tabView('s1', tabId);
    assert.equal(restored?.version, 1);
    assert.equal(restored?.compare, true);

    await assert.rejects(
      service.execute({ action: 'annotate', sessionId: 's1', cwd: root, input: { tab: tabId, clear: true } }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'capture', sessionId: 's1', cwd: root, input: { tab: tabId, output: 'out.png' } }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'inspect', sessionId: 's1', cwd: root, input: { tab: tabId } }),
      /missing/
    );
    await assert.rejects(
      service.execute({ action: 'check', sessionId: 's1', cwd: root, input: { tab: tabId } }),
      /missing/
    );
    assert.equal(annotateCalls, 0, 'annotate backend is never invoked when compare includes missing live pane');
    assert.equal(captureCalls, 0, 'capture backend is never invoked when compare includes missing live pane');

    // Kept version pane (index 0) remains readable, while missing live pane (index 1) is refused.
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>v1</h1>');
    await assert.rejects(service.paneText('s1', tabId, 1), /missing/);
  } finally {
    service.dispose();
  }
});

test('missing symlink restored to a new destination via retry rekeys tab and history for subsequent reopen', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retry-retarget-'));
  const dirV1 = join(root, 'dir-v1');
  const dirV2 = join(root, 'dir-v2');
  mkdirSync(dirV1, { recursive: true });
  mkdirSync(dirV2, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const v2 = join(dirV2, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>v1</h1>', 'utf8');
  writeFileSync(v2, '<h1>v2</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    reloadDebounceMs: 25,
  });

  try {
    await service.setShownSessions(['s1']);
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = first.tabs[0].id;
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 1);

    // Park, delete symlink, and hydrate as missing.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.missing, true);

    // Restore symlink pointing to a new destination (dir-v2) and wait for missing-file retry recovery.
    symlinkSync(dirV2, linkDir, linkType);
    while (service.tabView('s1', tabId)?.missing) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.missing, undefined);
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 2, 'retry recovery recorded v2 on recovered tab');

    const historyAfterRetry = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(historyAfterRetry.length, 1, 'history keeps one entry after retry retarget');
    assert.equal(historyAfterRetry[0].open, true, 'history entry stays open after retry retarget');

    // Reopening the new canonical path or symlink must reuse the recovered tab and continue its version history.
    writeFileSync(v2, '<h1>v3</h1>', 'utf8');
    const reopened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-v2/page.html'] },
    });
    assert.equal(reopened.tabs[0].id, tabId, 'reopening recovered destination reuses existing tab');
    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snap?.tabs.length, 1);
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 3);
    assert.equal(snap?.history?.length, 1, 'reopen after retry retarget creates no duplicate history entry');
    assert.equal(snap?.history?.[0]?.open, true);
  } finally {
    service.dispose();
  }
});

test('symlink retargeting onto another open file keeps distinct tab identities, version histories, and synced All visuals', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-collision-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const fileB = join(dirB, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>A1</h1>', 'utf8');
  writeFileSync(fileB, '<h1>B1</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const openB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'] },
    });
    const tabB = openB.tabs[0].id;
    const openLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabLink = openLink.tabs[0].id;
    assert.notEqual(tabB, tabLink);

    // Park both tabs, retarget symlink from dir-a -> dir-b, then hydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    const afterHydrate = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterHydrate?.tabs.length, 2);
    assert.equal(afterHydrate?.history?.length, 2, 'All visuals keeps both distinct entries after retarget collision');
    assert.ok(
      afterHydrate?.history?.every((item) => item.open),
      'both open tabs stay marked open in All visuals after retarget collision'
    );

    // Reopening the symlink must continue Tab 2's version history (A1 -> B1) without clobbering Tab 1.
    const reopenLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    assert.equal(reopenLink.tabs[0].id, tabLink, 'reopening retargeted symlink updates Tab 2, not Tab 1');
    assert.equal(service.tabView('s1', tabLink)?.versions?.length, 2, 'Tab 2 continues its version history');
    assert.equal(service.tabView('s1', tabB)?.versions?.length, 1, 'Tab 1 is untouched by symlink reopen');

    // Reopening dir-b/page.html updates Tab 1 without clobbering Tab 2.
    writeFileSync(fileB, '<h1>B2</h1>', 'utf8');
    const reopenB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'] },
    });
    assert.equal(reopenB.tabs[0].id, tabB, 'reopening File B updates Tab 1');
    assert.equal(service.tabView('s1', tabB)?.versions?.length, 2, 'Tab 1 continues its own version history');
    assert.equal(service.tabView('s1', tabLink)?.versions?.length, 2, 'Tab 2 is untouched by File B reopen');

    const finalSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(finalSnap?.tabs.length, 2);
    assert.equal(finalSnap?.history?.length, 2, 'All visuals has zero duplicate history entries after both reopens');
    assert.ok(
      finalSnap?.history?.every((item) => item.open),
      'All visuals keeps both tabs marked open'
    );
  } finally {
    service.dispose();
  }
});

test('All visuals history stays synced and open with no duplicates across symlink retarget hydration and reopen', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-history-'));
  const dirV1 = join(root, 'dir-v1');
  const dirV2 = join(root, 'dir-v2');
  mkdirSync(dirV1, { recursive: true });
  mkdirSync(dirV2, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const v2 = join(dirV2, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>v1</h1>', 'utf8');
  writeFileSync(v2, '<h1>v2</h1>', 'utf8');
  try {
    symlinkSync(dirV1, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
      input: { targets: ['current/page.html'] },
    });
    const tabId = opened.tabs[0].id;

    // Park, retarget symlink -> dir-v2, and hydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirV2, linkDir, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    const hydratedHistory = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(hydratedHistory.length, 1, 'hydration migrates history entry in place');
    assert.equal(hydratedHistory[0].open, true, 'still-open retargeted tab stays marked open in All visuals');

    // Reopen the retargeted path: All visuals must still have 1 open entry with 2 versions.
    const reopened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    assert.equal(reopened.tabs[0].id, tabId);
    const afterReopenHistory = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(afterReopenHistory.length, 1, 'reopening retargeted symlink adds no duplicate history entry');
    assert.equal(afterReopenHistory[0].open, true);
    assert.equal(afterReopenHistory[0].versions, 2);
  } finally {
    service.dispose();
  }
});

test('reopening retargeted symlink after closing File B preserves File B in All visuals history', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-closed-history-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const fileB = join(dirB, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>A</h1>', 'utf8');
  writeFileSync(fileB, '<h1>B</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const openB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const tabB = openB.tabs[0].id;
    const openLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const tabLink = openLink.tabs[0].id;

    // Park both tabs, retarget symlink -> dir-b, hydrate, then close File B.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    await service.command({ action: 'close', sessionId: 's1', tabId: tabB });
    const historyAfterClose = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(historyAfterClose.length, 2);
    assert.equal(historyAfterClose.find((item) => item.label === 'File B')?.open, false);
    assert.equal(historyAfterClose.find((item) => item.label === 'Symlink')?.open, true);

    // Reopen the retargeted symlink: must NOT migrate onto File B's closed history key or erase File B.
    const reopenedLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    assert.equal(reopenedLink.tabs[0].id, tabLink);

    const historyAfterReopen = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(historyAfterReopen.length, 2, 'File B stays in All visuals alongside the retargeted symlink');
    assert.equal(historyAfterReopen.find((item) => item.label === 'File B')?.open, false);
    assert.equal(historyAfterReopen.find((item) => item.label === 'Symlink')?.open, true);
  } finally {
    service.dispose();
  }
});

test('opening old destination A does not take over a missing symlink tab before retry recovers it to B', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-missing-takeover-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const fileB = join(dirB, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>A</h1>', 'utf8');
  writeFileSync(fileB, '<h1>B</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    reloadDebounceMs: 25,
  });

  try {
    await service.setShownSessions(['s1']);
    const openedLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Link' },
    });
    const linkTabId = openedLink.tabs[0].id;

    // Park, remove symlink while dir-a/page.html still exists, and hydrate as missing.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(service.tabView('s1', linkTabId)?.missing, true);

    // Open old destination dir-a/page.html before retry: must create its own tab without taking over linkTabId.
    const openedA = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-a/page.html'], label: 'Dest A' },
    });
    const tabAId = openedA.tabs[0].id;
    assert.notEqual(
      tabAId,
      linkTabId,
      'opening old destination A creates a separate tab instead of hijacking missing link'
    );
    assert.equal(service.tabView('s1', linkTabId)?.missing, true, 'missing link tab stays intact');
    assert.equal((await service.paneText('s1', tabAId, 0)).text, '<h1>A</h1>');
    await assert.rejects(service.paneText('s1', linkTabId, 0), /missing/);

    // Recreate symlink -> dir-b; retry recovers linkTabId with its version history (A -> B).
    symlinkSync(dirB, linkDir, linkType);
    while (service.tabView('s1', linkTabId)?.missing) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    await service.settled();

    assert.equal(service.tabView('s1', linkTabId)?.missing, undefined);
    assert.equal((await service.paneText('s1', linkTabId, 0)).text, '<h1>B</h1>');
    assert.equal(
      service.tabView('s1', linkTabId)?.versions?.length,
      2,
      'link tab kept its version history across recovery'
    );
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs.length, 2);
  } finally {
    service.dispose();
  }
});

test('held compare-mode paneText refuses missing live pane after lease refresh detects deleted symlink', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-compare-missing-'));
  const dirA = join(root, 'dir-a');
  mkdirSync(dirA, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>v1</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    reloadDebounceMs: 60_000,
  });

  try {
    await service.setShownSessions(['s1']);
    const first = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    const tabId = first.tabs[0].id;
    writeFileSync(fileA, '<h1>v2-live</h1>', 'utf8');
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['current/page.html'] } });
    await service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: true });

    const compareView = service.tabView('s1', tabId);
    const liveUrl = compareView?.panes[1]?.url;
    assert.ok(liveUrl, 'compare mode live pane has a lease URL');

    // Start a turn hold, delete the symlink while dir-a/page.html still exists, and expire the live lease.
    await service.setTurnActive('s1', true);
    unlinkSync(linkDir);
    service.reportNavigation(liveUrl, 404);
    await service.settled();

    // Kept version pane (index 0) stays readable; missing live pane (index 1) must refuse instead of reading old target.
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>v1</h1>');
    await assert.rejects(service.paneText('s1', tabId, 1), /missing/);
  } finally {
    service.dispose();
  }
});

test('reopening a closed retargeted symlink after closing File B preserves File B history with zero duplicates', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-both-closed-reopen-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const fileB = join(dirB, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>A</h1>', 'utf8');
  writeFileSync(fileB, '<h1>B</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const openB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const tabB = openB.tabs[0].id;
    const openLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const tabLink = openLink.tabs[0].id;

    // Park both tabs, retarget symlink -> dir-b, hydrate, then close BOTH File B and Symlink.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);
    await service.setShownSessions(['s1']);
    await service.settled();

    await service.command({ action: 'close', sessionId: 's1', tabId: tabB });
    await service.command({ action: 'close', sessionId: 's1', tabId: tabLink });

    const bothClosed = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(bothClosed?.tabs.length, 0);
    assert.equal(bothClosed?.history?.length, 2);
    const linkEntry = bothClosed?.history?.find((item) => item.label === 'Symlink');
    assert.ok(linkEntry && linkEntry.open === false);
    assert.equal(bothClosed?.history?.find((item) => item.label === 'File B')?.open, false);

    // Reopen the closed symlink from All visuals: File B stays closed in history and Symlink flips open with no duplicate.
    await service.command({ action: 'history', sessionId: 's1', entry: linkEntry.id });

    const afterReopen = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterReopen?.tabs.length, 1);
    assert.equal(afterReopen?.history?.length, 2, 'zero duplicate history entries after reopening closed symlink');
    assert.equal(
      afterReopen?.history?.find((item) => item.label === 'File B')?.open,
      false,
      'File B remains preserved in All visuals'
    );
    assert.equal(
      afterReopen?.history?.find((item) => item.label === 'Symlink')?.open,
      true,
      'reopened Symlink history entry flips back to open'
    );
  } finally {
    service.dispose();
  }
});

test('reopening closed retargeted symlink via All visuals while File B stays open preserves File B tab', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-closed-link-open-b-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const openB = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const tabB = openB.tabs[0].id;
    const openLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const tabLink = openLink.tabs[0].id;

    // Close ONLY the symlink tab while File B remains open, then retarget symlink -> dir-b.
    await service.command({ action: 'close', sessionId: 's1', tabId: tabLink });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);

    const beforeReopen = service.snapshot().find((entry) => entry.sessionId === 's1');
    const linkEntry = beforeReopen?.history?.find((item) => item.label === 'Symlink');
    assert.ok(linkEntry && linkEntry.open === false);

    // Reopen Symlink from All visuals: must NOT overwrite File B's open tab.
    await service.command({ action: 'history', sessionId: 's1', entry: linkEntry.id });

    const afterReopen = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterReopen?.tabs.length, 2, 'reopened symlink gets its own tab alongside File B');
    const liveB = afterReopen?.tabs.find((tab) => tab.id === tabB);
    const liveLink = afterReopen?.tabs.find((tab) => tab.id !== tabB);
    assert.equal(liveB?.label, 'File B', 'File B tab and label are preserved untouched');
    assert.equal(liveLink?.label, 'Symlink', 'reopened symlink opens cleanly with its own tab and label');
    assert.equal(afterReopen?.history?.length, 2, 'zero duplicate history entries');
    assert.ok(
      afterReopen?.history?.every((item) => item.open),
      'both File B and Symlink are marked open'
    );
  } finally {
    service.dispose();
  }
});

test('canonical fallback reuses a live symlink tab with a collision-safe key after file B closes', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-canonical-collision-key-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkS = join(root, 'link-s');
  const linkAlias = join(root, 'link-alias');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
    symlinkSync(dirB, linkAlias, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const bOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const sOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });
    const bId = bOpen.tabs[0].id;
    const sId = sOpen.tabs[0].id;

    // Park, retarget S -> B, hydrate so S keeps a collision-safe requested-path key, then close B.
    await service.setShownSessions([]);
    unlinkSync(linkS);
    symlinkSync(dirB, linkS, linkType);
    await service.setShownSessions(['s1']);
    await service.command({ action: 'close', sessionId: 's1', tabId: bId });

    // Opening a brand-new alias to B must reuse live S instead of creating a duplicate tab for B.
    const aliasOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-alias/page.html'], label: 'Alias B' },
    });
    assert.equal(aliasOpen.tabs[0].id, sId, 'canonical fallback reuses live collision-safe symlink tab');
    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snap?.tabs.length, 1, 'no duplicate open tab created');
    assert.ok(
      snap?.history?.some((item) => item.label === 'File B' && item.open === false),
      'closed File B history entry survives'
    );
  } finally {
    service.dispose();
  }
});
