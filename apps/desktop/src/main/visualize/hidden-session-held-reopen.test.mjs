import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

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
