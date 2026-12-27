import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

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
