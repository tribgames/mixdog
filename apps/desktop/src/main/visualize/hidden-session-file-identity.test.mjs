import assert from 'node:assert/strict';
import { existsSync, mkdirSync, realpathSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { findClosedRequestedHistory, findFileTab, markFileTabMissing, targetIdentityKey } from './tab-state.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('hydrating a tab whose parent directory disappeared while parked recovers when directory and file return', async () => {
  const { watchFile } = await import('./host-file-watch.ts');
  const root = makeTempRoot('mixdog-vis-missing-dir-');
  const subDir = join(root, 'sub');
  mkdirSync(subDir, { recursive: true });
  const filePath = join(subDir, 'page.html');
  writeFileSync(filePath, '<h1>v1</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  let leaseSeq = 0;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      if (!existsSync(target.path)) {
        const error = new Error(`ENOENT: ${target.path}`);
        error.code = 'ENOENT';
        throw error;
      }
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    publish: () => {},
    watch: watchFile,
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
      input: { targets: ['sub/page.html'] },
    });
    const tabId = opened.tabs[0].id;

    // Park s1, then remove the entire parent directory while parked.
    await service.setShownSessions([]);
    await service.settled();
    rmSync(subDir, { recursive: true, force: true });

    // Hydrate while directory is absent: tab shows missing placeholder and arms retry recovery.
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.missing, true);
    assert.equal(service.tabView('s1', tabId)?.panes[0]?.url, '');

    // Recreate directory and file; the armed missing-file retry must recover the tab automatically.
    mkdirSync(subDir, { recursive: true });
    writeFileSync(filePath, '<h1>recovered</h1>', 'utf8');

    while (service.tabView('s1', tabId)?.missing) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    await service.settled();

    const recovered = service.tabView('s1', tabId);
    assert.equal(recovered?.missing, undefined, 'tab recovered from missing state once directory and file returned');
    assert.ok(recovered?.panes[0]?.url, 'recovered tab received a fresh lease URL');
  } finally {
    service.dispose();
  }
});

test('reopening a restored file before missing retry fires clears tab.missing so paneText succeeds', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-reopen-missing-'));
  const dirV1 = join(root, 'dir-v1');
  mkdirSync(dirV1, { recursive: true });
  const v1 = join(dirV1, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(v1, '<h1>restored-before-retry</h1>', 'utf8');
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

    // Park, remove symlink, and hydrate as missing with a long retry timer.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkDir);
    await service.setShownSessions(['s1']);
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.missing, true);
    await assert.rejects(service.paneText('s1', tabId, 0), /missing/);

    // Restore symlink and reopen before the 60s retry fires.
    symlinkSync(dirV1, linkDir, linkType);
    const reopened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'] },
    });
    assert.equal(reopened.tabs[0].id, tabId);
    assert.equal(service.tabView('s1', tabId)?.missing, undefined, 'reopen clears missing state');
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>restored-before-retry</h1>');
  } finally {
    service.dispose();
  }
});

test('older in-flight reload does not undo a newer missing-file decision from lease refresh', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-stale-reload-missing-'));
  const dirA = join(root, 'dir-a');
  mkdirSync(dirA, { recursive: true });
  const fileA = join(dirA, 'page.html');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  writeFileSync(fileA, '<h1>A</h1>', 'utf8');
  try {
    symlinkSync(dirA, linkDir, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

  const versionsDir = join(root, 'versions');
  const watchers = new Map();
  let leaseSeq = 0;
  let holdReloadPrepare = false;
  let reloadPrepareStarted;
  const reloadPrepareWaiting = new Promise((resolve) => (reloadPrepareStarted = resolve));
  let releaseReloadPrepare;

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      if (holdReloadPrepare) {
        holdReloadPrepare = false;
        reloadPrepareStarted();
        await new Promise((resolve) => (releaseReloadPrepare = resolve));
      }
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`;
    },
    publish: () => {},
    watch(path, onChange) {
      watchers.set(path, onChange);
      return () => watchers.delete(path);
    },
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
    reloadDebounceMs: 10,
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
    const oldUrl = service.tabView('s1', tabId)?.panes[0]?.url;
    assert.ok(oldUrl);

    // Trigger a watch reload and pause it after resolveTargetWithin, inside preparePane.
    holdReloadPrepare = true;
    const triggerWatch = [...watchers.values()][0];
    assert.ok(triggerWatch);
    triggerWatch();
    // The reload's timer keeps no process alive.
    const alive = setInterval(() => {}, 1000);
    await reloadPrepareWaiting;
    clearInterval(alive);

    // Delete the symlink while the older reload is suspended, then trigger a newer lease refresh (404).
    unlinkSync(linkDir);
    service.reportNavigation(oldUrl, 404);
    while (!service.tabView('s1', tabId)?.missing) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(service.tabView('s1', tabId)?.missing, true, 'newer lease refresh marked tab missing');

    // Release the older reload's preparePane: it must be rejected as superseded and must not undo missing state.
    releaseReloadPrepare();
    await service.settled();

    assert.equal(service.tabView('s1', tabId)?.missing, true, 'older reload never overwrites newer missing decision');
    await assert.rejects(service.paneText('s1', tabId, 0), /missing/);
  } finally {
    service.dispose();
  }
});

test('distinct canonical files A.html and a.html never collide in findFileTab or resolveFileTabKey', async () => {
  const { fileTargetsKey, findFileTab, resolveFileTabKey } = await import('./tab-state.ts');
  const cwd = process.platform === 'win32' ? 'C:\\case-sensitive-dir' : '/case-sensitive-dir';
  const targetUpper = {
    kind: 'html',
    target: 'A.html',
    path: join(cwd, 'A.html'),
    label: 'A.html',
    root: cwd,
  };
  const targetLower = {
    kind: 'html',
    target: 'a.html',
    path: join(cwd, 'a.html'),
    label: 'a.html',
    root: cwd,
  };
  const tabUpper = {
    id: 'v1',
    label: 'A.html',
    key: fileTargetsKey([targetUpper]),
    cwd,
    revision: 0,
    targets: [targetUpper],
    panes: [],
    unwatch: [],
    lifetime: new AbortController(),
    reloadTimer: null,
    problems: [],
    problemSeq: 0,
  };

  assert.equal(
    findFileTab([tabUpper], cwd, [targetLower]),
    undefined,
    'opening a.html with distinct canonical path does not match A.html tab'
  );
  const state = {
    tabs: [tabUpper],
    history: [
      {
        id: 'h1',
        key: tabUpper.key,
        label: 'A.html',
        remoteLabel: 'A.html',
        kind: 'html',
        targets: ['A.html'],
        at: 1,
        versions: 1,
      },
    ],
  };
  const lowerKey = resolveFileTabKey(state, cwd, [targetLower]);
  assert.equal(lowerKey, fileTargetsKey([targetLower]), 'a.html receives its own distinct canonical key');
  assert.notEqual(lowerKey, tabUpper.key);

  // When both requests resolve to the SAME canonical file (case-insensitive Windows FS), findFileTab still reuses it.
  if (process.platform === 'win32') {
    const sameCanonicalLower = { ...targetLower, path: targetUpper.path };
    assert.equal(
      findFileTab([tabUpper], cwd, [sameCanonicalLower]),
      tabUpper,
      'same canonical file under different casing on Windows still matches existing tab'
    );
  }
});

test('closing dir1/report.html then opening report.html from dir2 keeps both in All visuals history', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-same-rel-cwd-'));
  const dir1 = join(root, 'dir1');
  const dir2 = join(root, 'dir2');
  mkdirSync(dir1, { recursive: true });
  mkdirSync(dir2, { recursive: true });
  writeFileSync(join(dir1, 'report.html'), '<h1>Report 1</h1>', 'utf8');
  writeFileSync(join(dir2, 'report.html'), '<h1>Report 2</h1>', 'utf8');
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
    const open1 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: dir1,
      input: { targets: ['report.html'], label: 'Report 1' },
    });
    const tab1 = open1.tabs[0].id;
    await service.command({ action: 'close', sessionId: 's1', tabId: tab1 });

    // Open a different relative report.html from dir2: must NOT collide with closed dir1/report.html.
    const open2 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: dir2,
      input: { targets: ['report.html'], label: 'Report 2' },
    });
    const tab2 = open2.tabs[0].id;
    assert.equal((await service.paneText('s1', tab2, 0)).text, '<h1>Report 2</h1>');

    const history = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(history.length, 2, 'both dir1/report.html and dir2/report.html remain in All visuals');
    const entry1 = history.find((item) => item.label === 'Report 1');
    const entry2 = history.find((item) => item.label === 'Report 2');
    assert.equal(entry1?.open, false);
    assert.equal(entry2?.open, true);

    // Reopening Report 1 from All visuals uses its stored cwd (dir1), not the session's last cwd (dir2).
    await service.command({ action: 'history', sessionId: 's1', entry: entry1.id });
    const afterReopen = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterReopen?.tabs.length, 2);
    const reopenedTab1 = afterReopen?.tabs.find((tab) => tab.label === 'Report 1');
    assert.ok(reopenedTab1);
    assert.equal((await service.paneText('s1', reopenedTab1.id, 0)).text, '<h1>Report 1</h1>');
  } finally {
    service.dispose();
  }
});

test('missing A.html tab never captures distinct a.html in findFileTab', async () => {
  const { findFileTab, targetIdentityKey } = await import('./tab-state.ts');
  const cwd = process.platform === 'win32' ? 'C:\\case-sensitive-dir' : '/case-sensitive-dir';
  const missingUpper = {
    kind: 'html',
    target: 'A.html',
    path: '',
    label: 'A.html',
    root: cwd,
  };
  const liveLower = {
    kind: 'html',
    target: 'a.html',
    path: join(cwd, 'a.html'),
    label: 'a.html',
    root: cwd,
  };
  const tabMissingUpper = {
    id: 'v1',
    label: 'A.html',
    key: targetIdentityKey(cwd, [missingUpper]),
    cwd,
    revision: 0,
    targets: [missingUpper],
    panes: [],
    unwatch: [],
    lifetime: new AbortController(),
    reloadTimer: null,
    missing: true,
    problems: [],
    problemSeq: 0,
  };

  assert.equal(
    findFileTab([tabMissingUpper], cwd, [liveLower]),
    undefined,
    'missing A.html tab does not capture distinct a.html'
  );
  // Exact-case reopen of A.html still finds the missing A.html tab.
  const restoredUpper = { ...missingUpper, path: join(cwd, 'A.html') };
  assert.equal(
    findFileTab([tabMissingUpper], cwd, [restoredUpper]),
    tabMissingUpper,
    'exact-case reopen still recovers missing A.html tab'
  );
});

test('reopening closed symlink Current/page.html as current/page.html reuses history without colliding distinct case files', async () => {
  const { fileTargetsKey, findClosedRequestedHistory, resolveFileTabKey, targetIdentityKey } = await import(
    './tab-state.ts'
  );
  const cwd = process.platform === 'win32' ? 'C:\\repo' : '/repo';
  const fileBPath = join(cwd, 'dir-b', 'page.html');
  const upperLink = { kind: 'html', target: 'Current/page.html', path: fileBPath, label: 'page.html', root: cwd };
  const lowerLink = { kind: 'html', target: 'current/page.html', path: fileBPath, label: 'page.html', root: cwd };
  const fileBKey = fileTargetsKey([{ path: fileBPath }]);
  const upperLinkKey = targetIdentityKey(cwd, [upperLink]);

  const state = {
    tabs: [
      {
        id: 'v1',
        label: 'File B',
        key: fileBKey,
        cwd,
        revision: 0,
        targets: [{ kind: 'html', target: 'dir-b/page.html', path: fileBPath, label: 'page.html', root: cwd }],
        panes: [],
        unwatch: [],
        lifetime: new AbortController(),
        reloadTimer: null,
        problems: [],
        problemSeq: 0,
      },
    ],
    history: [
      {
        id: 'h-link',
        key: upperLinkKey,
        label: 'Symlink',
        remoteLabel: 'Symlink',
        kind: 'html',
        targets: ['Current/page.html'],
        cwd,
        canonicalKey: fileBKey,
        at: 2,
        versions: 1,
      },
      {
        id: 'h-b',
        key: fileBKey,
        label: 'File B',
        remoteLabel: 'File B',
        kind: 'html',
        targets: ['dir-b/page.html'],
        cwd,
        canonicalKey: fileBKey,
        at: 1,
        versions: 1,
      },
    ],
  };

  if (process.platform === 'win32') {
    const matched = findClosedRequestedHistory(state, cwd, [lowerLink], fileBKey);
    assert.equal(matched?.key, upperLinkKey, 'Windows case-folded closed symlink matches via canonicalKey');
    const resolvedKey = resolveFileTabKey(state, cwd, [lowerLink], { syncHistory: true });
    assert.equal(resolvedKey, targetIdentityKey(cwd, [lowerLink]));
    assert.equal(state.history.length, 2, 'migrated closed symlink history without duplicating');
    assert.equal(
      state.history.some((entry) => entry.key === fileBKey),
      true,
      'File B history stays intact'
    );
    assert.equal(
      state.history.some((entry) => entry.key === resolvedKey),
      true
    );
  }

  // Distinct canonical files A.html and a.html in closed history stay separate even on Windows.
  const upperFile = { kind: 'html', target: 'A.html', path: join(cwd, 'A.html'), label: 'A.html', root: cwd };
  const lowerFile = { kind: 'html', target: 'a.html', path: join(cwd, 'a.html'), label: 'a.html', root: cwd };
  const upperFileKey = fileTargetsKey([upperFile]);
  const lowerFileKey = fileTargetsKey([lowerFile]);
  const caseState = {
    tabs: [],
    history: [
      {
        id: 'h-upper',
        key: upperFileKey,
        label: 'A.html',
        remoteLabel: 'A.html',
        kind: 'html',
        targets: ['A.html'],
        cwd,
        canonicalKey: upperFileKey,
        at: 1,
        versions: 1,
      },
    ],
  };
  assert.equal(
    findClosedRequestedHistory(caseState, cwd, [lowerFile], lowerFileKey),
    undefined,
    'distinct canonical a.html does not match closed A.html history'
  );
  assert.equal(resolveFileTabKey(caseState, cwd, [lowerFile], { syncHistory: true }), lowerFileKey);
  assert.equal(caseState.history[0].key, upperFileKey, 'closed A.html history is untouched');
});

test('exact closed history owner beats a Windows case-folded open tab or newer folded closed entry', () => {
  const cwd = process.platform === 'win32' ? 'C:\\project' : '/project';
  const canonicalB = join(cwd, 'dir-b', 'page.html');
  const makeTarget = (rel) => ({
    kind: 'html',
    target: rel,
    path: canonicalB,
    root: cwd,
    label: 'page.html',
  });
  const upperFiles = [makeTarget('Link/page.html')];
  const lowerFiles = [makeTarget('link/page.html')];
  const upperTab = {
    id: 'v1',
    label: 'Upper',
    key: canonicalB,
    cwd,
    revision: 1,
    targets: upperFiles,
    panes: [],
    unwatch: [],
    lifetime: new AbortController(),
    reloadTimer: null,
    problems: [],
    problemSeq: 0,
  };
  const lowerClosedKey = targetIdentityKey(cwd, lowerFiles);
  const upperClosedEntry = {
    id: 'upper-id',
    key: canonicalB,
    canonicalKey: canonicalB,
    label: 'Upper',
    remoteLabel: 'Upper',
    kind: 'html',
    targets: ['Link/page.html'],
    cwd,
    at: 2,
    versions: 1,
  };
  const lowerClosedEntry = {
    id: 'lower-id',
    key: lowerClosedKey,
    canonicalKey: canonicalB,
    label: 'Lower',
    remoteLabel: 'Lower',
    kind: 'html',
    targets: ['link/page.html'],
    cwd,
    at: 1,
    versions: 1,
  };

  // Open Link/page.html must not swallow a reopen of closed exact owner link/page.html.
  const matchedOpen = findFileTab([upperTab], cwd, lowerFiles, canonicalB, [upperClosedEntry, lowerClosedEntry]);
  assert.equal(matchedOpen, undefined, 'exact closed history owner blocks folded open-tab match');
  const matchedClosedWhileUpperOpen = findClosedRequestedHistory(
    { tabs: [upperTab], history: [upperClosedEntry, lowerClosedEntry] },
    cwd,
    lowerFiles,
    canonicalB
  );
  assert.equal(matchedClosedWhileUpperOpen?.key, lowerClosedKey);

  // When both are closed and newer Link/page.html appears first in history, exact link/page.html still wins.
  const matchedClosedBothClosed = findClosedRequestedHistory(
    { tabs: [], history: [upperClosedEntry, lowerClosedEntry] },
    cwd,
    lowerFiles,
    canonicalB
  );
  assert.equal(matchedClosedBothClosed?.key, lowerClosedKey, 'older exact closed entry beats newer folded entry');
});

test('case-only reopen recovers a missing tab on Windows without duplicating (including across park/hydrate)', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-missing-case-'));
  const upperPath = join(root, 'A.html');
  writeFileSync(upperPath, '<h1>A</h1>', 'utf8');

  // Unit check: markFileTabMissing preserves lastCanonicalKey and findFileTab matches case-only reopen on win32.
  const tab = {
    id: 'v1',
    label: 'A.html',
    key: upperPath,
    cwd: root,
    revision: 1,
    targets: [{ kind: 'html', target: 'A.html', path: upperPath, root, label: 'A.html' }],
    panes: [],
    unwatch: [],
    lifetime: new AbortController(),
    reloadTimer: null,
    problems: [],
    problemSeq: 0,
  };
  const sessionState = { tabs: [tab], active: 'v1', counter: 1, history: [] };
  markFileTabMissing(sessionState, tab);
  assert.equal(tab.missing, true);
  assert.equal(tab.targets[0].path, '');
  assert.equal(tab.lastCanonicalKey, upperPath);
  if (process.platform === 'win32') {
    const recovered = findFileTab(
      sessionState.tabs,
      root,
      [{ kind: 'html', target: 'a.html', path: upperPath, root, label: 'a.html' }],
      upperPath,
      sessionState.history
    );
    assert.equal(recovered?.id, 'v1', 'folded lookup matches recovering missing tab via lastCanonicalKey');
  }

  // End-to-end check on case-insensitive Windows filesystem (including park while missing -> hydrate -> case-only reopen).
  if (process.platform === 'win32' && existsSync(join(root, 'a.html'))) {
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
        input: { targets: ['A.html'] },
      });
      const tabId = opened.tabs[0].id;

      // Park while A.html exists, remove A.html while parked, hydrate (marking it missing with preserved lastCanonicalKey).
      await service.setShownSessions([]);
      unlinkSync(upperPath);
      await service.setShownSessions(['s1']);
      const snapMissing = service.snapshot().find((entry) => entry.sessionId === 's1');
      assert.equal(snapMissing?.tabs.length, 1);
      assert.equal(snapMissing?.tabs[0].missing, true);

      // Restore A.html before retry fires and reopen using lowercase 'a.html'.
      writeFileSync(upperPath, '<h1>A restored</h1>', 'utf8');
      const reopened = await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: root,
        input: { targets: ['a.html'] },
      });
      assert.equal(reopened.tabs[0].id, tabId, 'reuses the recovering missing tab instead of duplicating');
      const snapRecovered = service.snapshot().find((entry) => entry.sessionId === 's1');
      assert.equal(snapRecovered?.tabs.length, 1);
      assert.equal(snapRecovered?.tabs[0].missing, undefined);
      assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>A restored</h1>');
    } finally {
      service.dispose();
    }
  }
});

test('missing tab recovery matches case-changed restored filename on Windows without duplicating', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-missing-case-recreate-'));
  const upperPath = join(root, 'A.html');
  const lowerPath = join(root, 'a.html');

  // Unit check: missing tab whose lastCanonicalKey ended in A.html matches restored canonical path ending in a.html.
  const tab = {
    id: 'v1',
    label: 'A.html',
    key: upperPath,
    cwd: root,
    revision: 1,
    targets: [{ kind: 'html', target: 'A.html', path: upperPath, root, label: 'A.html' }],
    panes: [],
    unwatch: [],
    lifetime: new AbortController(),
    reloadTimer: null,
    problems: [],
    problemSeq: 0,
  };
  const sessionState = { tabs: [tab], active: 'v1', counter: 1, history: [] };
  markFileTabMissing(sessionState, tab);
  assert.equal(tab.lastCanonicalKey, upperPath);
  if (process.platform === 'win32') {
    const recovered = findFileTab(
      sessionState.tabs,
      root,
      [{ kind: 'html', target: 'a.html', path: lowerPath, root, label: 'a.html' }],
      lowerPath,
      sessionState.history
    );
    assert.equal(recovered?.id, 'v1', 'folded missing-tab recovery compares lastCanonicalKey case-insensitively');
  }

  // End-to-end on case-insensitive Windows filesystem: delete A.html, recreate as lowercase a.html, reopen a.html.
  writeFileSync(upperPath, '<h1>Upper</h1>', 'utf8');
  if (process.platform === 'win32' && existsSync(lowerPath)) {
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
        input: { targets: ['A.html'] },
      });
      const tabId = opened.tabs[0].id;

      await service.setShownSessions([]);
      unlinkSync(upperPath);
      await service.setShownSessions(['s1']);
      assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs[0]?.missing, true);

      // Recreate with lowercase filename on disk so realpath resolves to .../a.html instead of .../A.html.
      writeFileSync(lowerPath, '<h1>Lower restored</h1>', 'utf8');
      const reopened = await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: root,
        input: { targets: ['a.html'] },
      });
      assert.equal(reopened.tabs[0].id, tabId, 'reuses recovering missing tab when restored filename changes case');
      const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
      assert.equal(snap?.tabs.length, 1);
      assert.equal(snap?.tabs[0]?.missing, undefined);
      assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>Lower restored</h1>');
    } finally {
      service.dispose();
    }
  }
});
