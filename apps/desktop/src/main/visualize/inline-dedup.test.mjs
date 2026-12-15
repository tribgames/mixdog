import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  createHydratedTab,
  createVisualizeParkStore,
  deduplicateParkedSession,
  parkDirectoryFor,
  serializeSession,
} from './park-store.ts';
import { createVisualizeService } from './service.ts';
import {
  cloneHistoryEntries,
  cloneHostState,
  cloneSessionState,
  internInlineContent,
  reuseInlineSource,
  sessionInlineSources,
} from './tab-state.ts';

const dataUrl = (bytes) => `data:image/png;base64,${bytes.toString('base64')}`;
const dupString = (value) => `${value.slice(0, 1)}${value.slice(1)}`;

test('parkStore preserves exact on-disk ParkedSession format while deduplicating hydrated inline content in memory', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-vis-dedup-park-')));
  const parkDir = join(root, 'parked');
  const sourceA = `<svg data-id="A">${'a'.repeat(32_000)}</svg>`;
  const sourceB = `<svg data-id="B">${'b'.repeat(32_000)}</svg>`;
  const thumbA = dataUrl(Buffer.from('PNG-THUMB-A'));
  const thumbB = dataUrl(Buffer.from('PNG-THUMB-B'));
  const turn1 = { since: 100, end: 200 };
  const turn2 = { since: 300, end: 400 };

  const state = {
    active: 'v1',
    counter: 2,
    history: [
      {
        id: 'h1',
        key: 'inline:Flow',
        label: 'Flow',
        remoteLabel: 'Flow',
        kind: 'svg',
        targets: [],
        content: { kind: 'svg', title: 'Flow', source: dupString(sourceA) },
        at: 3000,
        versions: 3,
      },
      {
        id: 'h2',
        key: 'inline:ClosedClone',
        label: 'ClosedClone',
        remoteLabel: 'ClosedClone',
        kind: 'svg',
        targets: [],
        content: { kind: 'svg', title: 'ClosedClone', source: dupString(sourceA) },
        at: 2500,
        versions: 1,
      },
    ],
    tabs: [
      {
        id: 'v1',
        label: 'Flow',
        key: 'inline:Flow',
        cwd: root,
        targets: [],
        panes: [],
        revision: 3,
        unwatch: [],
        lifetime: new AbortController(),
        reloadTimer: null,
        problems: [],
        problemSeq: 0,
        allowNetwork: true,
        versions: [
          { n: 1, at: 1000, turns: [turn1] },
          { n: 2, at: 2000, turns: [turn2] },
          { n: 3, at: 3000 },
        ],
        shown: { n: 1, targets: [], panes: [], restoreAssets: [] },
        compare: true,
        thumbnail: thumbA,
        thumbnailVersion: 3,
        inline: { kind: 'svg', title: 'Flow', source: dupString(sourceA) },
        inlineHistory: [
          {
            n: 1,
            at: 1000,
            content: { kind: 'svg', title: 'Flow', source: dupString(sourceA) },
            thumbnail: thumbA,
            turns: [turn1],
          },
          {
            n: 2,
            at: 2000,
            content: { kind: 'svg', title: 'Flow', source: dupString(sourceB) },
            thumbnail: thumbB,
            turns: [turn2],
          },
          {
            n: 3,
            at: 3000,
            content: { kind: 'svg', title: 'Flow', source: dupString(sourceA) },
            thumbnail: thumbA,
          },
        ],
      },
    ],
  };

  const serialized = serializeSession(state, root);
  assert.equal('inlineSources' in serialized, false, 'no new top-level schema fields added');
  assert.equal('thumbnails' in serialized, false, 'no thumbnail pool added');
  assert.equal(serialized.tabs[0].inline?.source, sourceA, 'persisted tab.inline preserved verbatim');
  assert.equal(serialized.tabs[0].versions?.length, 3, 'persisted versions preserved verbatim');
  assert.equal(serialized.tabs[0].thumbnail, thumbA, 'persisted thumbnail preserved verbatim');

  const store = createVisualizeParkStore(parkDir);
  try {
    await store.save('s1', serialized);
    const [diskFile] = readdirSync(parkDir).filter((name) => name.endsWith('.json'));
    const diskParsed = JSON.parse(readFileSync(join(parkDir, diskFile), 'utf8'));
    assert.deepEqual(diskParsed.tabs[0].inline, { kind: 'svg', title: 'Flow', source: sourceA });
    assert.equal(diskParsed.tabs[0].inlineHistory.length, 3);
    assert.deepEqual(diskParsed.tabs[0].versions, state.tabs[0].versions);
    assert.equal(diskParsed.tabs[0].thumbnail, thumbA);

    const loaded = await store.load('s1');
    assert.ok(loaded);
    const tab = loaded.tabs[0];
    assert.equal(tab.inline?.source, sourceA);
    assert.notEqual(tab.inline, tab.inlineHistory[2].content, 'live inline shell stays isolated from history');
    assert.notEqual(tab.inlineHistory[0].content, tab.inlineHistory[2].content, 'A->B->A version shells stay isolated');
    assert.notEqual(loaded.history[0].content, tab.inline, 'session history shell stays isolated from open tab');
    assert.equal(loaded.history[1].content?.title, 'ClosedClone');
    assert.equal(loaded.history[1].content?.source, sourceA, 'closed entry with different title keeps full source');
    assert.deepEqual(tab.versions, state.tabs[0].versions);
    assert.equal(tab.thumbnail, thumbA);

    // Direct createHydratedTab interns source strings in O(n) while keeping all content shells isolated.
    const dupContent = { kind: 'svg', title: 'Flow', source: dupString(sourceA) };
    const livePane = { kind: 'inline', label: 'Flow', target: 'Flow', url: '', inline: { ...dupContent } };
    const shownPane = { kind: 'inline', label: 'Flow', target: 'Flow', url: '', inline: { ...dupContent } };
    const hydrated = createHydratedTab(
      {
        ...diskParsed.tabs[0],
        inline: dupContent,
      },
      [livePane],
      { n: 1, targets: [], panes: [shownPane], restoreAssets: [] }
    );
    assert.notEqual(hydrated.inline, hydrated.inlineHistory[0].content);
    assert.notEqual(hydrated.inlineHistory[0].content, hydrated.inlineHistory[2].content);
    assert.notEqual(hydrated.panes[0].inline, hydrated.inline);
    assert.notEqual(hydrated.shown.panes[0].inline, hydrated.inlineHistory[0].content);
    assert.equal(hydrated.inline.source, sourceA);
    assert.equal(hydrated.panes[0].inline.source, sourceA);
    assert.equal(hydrated.shown.panes[0].inline.source, sourceA);
  } finally {
    store.dispose();
    await store.settled();
    rmSync(root, { recursive: true, force: true });
  }
});

test('inline park/hydrate preserves compare, thumbnails, export, complete history, and failed-write recovery', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-vis-dedup-e2e-')));
  const versionsDir = join(root, 'versions');
  const parkedDir = parkDirectoryFor(versionsDir);
  const sourceA = `<h1>Version A ${'x'.repeat(24_000)}</h1>`;
  const sourceB = `<h1>Version B ${'y'.repeat(24_000)}</h1>`;
  let thumbBytes = Buffer.from('PNG-V1-THUMB');
  let leaseSeq = 0;
  const renderedExports = [];

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 0,
    versions: { directory: versionsDir },
    preparePane: async () => 'http://127.0.0.1:4100/file/index.html',
    prepareInlinePage: async (content) => `http://127.0.0.1:4100/virtual-${++leaseSeq}/${content.title ?? 'inline'}.html`,
    renderExport: async (pane, format) => {
      renderedExports.push({ url: pane.url, source: pane.inline?.source, format });
      return { data: Buffer.from(`EXPORT:${pane.inline?.source.slice(0, 14)}`), problems: [] };
    },
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => thumbBytes,
    onScreen: async () => 'visible',
    thumbnail: async () => thumbBytes,
    thumbnailOffscreen: async () => thumbBytes,
    delay: async () => {},
  });

  try {
    await service.setShownSessions(['s1']);

    await service.setTurnActive('s1', true);
    const opened = await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'Mockup', source: sourceA } },
    });
    const tabId = opened.tabs[0].id;
    await service.setTurnActive('s1', false);
    await service.settled();

    thumbBytes = Buffer.from('PNG-V2-THUMB');
    await service.setTurnActive('s1', true);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'Mockup', source: sourceB } },
    });
    await service.setTurnActive('s1', false);
    await service.settled();

    thumbBytes = Buffer.from('PNG-V1-THUMB');
    await service.setTurnActive('s1', true);
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { kind: 'html', title: 'Mockup', source: dupString(sourceA) } },
    });
    await service.setTurnActive('s1', false);
    await service.settled();

    await service.command({ action: 'version', sessionId: 's1', tabId, version: 2, compare: true });

    await service.setShownSessions([]);
    await service.settled();

    assert.equal(
      (await service.command({ action: 'thumbnail', sessionId: 's1', tabId, version: 1 }))?.thumbnail,
      dataUrl(Buffer.from('PNG-V1-THUMB'))
    );
    assert.equal(
      (await service.command({ action: 'thumbnail', sessionId: 's1', tabId, version: 2 }))?.thumbnail,
      dataUrl(Buffer.from('PNG-V2-THUMB'))
    );
    assert.equal(
      (await service.command({ action: 'thumbnail', sessionId: 's1', tabId, version: 3 }))?.thumbnail,
      dataUrl(Buffer.from('PNG-V1-THUMB'))
    );
    assert.equal(service.tabView('s1', tabId), null, 'parked thumbnail reads keep session parked');

    await service.setShownSessions(['s1']);
    await service.settled();

    const hydratedView = service.tabView('s1', tabId);
    assert.ok(hydratedView);
    assert.equal(hydratedView.compare, true);
    assert.equal(hydratedView.version, 2);
    assert.deepEqual(
      hydratedView.versions?.map((v) => v.n),
      [1, 2, 3]
    );
    assert.equal(hydratedView.versions?.[0].turns?.length, 1);
    assert.equal(hydratedView.versions?.[1].turns?.length, 1);
    assert.equal(hydratedView.versions?.[2].turns?.length, 1);
    assert.deepEqual(
      hydratedView.panes.map((pane) => pane.version),
      [2, undefined]
    );
    assert.equal((await service.paneText('s1', tabId, 0)).text, sourceB);
    assert.equal((await service.paneText('s1', tabId, 1)).text, sourceA);

    await service.execute({
      action: 'export',
      sessionId: 's1',
      cwd: root,
      input: { tab: tabId, format: 'png', output: 'design/v2.png', version: 2 },
    });
    assert.equal(renderedExports.at(-1)?.source, sourceB);
    const saved = await service.command({ action: 'export', sessionId: 's1', tabId, format: 'project', pane: 0 });
    assert.equal(readFileSync(join(root, saved.path), 'utf8'), sourceB);

    // Mutating the exposed tabView pane inline shell after A->B->A hydrate must not corrupt historical versions/exports.
    const exposedLive = hydratedView.panes[1].inline;
    const exposedShown = hydratedView.panes[0].inline;
    exposedLive.title = 'MUTATED-LIVE';
    exposedLive.source = '<h1>MUTATED-LIVE</h1>';
    exposedShown.title = 'MUTATED-V2';
    exposedShown.source = '<h1>MUTATED-V2</h1>';
    await service.execute({
      action: 'export',
      sessionId: 's1',
      cwd: root,
      input: { tab: tabId, format: 'png', output: 'design/v1.png', version: 1 },
    });
    assert.equal(renderedExports.at(-1)?.source, sourceA, 'v1 export unaffected by tabView shell mutation');
    await service.execute({
      action: 'export',
      sessionId: 's1',
      cwd: root,
      input: { tab: tabId, format: 'png', output: 'design/v3.png', version: 3 },
    });
    assert.equal(renderedExports.at(-1)?.source, sourceA, 'v3 export unaffected by tabView shell mutation');
    await service.execute({
      action: 'export',
      sessionId: 's1',
      cwd: root,
      input: { tab: tabId, format: 'png', output: 'design/v2-again.png', version: 2 },
    });
    assert.equal(renderedExports.at(-1)?.source, sourceB, 'v2 export unaffected by tabView shell mutation');

    rmSync(parkedDir, { recursive: true, force: true });
    writeFileSync(parkedDir, 'blocker', 'utf8');
    await service.setShownSessions([]);
    await service.settled();
    assert.equal(service.tabView('s1', tabId)?.versions?.length, 3, 'failed park write preserves live inline tab');
    assert.equal(service.tabView('s1', tabId)?.versions?.[0]?.n, 1);
  } finally {
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

test('same-content inline reopen preserves concurrent version-selection and lease-refresh race detection', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-vis-dedup-race-')));
  const revoked = [];
  let seq = 0;
  let holdPrepare = false;
  let prepareStarted;
  let prepareWaiting;
  let releasePrepare;
  let lateUrl = '';

  const armHold = () => {
    holdPrepare = true;
    lateUrl = '';
    prepareWaiting = new Promise((resolve) => (prepareStarted = resolve));
  };

  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    preparePane: async () => 'http://127.0.0.1:4100/file/index.html',
    prepareInlinePage: async () => {
      const url = `http://127.0.0.1:4100/virtual-${++seq}/index.html`;
      if (holdPrepare) {
        holdPrepare = false;
        lateUrl = url;
        prepareStarted();
        await new Promise((resolve) => (releasePrepare = resolve));
      }
      return url;
    },
    revokeInlinePage: (url) => revoked.push(url),
    publish: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    delay: async () => {},
  });

  try {
    const content1 = { kind: 'html', title: 'Widget', source: '<p>v1</p>' };
    const content2 = { kind: 'html', title: 'Widget', source: '<p>v2</p>' };
    const opened = await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { content: content1 } });
    const tabId = opened.tabs[0].id;
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { content: content2 } });

    revoked.length = 0;
    armHold();
    const selecting = service.command({ action: 'version', sessionId: 's1', tabId, version: 1, compare: false });
    await prepareWaiting;

    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { ...content2, source: dupString(content2.source) } },
    });
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { ...content2, source: dupString(content2.source) } },
    });
    const currentLiveUrl = service.tabView('s1', tabId)?.panes[0]?.url;

    releasePrepare();
    await selecting;
    assert.equal(revoked.includes(lateUrl), true, 'stale version-select lease revoked after same-content reopen');
    assert.equal(service.tabView('s1', tabId)?.version, null, 'stale version-select did not clobber live open');
    assert.equal(service.tabView('s1', tabId)?.panes[0]?.url, currentLiveUrl);

    revoked.length = 0;
    armHold();
    service.reportNavigation(currentLiveUrl, 404);
    await prepareWaiting;

    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { ...content2, source: dupString(content2.source) } },
    });
    await service.execute({
      action: 'open',
      sessionId: 's1',
      cwd: root,
      input: { content: { ...content2, source: dupString(content2.source) } },
    });
    const newerLiveUrl = service.tabView('s1', tabId)?.panes[0]?.url;

    releasePrepare();
    await service.settled();
    assert.equal(revoked.includes(lateUrl), true, 'stale lease-refresh virtual lease revoked after same-content reopen');
    assert.equal(service.tabView('s1', tabId)?.panes[0]?.url, newerLiveUrl, 'newer live lease preserved');
  } finally {
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

test('live inline source interning and turn-hold structural clones isolate shells without duplicating inline strings', () => {
  const source = `<svg>${'m'.repeat(10_000)}</svg>`;
  const existing = { kind: 'svg', title: 'Chart', source };
  const duplicate = { kind: 'svg', title: 'Chart', source: dupString(source) };
  const otherTitle = { kind: 'svg', title: 'Other', source: dupString(source) };

  const tab = {
    id: 'v1',
    inline: existing,
    inlineHistory: [{ n: 1, at: 1, content: { ...existing } }],
    versions: [{ n: 1, at: 1 }],
  };
  const session = { tabs: [tab], history: [] };
  assert.equal(reuseInlineSource(duplicate.source, sessionInlineSources(session, tab)), existing.source);
  assert.equal(reuseInlineSource(otherTitle.source, sessionInlineSources(session, tab)), existing.source);

  const pool = new Map();
  const internedA = internInlineContent(existing, pool);
  const internedOther = internInlineContent(otherTitle, pool);
  assert.notEqual(internedA, existing);
  assert.notEqual(internedA, internedOther);
  assert.equal(pool.size, 1, 'equal sources with different titles collapse to one pooled string');
  assert.equal(internedOther.title, 'Other');
  assert.equal(internedOther.source, existing.source);
  internedA.title = 'Mutated';
  assert.equal(existing.title, 'Chart');
  assert.equal(internedOther.title, 'Other');

  const thumb = dataUrl(Buffer.from('PNG-SHARED'));
  const desktop = {
    sessionId: 's1',
    active: 'v1',
    heldCalls: ['c1'],
    tabs: [
      {
        id: 'v1',
        label: 'Chart',
        revision: 1,
        panes: [{ kind: 'inline', label: 'Chart', target: 'Chart', url: '', inline: existing }],
        versions: [{ n: 1, at: 1, turns: [{ since: 10, end: 20 }] }],
        problems: [{ kind: 'render', message: 'err', source: 'Chart', line: 0, count: 1, pane: 0 }],
        annotations: [{ pane: 0, selector: '#a', label: 'A' }],
        restoreAssets: ['a.css'],
        thumbnail: thumb,
      },
    ],
    history: [{ id: 'h1', label: 'Chart', kind: 'svg', versions: 1, at: 1, open: true }],
    goneOpens: [{ tab: 'v0', call: 'c0' }],
  };
  const clonedDesktop = cloneSessionState(desktop);
  desktop.tabs[0].versions[0].turns.push({ since: 30, end: 40 });
  desktop.tabs[0].panes[0].url = 'mutated';
  desktop.tabs[0].problems[0].count = 99;
  desktop.tabs[0].annotations[0].label = 'B';
  desktop.tabs[0].restoreAssets.push('b.css');
  desktop.heldCalls.push('c2');
  assert.equal(clonedDesktop.tabs[0].versions[0].turns.length, 1);
  assert.equal(clonedDesktop.tabs[0].panes[0].url, '');
  assert.equal(clonedDesktop.tabs[0].problems[0].count, 1);
  assert.equal(clonedDesktop.tabs[0].annotations[0].label, 'A');
  assert.deepEqual(clonedDesktop.tabs[0].restoreAssets, ['a.css']);
  assert.deepEqual(clonedDesktop.heldCalls, ['c1']);
  assert.equal(clonedDesktop.tabs[0].panes[0].inline.source, source);

  const host = {
    sessionId: 's1',
    active: 'v1',
    tabs: [
      {
        id: 'v1',
        label: 'Chart',
        remoteLabel: 'Chart',
        revision: 1,
        cwd: '/tmp',
        panes: [{ kind: 'inline', label: 'Chart', target: 'Chart', path: '', remoteTarget: 'Chart', inline: existing }],
      },
    ],
  };
  const clonedHost = cloneHostState(host);
  host.tabs[0].panes[0].path = 'mutated';
  assert.equal(clonedHost.tabs[0].panes[0].path, '');
  assert.equal(clonedHost.tabs[0].panes[0].inline.source, source);

  const entries = [
    {
      id: 'h1',
      key: 'inline:Chart',
      label: 'Chart',
      remoteLabel: 'Chart',
      kind: 'svg',
      targets: ['a.html'],
      content: existing,
      at: 1,
      versions: 1,
    },
  ];
  const clonedEntries = cloneHistoryEntries(entries);
  entries[0].targets.push('b.html');
  assert.deepEqual(clonedEntries[0].targets, ['a.html']);
  assert.equal(clonedEntries[0].content.source, source);

  const deferredOnly = deduplicateParkedSession({
    active: null,
    counter: 1,
    history: [
      {
        id: 'h-def',
        key: 'inline:Def',
        label: 'Def',
        remoteLabel: 'Def',
        kind: 'svg',
        targets: [],
        content: { kind: 'svg', title: 'Def', source: '', deferred: true },
        at: 1,
        versions: 1,
      },
    ],
    tabs: [],
  });
  assert.deepEqual(deferredOnly.history[0].content, { kind: 'svg', title: 'Def', source: '', deferred: true });
});
