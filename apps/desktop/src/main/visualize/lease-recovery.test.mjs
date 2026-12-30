import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';

function makeHarness(overrides = {}) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-vis-lease-404-'));
  const htmlPath = join(root, 'index.html');
  writeFileSync(htmlPath, '<h1>hello</h1>', 'utf8');
  const versionsDir = join(root, 'versions');
  let leaseSeq = 0;
  let prepareCalls = 0;
  const revoked = [];
  const events = [];

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    versions: { directory: versionsDir },
    preparePane: async (target) => {
      prepareCalls += 1;
      return `http://127.0.0.1:4100/lease-${++leaseSeq}/${target.target}`;
    },
    prepareInlinePage: async () => `http://127.0.0.1:4100/inline-${++leaseSeq}/index.html`,
    revokeInlinePage: (url) => revoked.push(url),
    publish: (event) => events.push(event),
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    onScreen: async () => 'visible',
    delay: async () => {},
    reloadDebounceMs: 60_000,
    ...overrides,
  });

  const cleanup = async () => {
    service.dispose();
    await service.settled();
    rmSync(root, { recursive: true, force: true });
  };

  return {
    root,
    htmlPath,
    service,
    events,
    revoked,
    getPrepareCalls: () => prepareCalls,
    cleanup,
  };
}

test('expired live HTML lease 404 auto-refreshes to a fresh lease URL with zero lingering problems or extra versions', async () => {
  const { root, service, events, getPrepareCalls, cleanup } = makeHarness();
  try {
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['index.html'] } });
    const beforeTab = service.snapshot()[0].tabs[0];
    const oldUrl = beforeTab.panes[0].url;
    const versionsBefore = beforeTab.versions?.length ?? 0;
    const preparesBefore = getPrepareCalls();

    // Simulate the page server returning 404 for the expired lease token.
    service.reportNavigation(oldUrl, 404);
    assert.equal(service.snapshot()[0].tabs[0].problems, undefined, 'transient 404 is suppressed during recovery');

    await service.settled();

    const afterTab = service.snapshot()[0].tabs[0];
    assert.notEqual(afterTab.panes[0].url, oldUrl, 'expired lease was replaced with a fresh lease URL');
    assert.equal(getPrepareCalls(), preparesBefore + 1, 'pane was re-prepared exactly once');
    assert.equal(afterTab.problems, undefined, 'no lingering 404 problem after recovery');
    assert.equal(afterTab.versions?.length ?? 0, versionsBefore, 'lease refresh does not record a duplicate version');
    assert.equal(events.at(-1)?.state.tabs[0].panes[0].url, afterTab.panes[0].url);
  } finally {
    await cleanup();
  }
});

test('broken subpage 404 on a freshly refreshed lease does not loop and records the 404 problem', async () => {
  const { root, service, getPrepareCalls, cleanup } = makeHarness();
  try {
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: ['index.html'] } });
    const oldUrl = service.snapshot()[0].tabs[0].panes[0].url;

    // First 404 triggers the one-shot lease refresh.
    service.reportNavigation(oldUrl, 404);
    await service.settled();
    const refreshedUrl = service.snapshot()[0].tabs[0].panes[0].url;
    assert.notEqual(refreshedUrl, oldUrl);
    const preparesAfterFirst = getPrepareCalls();

    // A broken subpage under the freshly issued lease still returns 404: must not loop and must record the problem.
    const brokenSubpage = refreshedUrl.replace(/index\.html$/, 'does-not-exist.html');
    service.reportNavigation(brokenSubpage, 404);
    await service.settled();

    assert.equal(getPrepareCalls(), preparesAfterFirst, 'freshly refreshed lease does not trigger another refresh');
    const afterTab = service.snapshot()[0].tabs[0];
    assert.equal(afterTab.panes[0].url, refreshedUrl);
    assert.equal(afterTab.problems?.length, 1);
    assert.match(afterTab.problems[0].message, /HTTP 404/);
  } finally {
    await cleanup();
  }
});
