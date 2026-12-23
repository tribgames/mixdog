import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('held turn user reopen of symlink closed and retargeted during turn selects pre-turn picture', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-retarget-reopen-'));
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
    const openLink = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const linkTabId = openLink.tabs[0].id;
    const openOther = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'Other' },
    });
    const otherTabId = openOther.tabs[0].id;
    assert.equal(service.snapshot()[0].active, otherTabId);

    // Start a turn hold, then during the turn close the symlink tab and retarget current -> dir-b.
    await service.setTurnActive('s1', true);
    await service.execute({ action: 'close', sessionId: 's1', cwd: root, input: { tab: linkTabId } });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);

    // User clicks reopen on the symlink card during the turn: must select pre-turn picture linkTabId, not open a new tab.
    events.length = 0;
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: linkTabId,
      targets: ['current/page.html'],
      label: 'Symlink',
    });

    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.equal(
      snapDuringHold?.active,
      linkTabId,
      'user reopen selected pre-turn picture instead of opening a new tab'
    );
    assert.equal(snapDuringHold?.tabs.length, 2, 'no extra tab added to held shown state');
    assert.equal(events.at(-1)?.tab, linkTabId);

    // After the turn ends, the closed symlink tab stays closed (only Other remains).
    await service.setTurnActive('s1', false);
    const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.deepEqual(
      snapAfterTurn?.tabs.map((tab) => tab.id),
      [otherTabId],
      'user reopen of pre-turn picture did not recreate a live tab'
    );
  } finally {
    service.dispose();
  }
});

test('verify open followed by visible open of closed retargeted symlink promotes cleanly with zero duplicate history', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-verify-promote-link-'));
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
    inspectOffscreen: async () => ({ result: { findingCount: 0 }, problems: [] }),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);
    // Case A: File B not in history; close symlink, retarget -> B, verify open, then visible open.
    const open1 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: open1.tabs[0].id });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);

    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], verify: true },
    });
    const historyAfterVerify = service.snapshot().find((entry) => entry.sessionId === 's1')?.history ?? [];
    assert.equal(historyAfterVerify.length, 1);
    assert.equal(historyAfterVerify[0].open, false, 'verify open leaves closed history untouched');

    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    const afterPromoteA = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterPromoteA?.tabs.length, 1);
    assert.equal(
      afterPromoteA?.history?.length,
      1,
      'promoting verify tab reconciles closed symlink history with zero duplicates'
    );
    assert.equal(afterPromoteA?.history?.[0]?.open, true);

    // Case B: File B is ALSO open; close symlink, retarget -> A then -> B, verify open, then visible open.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    // Reset in a fresh session s2 to test File B open alongside closed retargeted symlink -> verify -> visible.
    await service.setShownSessions(['s2']);
    unlinkSync(linkDir);
    symlinkSync(dirA, linkDir, linkType);
    const openB2 = await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
    const openLink2 = await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    await service.command({ action: 'close', sessionId: 's2', tabId: openLink2.tabs[0].id });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);

    await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: root,
      input: { targets: ['current/page.html'], verify: true },
    });
    const promotedB = await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: root,
      input: { targets: ['current/page.html'], label: 'Symlink' },
    });
    assert.notEqual(promotedB.tabs[0].id, openB2.tabs[0].id, 'promoted symlink does not collide with open File B');
    const afterPromoteB = service.snapshot().find((entry) => entry.sessionId === 's2');
    assert.equal(afterPromoteB?.tabs.length, 2);
    assert.equal(afterPromoteB?.history?.length, 2, 'zero duplicate history entries when File B is also open');
    assert.ok(afterPromoteB?.history?.every((item) => item.open));
  } finally {
    service.dispose();
  }
});

test('held card reopen selects the pre-turn tab by tabId even after the turn switches session cwd', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-held-card-cwd-'));
  const dir1 = join(root, 'dir1');
  const dir2 = join(root, 'dir2');
  mkdirSync(dir1, { recursive: true });
  mkdirSync(dir2, { recursive: true });
  writeFileSync(join(dir1, 'report.html'), '<h1>Dir 1</h1>', 'utf8');
  writeFileSync(join(dir1, 'other.html'), '<h1>Other</h1>', 'utf8');
  writeFileSync(join(dir2, 'report.html'), '<h1>Dir 2</h1>', 'utf8');

  const events = [];
  let leaseSeq = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: join(root, 'versions') },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.label}`,
    publish: (event) => events.push(structuredClone(event)),
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    inspectOffscreen: async () => ({ result: { findingCount: 0 }, problems: [] }),
    onScreen: async () => 'visible',
    delay: async () => {},
  });

  try {
    // Case A: pre-turn tab becomes a 'past' picture (closed by turn) and turn opens dir2/report.html.
    await service.setShownSessions(['s1']);
    const r1 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: dir1,
      input: { targets: ['report.html'], label: 'Dir 1 Report' },
    });
    const other = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: dir1,
      input: { targets: ['other.html'], label: 'Other' },
    });
    const r1Id = r1.tabs[0].id;
    const otherId = other.tabs[0].id;

    await service.setTurnActive('s1', true);
    await service.execute({ action: 'close', sessionId: 's1', cwd: dir1, input: { tab: r1Id } });
    const r2 = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: dir2,
      input: { targets: ['report.html'], label: 'Dir 2 Report' },
    });
    const r2Id = r2.tabs[0].id;
    events.length = 0;

    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: r1Id,
      targets: ['report.html'],
      label: 'Dir 1 Report',
    });

    const heldPastSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(heldPastSnap?.active, r1Id, 'selects pre-turn dir1/report.html picture instead of dir2/report.html');
    assert.deepEqual(
      heldPastSnap?.tabs.map((tab) => tab.id),
      [r1Id, otherId],
      'does not pull turn tab dir2/report.html into held view'
    );
    assert.equal(events.at(-1)?.tab, r1Id);

    await service.setTurnActive('s1', false);
    const afterPastTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.deepEqual(
      afterPastTurn?.tabs.map((tab) => tab.id),
      [otherId, r2Id]
    );

    // Case B: pre-turn tab stays 'live' while turn opens dir2/report.html (updating sessionCwds to dir2).
    await service.setShownSessions(['s2']);
    const liveR1 = await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: dir1,
      input: { targets: ['report.html'], label: 'Dir 1 Report' },
    });
    const liveOther = await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: dir1,
      input: { targets: ['other.html'], label: 'Other' },
    });
    const liveR1Id = liveR1.tabs[0].id;
    const liveOtherId = liveOther.tabs[0].id;

    await service.setTurnActive('s2', true);
    await service.execute({
      action: 'open',
      sessionId: 's2',
      cwd: dir2,
      input: { targets: ['report.html'], label: 'Dir 2 Report' },
    });

    await service.command({
      action: 'reopen',
      sessionId: 's2',
      tabId: liveR1Id,
      targets: ['report.html'],
      label: 'Dir 1 Report',
    });
    const heldLiveSnap = service.snapshot().find((entry) => entry.sessionId === 's2');
    assert.equal(heldLiveSnap?.active, liveR1Id, 'live card reopen resolves against pre-turn tab cwd');
    assert.deepEqual(
      heldLiveSnap?.tabs.map((tab) => tab.id),
      [liveR1Id, liveOtherId]
    );
    assert.equal((await service.paneText('s2', liveR1Id, 0)).text, '<h1>Dir 1</h1>');
  } finally {
    service.dispose();
  }
});

test('hidden verify tab during a hold does not defeat selecting the pre-turn picture on user reopen', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-verify-held-picture-'));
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
    const bTab = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-b/page.html'], label: 'File B' },
    });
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
    const bId = bTab.tabs[0].id;
    const linkId = linkTab.tabs[0].id;
    const otherId = otherTab.tabs[0].id;

    await service.setTurnActive('s1', true);
    await service.execute({ action: 'close', sessionId: 's1', cwd: root, input: { tab: linkId } });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);
    // Verify-open creates a hidden verify tab with a collision-safe target key distinct from linkId's pre-turn key.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['current/page.html'], verify: true },
    });

    // User reopen without tabId (e.g. turn preview or card) must still pick linkId's pre-turn picture, not promote verify.
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['current/page.html'],
      label: 'Symlink',
    });

    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.active, linkId, 'selects pre-turn symlink picture instead of promoting verify tab');
    assert.deepEqual(
      snapDuringHold?.tabs.map((tab) => tab.id),
      [bId, linkId, otherId],
      'verify tab is not added to held shown tabs'
    );

    await service.setTurnActive('s1', false);
    const snapAfterTurn = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.deepEqual(
      snapAfterTurn?.tabs.map((tab) => tab.id),
      [bId, otherId],
      'verify tab stayed verify-only and closed at turn end'
    );
  } finally {
    service.dispose();
  }
});

test('clicking a closed All visuals row promotes an invisible verify tab instead of selecting it hidden', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-history-promote-verify-'));
  writeFileSync(join(root, 'a.html'), '<h1>A</h1>', 'utf8');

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
      input: { targets: ['a.html'], label: 'Page A' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: opened.tabs[0].id });

    const entryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Page A')?.id;
    assert.ok(entryId);

    // Open the same file as an invisible verify tab.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['a.html'], verify: true },
    });
    const beforeClick = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(beforeClick?.tabs.length, 0, 'verify tab is hidden');
    assert.equal(beforeClick?.history?.[0]?.open, false);

    // Clicking the closed All visuals row must promote the verify tab into a visible active tab.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: entryId });
    const afterClick = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(afterClick?.tabs.length, 1, 'verify tab promoted to visible');
    assert.equal(afterClick?.active, afterClick?.tabs[0]?.id);
    assert.equal(afterClick?.history?.length, 1);
    assert.equal(afterClick?.history?.[0]?.open, true);
  } finally {
    service.dispose();
  }
});

test('hidden verify tab does not mask an exact closed symlink history entry when retargeted onto open file B', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-verify-masks-closed-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkDir = join(root, 'link-s');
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
    await service.command({ action: 'close', sessionId: 's1', tabId: sId });
    const sEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink S')?.id;
    assert.ok(sEntryId);

    // Hidden verify tab for A directly takes canonical key A without owning S's closed history entry.
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['dir-a/page.html'], verify: true },
    });
    unlinkSync(linkDir);
    symlinkSync(dirB, linkDir, linkType);

    // Clicking S's closed history row must open a distinct tab for S and leave visible File B untouched.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: sEntryId });
    const snap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snap?.tabs.length, 2, 'reopening S creates its own tab instead of reusing visible File B');
    const bTab = snap?.tabs.find((tab) => tab.id === bId);
    const sTab = snap?.tabs.find((tab) => tab.id !== bId);
    assert.equal(bTab?.label, 'File B', 'visible File B tab is preserved');
    assert.equal(sTab?.label, 'Symlink S');
    assert.equal(snap?.history?.length, 2, 'zero duplicate history rows');
    assert.deepEqual(snap?.history?.map((item) => [item.label, item.open]).sort(), [
      ['File B', true],
      ['Symlink S', true],
    ]);
  } finally {
    service.dispose();
  }
});

test('hydrating a parked held session preserves frozen history IDs even when a file goes missing while parked', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-parked-hold-missing-'));
  const pageA = join(root, 'a.html');
  writeFileSync(pageA, '<h1>A</h1>', 'utf8');
  writeFileSync(join(root, 'other.html'), '<h1>Other</h1>', 'utf8');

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
    const aOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['a.html'], label: 'Page A' },
    });
    const otherOpen = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['other.html'], label: 'Other' },
    });
    const aId = aOpen.tabs[0].id;
    const otherId = otherOpen.tabs[0].id;

    // Park the session and start a turn hold while parked.
    await service.setShownSessions([]);
    await service.settled();
    await service.setTurnActive('s1', true);
    const advertisedEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Page A')?.id;
    assert.ok(advertisedEntryId, 'parked held snapshot advertises pre-park history id');

    // Remove a.html while still parked, then click the advertised history row (which hydrates first).
    unlinkSync(pageA);
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: advertisedEntryId });

    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.equal(snapDuringHold?.active, aId, 'frozen history click selects pre-park tab without throwing');
    assert.deepEqual(
      snapDuringHold?.tabs.map((tab) => tab.id),
      [aId, otherId]
    );
    assert.ok(
      snapDuringHold?.history?.some((item) => item.id === advertisedEntryId),
      'frozen history id stays advertised until the hold ends'
    );
  } finally {
    service.dispose();
  }
});

test('hydrating a parked held session after symlink retarget updates held metadata so reopening A shows A not B', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-parked-hold-retarget-meta-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>B</h1>', 'utf8');
  const linkS = join(root, 'link-s');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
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
    const sId = sOpen.tabs[0].id;
    const frozenSEntryId = service
      .snapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.history?.find((item) => item.label === 'Symlink S')?.id;
    assert.ok(frozenSEntryId);

    // Park S -> A, retarget S -> B while parked, start a hold while parked, then hydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkS);
    symlinkSync(dirB, linkS, linkType);
    await service.setTurnActive('s1', true);
    await service.setShownSessions(['s1']);
    await service.settled();

    // Agent reopens S during the turn (making held S a 'past' picture displaying B).
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-s/page.html'], label: 'Symlink S' },
    });

    // User reopens direct path A: must open A cleanly and render A, never match held S displaying B!
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId: '',
      targets: ['dir-a/page.html'],
      label: 'File A',
    });
    const snapDuringHold = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(snapDuringHold?.held, true);
    assert.notEqual(snapDuringHold?.active, sId, 'reopening direct path A does not select held S displaying B');
    assert.equal(snapDuringHold?.tabs.length, 2);
    assert.equal((await service.paneText('s1', snapDuringHold.active, 0)).text, '<h1>A</h1>');

    // Clicking the frozen pre-park history entry for S still selects held S without throwing.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: frozenSEntryId });
    assert.equal(service.snapshot().find((entry) => entry.sessionId === 's1')?.active, sId);
  } finally {
    service.dispose();
  }
});

test('tab dropped for escaping recorded root during hydration is purged from held state so reopening its target opens live panes', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-hydrate-drop-hold-'));
  const projectDir = join(root, 'project');
  const dirA = join(projectDir, 'dir-a');
  const outsideDir = join(root, 'outside');
  const versionsDir = join(root, 'versions');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(outsideDir, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>Inside A</h1>', 'utf8');
  writeFileSync(join(outsideDir, 'page.html'), '<h1>Outside Secret</h1>', 'utf8');
  const linkS = join(projectDir, 'link-s');
  const linkType = process.platform === 'win32' ? 'junction' : 'dir';
  try {
    symlinkSync(dirA, linkS, linkType);
  } catch {
    t.skip('directory symlinks unavailable');
    return;
  }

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
    const openedA = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: projectDir,
      input: { targets: ['dir-a/page.html'], label: 'File A' },
    });
    await service.command({ action: 'close', sessionId: 's1', tabId: openedA.tabs[0].id });
    const historyAId = service.snapshot().find((entry) => entry.sessionId === 's1')?.history?.[0]?.id;
    assert.ok(historyAId);

    const openedS = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: projectDir,
      input: { targets: ['link-s/page.html'], label: 'Link S' },
    });
    const sTabId = openedS.tabs[0].id;

    // Park s1, retarget S outside projectDir, start a hold while parked, then hydrate.
    await service.setShownSessions([]);
    await service.settled();
    unlinkSync(linkS);
    symlinkSync(outsideDir, linkS, linkType);

    await service.setTurnActive('s1', true);
    await service.setShownSessions(['s1']);
    await service.settled();

    const heldSnap = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.equal(
      heldSnap?.tabs.some((tab) => tab.id === sTabId),
      false,
      'dropped tab S is purged from held state instead of remaining with blank URL'
    );
    assert.equal(heldSnap?.active, null);

    // Reopening A during the hold must open A cleanly with live panes instead of selecting dropped S.
    await service.command({ action: 'history', sessionId: 's1', tabId: '', entry: historyAId });
    const afterReopen = service.snapshot().find((entry) => entry.sessionId === 's1');
    assert.ok(afterReopen?.active);
    assert.notEqual(afterReopen.active, sTabId);
    const activeTab = afterReopen.tabs.find((tab) => tab.id === afterReopen.active);
    assert.ok(activeTab?.panes[0]?.url, 'reopened A has a live pane URL');
    assert.equal((await service.paneText('s1', afterReopen.active, 0)).text, '<h1>Inside A</h1>');
  } finally {
    service.dispose();
  }
});

test('reopening an open retargeted symlink during a hold refreshes onto the new target instead of serving stale panes', async (t) => {
  const root = realpathSync(makeTempRoot('mixdog-vis-retarget-open-hold-'));
  const dirA = join(root, 'dir-a');
  const dirB = join(root, 'dir-b');
  mkdirSync(dirA, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(join(dirA, 'page.html'), '<h1>File A</h1>', 'utf8');
  writeFileSync(join(dirB, 'page.html'), '<h1>File B</h1>', 'utf8');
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
    await service.setTurnActive('s1', true);

    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { targets: ['link-t/page.html'], label: 'Link T' },
    });
    const tabId = opened.tabs[0].id;

    // Preview the open turn symlink tab pointing to A.
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId,
      targets: ['link-t/page.html'],
      label: 'Link T',
    });
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>File A</h1>');

    // Retarget link-t -> dir-b WITHOUT closing the tab, then reopen it.
    unlinkSync(linkT);
    symlinkSync(dirB, linkT, linkType);
    await service.command({
      action: 'reopen',
      sessionId: 's1',
      tabId,
      targets: ['link-t/page.html'],
      label: 'Link T',
    });

    const hostTab = service
      .hostSnapshot()
      .find((entry) => entry.sessionId === 's1')
      ?.tabs.find((tab) => tab.id === tabId);
    assert.equal(hostTab?.panes[0]?.path, join(dirB, 'page.html'), 'host pane updated to dir-b/page.html');
    assert.equal((await service.paneText('s1', tabId, 0)).text, '<h1>File B</h1>');
  } finally {
    service.dispose();
  }
});
