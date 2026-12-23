import assert from 'node:assert/strict';
import { existsSync, mkdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { findVerifyRequestedTab } from './tab-state.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('held All visuals entry still selects the frozen pre-turn picture after live history rekeys mid-turn', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-history-rekey-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  writeFileSync(join(root, 'other.html'), '<h1>Other</h1>', 'utf8');
  const linkDir = join(root, 'current');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkDir, linkType);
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
    const linkTab = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const otherTab = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['other.html'], label: 'Other' },
    });
    const linkId = linkTab.tabs[0].id;
    const otherId = otherTab.tabs[0].id;
    const preTurnEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink')?.id;
    assert.ok(preTurnEntryId);

    await service.setTurnActive('s1', true);
    // Retarget symlink and reopen during the turn: live state.history rekeys the entry to a new id.
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });

    // Clicking the frozen pre-turn All visuals row must select the frozen pre-turn picture, not throw.
    await service.command({
      action: 'history',
      sessionId: 's1',
      tabId: '',
      entry: preTurnEntryId,
    });
    const heldSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(heldSnap?.active, linkId, 'frozen history entry selects pre-turn picture');
    assert.deepEqual(
      heldSnap?.tabs.map((tab) => tab.id),
      [linkId, otherId]
    );
  } finally {
    service.dispose();
  }
});

test('recycled live key during a hold does not hijack an unrelated pre-turn frozen picture', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-recycled-held-key-'));
  const dirA = join(root, 'dir-a');
  const dirC = join(root, 'dir-c');
  const dirD = join(root, 'dir-d');
  for (const [dir, html] of [
    [dirA, '<h1>A</h1>'],
    [dirC, '<h1>C</h1>'],
    [dirD, '<h1>D</h1>'],
  ]) {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'page.html'), html, 'utf8');
  }
  const linkS = join(root, 'link-s');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
    symlinkSync(dirC, linkT, linkType);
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
    const sOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    const sId = sOpen.tabs[0].id;
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });

    const preTurnHistory = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    const sEntryId = preTurnHistory.find((item) => item.label === 'Symlink S')?.id;
    const tEntryId = preTurnHistory.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(sEntryId && tEntryId);

    // Start a hold with S->A open and T->C closed.
    await service.setTurnActive('s1', true);
    // During the turn: S retargets to D (vacating live key A), then T retargets to A and opens (recycling live key A).
    unlinkSync(linkS);
    symlinkSync(dirD, linkS, linkType);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });
    unlinkSync(linkT);
    symlinkSync(dirA, linkT, linkType);
    const tTurnOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    const tTurnId = tTurnOpen.tabs[0].id;

    // Clicking T's frozen history row must show the turn's T tab (turnWork), NOT select pre-turn S!
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });
    const heldAfterT = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(heldAfterT?.active, tTurnId, 'clicking frozen T shows turn tab T instead of pre-turn S');
    assert.deepEqual(
      heldAfterT?.tabs.map((tab) => [tab.id, tab.turnWork]),
      [
        [sId, undefined],
        [tTurnId, true],
      ],
      'pre-turn S picture stays intact alongside turn-work T tab'
    );

    // Clicking S's frozen history row still selects pre-turn S.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: sEntryId });
    const heldAfterS = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(heldAfterS?.active, sId, 'clicking frozen S still selects pre-turn S picture');
  } finally {
    service.dispose();
  }
});

test('clicking frozen T during a hold does not select unrelated pre-turn picture S when both links retarget to D', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-unrelated-past-'));
  const dirA = join(root, 'dir-a');
  const dirC = join(root, 'dir-c');
  const dirD = join(root, 'dir-d');
  for (const [dir, html] of [
    [dirA, '<h1>A</h1>'],
    [dirC, '<h1>C</h1>'],
    [dirD, '<h1>D</h1>'],
  ]) {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'page.html'), html, 'utf8');
  }
  const linkS = join(root, 'link-s');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
    symlinkSync(dirC, linkT, linkType);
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
    const sOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    const sId = sOpen.tabs[0].id;
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });
    const tEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(tEntryId);

    // Hold starts with S -> A open and T -> C closed.
    await service.setTurnActive('s1', true);
    // Open C directly (replacing T's live history entry), retarget both S and T -> D, and reopen S.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-c/page.html'], label: 'File C' },
    });
    unlinkSync(linkS);
    unlinkSync(linkT);
    symlinkSync(dirD, linkS, linkType);
    symlinkSync(dirD, linkT, linkType);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });

    // Clicking frozen T must open T -> D cleanly rather than selecting S's pre-turn picture of A.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });
    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.notEqual(snapDuringHold?.active, sId, 'does not select unrelated pre-turn S picture');
    assert.equal(snapDuringHold?.tabs.length, 2, 'keeps pre-turn S picture alongside newly opened T -> D');
    const activeTab = snapDuringHold?.tabs.find((tab) => tab.id === snapDuringHold.active);
    assert.equal(activeTab?.label, 'Symlink T');
    assert.equal((await service.paneText('s1', activeTab.id, 0)).text, '<h1>D</h1>');
    assert.equal((await service.paneText('s1', sId, 0)).text, '<h1>A</h1>', 'pre-turn S picture remains A');
  } finally {
    service.dispose();
  }
});

test('held file history click does not short-circuit on recycled key from a newly joined direct tab', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-history-recycled-key-'));
  const dirC = join(root, 'dir-c');
  const dirD = join(root, 'dir-d');
  mkdirSync(dirC, { recursive: true });
  mkdirSync(dirD, { recursive: true });
  writeFileSync(join(dirC, 'page.html'), '<h1>C</h1>', 'utf8');
  writeFileSync(join(dirD, 'page.html'), '<h1>D</h1>', 'utf8');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirC, linkT, linkType);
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
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });
    const tEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(tEntryId);

    // Start a hold with T -> C closed.
    await service.setTurnActive('s1', true);
    // User reopens C directly from a chat card (joining hold.shown without turnWork, recycling key C).
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['dir-c/page.html'],
      label: 'File C',
    });
    const cId = service.snapshot().find((entry) => entry.sessionId === 's1')?.active;
    assert.ok(cId);

    // Retarget T -> D, then click frozen T in All visuals.
    unlinkSync(linkT);
    symlinkSync(dirD, linkT, linkType);
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });

    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snap?.held, true);
    assert.equal(snap?.tabs.length, 2, 'opens T -> D instead of short-circuiting to C');
    assert.notEqual(snap?.active, cId);
    const tTab = snap?.tabs.find((tab) => tab.id === snap.active);
    assert.equal(tTab?.label, 'Symlink T');
    assert.equal((await service.paneText('s1', tTab.id, 0)).text, '<h1>D</h1>');
    assert.equal((await service.paneText('s1', cId, 0)).text, '<h1>C</h1>');
  } finally {
    service.dispose();
  }
});

test('clicking closed T during a hold promotes its hidden verify tab instead of selecting turn-preview B', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-promote-verify-over-turn-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkT, linkType);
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
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });
    const tEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(tEntryId);

    // Start a hold with T -> A closed.
    await service.setTurnActive('s1', true);
    // Agent opens B, user views B's turn preview, then T is retargeted to B and verify-opened.
    const bOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const bId = bOpen.tabs[0].id;
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['dir-b/page.html'],
      label: 'File B',
    });
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.active, bId);

    unlinkSync(linkT);
    symlinkSync(dirB, linkT, linkType);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], verify: true },
    });

    // Clicking T's history row must promote T's hidden verify tab instead of selecting B's preview.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });
    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.notEqual(snapDuringHold?.active, bId, 'promotes T instead of selecting turn-preview B');
    assert.equal(snapDuringHold?.tabs.length, 2, 'promoted T appears alongside turn-preview B');
    const promotedT = snapDuringHold?.tabs.find((tab) => tab.id === snapDuringHold.active);
    assert.equal(promotedT?.label, 'Symlink T');
    assert.equal(promotedT?.turnWork, undefined);

    // After the turn ends, both B and promoted T remain open with zero duplicate history rows.
    await service.setTurnActive('s1', false);
    const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapAfterTurn?.tabs.length, 2);
    assert.equal(snapAfterTurn?.history?.length, 2);
    assert.ok(snapAfterTurn?.history?.every((item) => item.open));
  } finally {
    service.dispose();
  }
});

test('newly joined tab with recycled key does not mask frozen closed history row or select stale past picture', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-recycled-mask-past-'));
  const dirA = join(root, 'dir-a');
  const dirC = join(root, 'dir-c');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirC, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirC, 'page.html'), '<h1>C</h1>', 'utf8');
  const linkS = join(root, 'link-s');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
    symlinkSync(dirC, linkT, linkType);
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
    const sOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    const sId = sOpen.tabs[0].id;
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });
    const tEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(tEntryId);

    // Start a hold with S -> A open and T -> C closed.
    await service.setTurnActive('s1', true);
    // Reopen C directly from a card so C joins hold.shown without turnWork, recycling key C.
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['dir-c/page.html'],
      label: 'File C',
    });
    const cId = service.snapshot().find((entry) => entry.sessionId === 's1')?.active;
    assert.ok(cId);

    // Change S during the turn so its pre-turn picture of A in hold.shown is now 'past'.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S updated' },
    });

    // Retarget T -> A and click frozen T in All visuals.
    unlinkSync(linkT);
    symlinkSync(dirA, linkT, linkType);
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });

    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.notEqual(snapDuringHold?.active, sId, 'does not select stale past picture of S');
    assert.notEqual(snapDuringHold?.active, cId, 'does not select newly joined C tab');
    assert.equal(snapDuringHold?.tabs.length, 3, 'opens T -> A alongside S picture and joined C');
    const tTab = snapDuringHold?.tabs.find((tab) => tab.id === snapDuringHold.active);
    assert.equal(tTab?.label, 'Symlink T');
    assert.equal((await service.paneText('s1', tTab.id, 0)).text, '<h1>A</h1>');
  } finally {
    service.dispose();
  }
});

test('Windows case-folded verify tab is promoted on frozen history click without duplicating', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-folded-verify-promote-'));
  const upperPath = join(root, 'A.html');
  const lowerPath = join(root, 'a.html');
  const otherPath = join(root, 'other.html');
  writeFileSync(upperPath, '<h1>A</h1>', 'utf8');
  writeFileSync(otherPath, '<h1>Other</h1>', 'utf8');

  // Unit check: findVerifyRequestedTab matches folded verify tab only when canonical target also matches.
  if (process.platform === 'win32') {
    const verifyTab = {
      id: 'v2',
      label: 'a.html',
      key: upperPath,
      cwd: root,
      verify: true,
      revision: 1,
      targets: [{ kind: 'html', target: 'a.html', path: upperPath, root, label: 'a.html' }],
      panes: [],
      unwatch: [],
      lifetime: new AbortController(),
      reloadTimer: null,
      problems: [],
      problemSeq: 0,
    };
    assert.equal(
      findVerifyRequestedTab(
        [verifyTab],
        root,
        [{ kind: 'html', target: 'A.html', path: upperPath, root, label: 'A.html' }],
        upperPath
      )?.id,
      'v2',
      'matches folded verify tab with identical canonical target'
    );
    assert.equal(
      findVerifyRequestedTab(
        [verifyTab],
        root,
        [{ kind: 'html', target: 'A.html', path: otherPath, root, label: 'A.html' }],
        otherPath
      ),
      undefined,
      'does not match when canonical target differs (symlink retarget protection)'
    );
  }

  // End-to-end on case-insensitive Windows filesystem: close A.html, start hold, verify-open a.html, click frozen A.html.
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
        input: { targets: ['A.html'], label: 'Upper A' },
      });
      assert.equal(opened.tabs[0].id, 'v1');
      await service.command({ action: 'close', sessionId: 's1', tabId: 'v1' });
      const entryId = service
        .snapshot()
        .find((entry) => entry.sessionId === 's1')
        ?.history?.find((item) => item.label === 'Upper A')?.id;
      assert.ok(entryId);

      await service.setTurnActive('s1', true);
      // Verify-open lowercase a.html creates hidden verify tab v2.
      await service.execute({
        action: 'open',
        sessionId: 's1',
        cwd: root,
        input: { targets: ['a.html'], verify: true },
      });
      assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.tabs.length, 0);

      // Clicking frozen A.html must promote hidden verify tab v2 directly instead of creating v3.
      await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: entryId });
      const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
      assert.equal(snapDuringHold?.held, true);
      assert.equal(snapDuringHold?.tabs.length, 1);
      assert.equal(snapDuringHold?.active, 'v2', 'promoted hidden verify tab v2 directly without duplicating as v3');

      await service.setTurnActive('s1', false);
      const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
      assert.equal(snapAfterTurn?.tabs.length, 1);
      assert.equal(snapAfterTurn?.tabs[0]?.id, 'v2');
      assert.equal(snapAfterTurn?.history?.length, 1);
      assert.equal(snapAfterTurn?.history?.[0]?.open, true);
    } finally {
      service.dispose();
    }
  }
});

test('frozen closed history row T reopens T instead of selecting agent turn preview B after C recycles key', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-frozen-t-vs-turn-b-'));
  const dirB = join(root, 'dir-b');
  const dirC = join(root, 'dir-c');
  mkdirSync(dirB, { recursive: true });
  mkdirSync(dirC, { recursive: true });
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  writeFileSync(join(dirC, 'page.html'), '<h1>C</h1>', 'utf8');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirC, linkT, linkType);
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
    const tOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Symlink T' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: tOpen.tabs[0].id });
    const tEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink T')?.id;
    assert.ok(tEntryId);

    // Start a hold, reopen C directly (recycling key C), let agent open B, retarget T -> B, click frozen T.
    await service.setTurnActive('s1', true);
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['dir-c/page.html'],
      label: 'File C',
    });
    const bOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const bId = bOpen.tabs[0].id;
    unlinkSync(linkT);
    symlinkSync(dirB, linkT, linkType);

    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: tEntryId });
    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.notEqual(snapDuringHold?.active, bId, 'does not hijack agent turn tab B');
    const reopenedT = snapDuringHold?.tabs.find((tab) => tab.id === snapDuringHold.active);
    assert.equal(reopenedT?.label, 'Symlink T');
    assert.equal(reopenedT?.turnWork, undefined);
    assert.equal((await service.paneText('s1', reopenedT.id, 0)).text, '<h1>B</h1>');

    await service.setTurnActive('s1', false);
    const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapAfterTurn?.tabs.length, 3, 'C, B, and T are all open after turn ends');
    assert.deepEqual(
      snapAfterTurn?.history?.map((item) => [item.label, item.open]).sort(),
      [
        ['File B', true],
        ['File C', true],
        ['Symlink T', true],
      ],
      'all three distinct visuals survive in history'
    );
  } finally {
    service.dispose();
  }
});

test('exact hidden verify tab T -> B is promoted ahead of stale pre-turn canonical picture B', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-verify-before-preturn-canonical-'));
  const dirB = join(root, 'dir-b');
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirB, linkT, linkType);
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
    const bId = bOpen.tabs[0].id;
    assert.equal(bId, 'v1');

    // Start hold, close B during the turn (leaving v1 as a 'past' pre-turn picture), then verify-open T -> B (v2).
    await service.setTurnActive('s1', true);
    await service.execute({ action: 'close', sessionId: 's1', cwd: root, input: { tab: bId } });
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], verify: true },
    });

    // User reopens T: must promote hidden verify tab v2 instead of selecting stale pre-turn picture v1.
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['link-t/page.html'],
      label: 'Symlink T',
    });
    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.equal(snapDuringHold?.active, 'v2', 'promotes exact hidden verify tab v2 instead of selecting stale v1');
    assert.equal(snapDuringHold?.tabs.length, 2);

    // After the turn ends, promoted v2 remains visible (not wiped out by closeVerify).
    await service.setTurnActive('s1', false);
    const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.deepEqual(
      snapAfterTurn?.tabs.map((tab) => [tab.id, tab.label]),
      [['v2', 'Symlink T']]
    );
    assert.equal(snapAfterTurn?.history?.length, 2);
  } finally {
    service.dispose();
  }
});

test('retargeted closed symlink during hold does not select stale retained turn preview', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-turn-preview-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  const dirC = join(root, 'dir-c');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  mkdirSync(dirC, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>File A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>File B</h1>', 'utf8');
  writeFileSync(join(dirC, 'page.html'), '<h1>File C</h1>', 'utf8');
  const linkT = join(root, 'link-t');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkT, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

  let leaseSeq = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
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
    const openedT = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Link T' },
    });
    const tPreId = openedT.tabs[0].id;
    await service.command({ action: 'close', sessionId: 's1', tabId: tPreId });
    const frozenHistoryId = service.snapshot().find((entry) => entry.sessionId === 's1')?.history?.[0]?.id;
    assert.ok(frozenHistoryId);

    await service.setTurnActive('s1', true);

    // Retarget T -> B, agent opens T (v2) and C (v3), user views both turn previews, agent closes v2.
    unlinkSync(linkT);
    symlinkSync(dirB, linkT, linkType);
    const turnT = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Link T Turn B' },
    });
    const turnTId = turnT.tabs[0].id;
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: turnTId,
      targets: ['link-t/page.html'],
      label: 'Link T Turn B',
    });

    const turnC = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-c/page.html'], label: 'Direct C Turn' },
    });
    const turnCId = turnC.tabs[0].id;
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: turnCId,
      targets: ['dir-c/page.html'],
      label: 'Direct C Turn',
    });
    await service.execute({
      action: 'close',
      sessionId: 's1',
      cwd: root,
      input: { tab: turnTId },
    });

    // Retarget T -> C and click the frozen T history row.
    unlinkSync(linkT);
    symlinkSync(dirC, linkT, linkType);
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: frozenHistoryId });

    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(snap?.active);
    assert.notEqual(snap.active, turnTId, 'must not select stale retained turn preview of B');
    assert.notEqual(snap.active, turnCId, 'must not hijack unrelated turn preview of C');
    assert.equal((await service.paneText('s1', snap.active, 0)).text, '<h1>File C</h1>');
  } finally {
    service.dispose();
  }
});
