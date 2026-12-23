import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import fsp from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { mock } from 'node:test';

import { waitUntil } from '../bounded-wait.mjs';
import { remoteVisualizeState, versionProducedAt } from '../../shared/visualize.ts';
import { TURN_END_THUMBNAIL_MS } from './thumbnails.ts';
import { framesShowPassword, VISIBLE_PASSWORD_SCRIPT } from './export-render.ts';
import { DocumentConverting, exportTabBytes, isThumbnailRefused, thumbnailRenderers } from './host-export-path.ts';
import { createVisualizeService } from './service.ts';

const SESSION = 's1';
const png = (text) => Buffer.from(text);
const dataUrl = (text) => `data:image/png;base64,${png(text).toString('base64')}`;

function setup(overrides = {}) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-turn-thumbs-')));
  const cwd = join(root, 'project');
  const versions = join(root, 'versions');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'a.html'), '<h1>one</h1>');
  writeFileSync(join(cwd, 'site', 'b.html'), '<h1>b</h1>');
  const log = [];
  const events = [];
  const hostEvents = [];
  let pictures = 0;
  const service = createVisualizeService({
    versions: { directory: versions },
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}`,
    publish(event) {
      events.push(event);
      if (!event.held) log.push(`publish${event.reveal ? ':reveal' : ''}`);
    },
    publishHost: (event) => hostEvents.push(event),
    watch: () => () => {},
    annotate: async () => [],
    inspect: async () => [],
    capture: async () => png('SCREEN'),
    onScreen: async () => 'visible',
    async thumbnail(_sessionId, tab) {
      log.push(`onscreen:${tab.id}`);
      return png('ONSCREEN');
    },
    async thumbnailOffscreen(_sessionId, tab, files) {
      pictures += 1;
      log.push(`offscreen:${tab.id}:${files.length}`);
      return png(`PIC${pictures}`);
    },
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  });
  const run = (action, input) => service.execute({ sessionId: SESSION, cwd, action, input });
  const shownTabs = () => events.filter((event) => !event.held).at(-1)?.state.tabs ?? [];
  return {
    cwd,
    versions,
    log,
    events,
    hostEvents,
    service,
    run,
    shownTabs,
    thumbnailOf: (tabId, version) =>
      service.command({ sessionId: SESSION, tabId, action: 'thumbnail', version }).then((result) => result?.thumbnail),
    async cleanup() {
      service.dispose();
      // A picture already handed over is still written after the close.
      await service.settled();
      rmSync(root, { recursive: true, force: true });
    },
  };
}

test('no picture while the turn runs; its end takes one per opened tab, then shows the cards', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>three</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    assert.deepEqual(t.log, [], 'nothing captured (nor shown) mid-turn');
    assert.ok(t.events.every((event) => !event.state?.tabs.some((tab) => tab.thumbnail)));

    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    assert.deepEqual(t.log, ['offscreen:v1:1', 'offscreen:v2:1', 'publish:reveal'], 'pictures first, one publish');
    const [a, b] = t.shownTabs();
    assert.equal(a.versions.at(-1).n, 3);
    assert.deepEqual([a.thumbnail, a.thumbnailVersion], [dataUrl('PIC1'), 3], 'the final version');
    assert.deepEqual([b.thumbnail, b.thumbnailVersion], [dataUrl('PIC2'), 1]);
    // A paired device gets the same picture and version.
    const remote = remoteVisualizeState(t.hostEvents.at(-1).state);
    assert.deepEqual([remote.tabs[0].thumbnail, remote.tabs[0].thumbnailVersion], [dataUrl('PIC1'), 3]);
  } finally {
    await t.cleanup();
  }
});

test('each version keeps its own picture; an earlier card asks for it by version', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.equal(t.shownTabs()[0].thumbnailVersion, 2);
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('PIC1'));
    assert.equal(await t.thumbnailOf('v1', 2), dataUrl('PIC2'));
    assert.equal(await t.thumbnailOf('v1', 7), undefined);
    assert.equal(await t.thumbnailOf('v9', 1), undefined);
    // Kept beside each version's folder too.
    const folder = readdirSync(t.versions, { recursive: true });
    assert.equal(folder.filter((name) => /[\\/][12]\.png$/.test(String(name))).length, 2);

    // A turn that opens the unchanged tab again keeps its picture (no capture).
    t.log.length = 0;
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(t.log, ['publish:reveal']);
  } finally {
    await t.cleanup();
  }
});

test('a later turn that only changes the open tab takes the picture of its new version', async () => {
  const changes = [];
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    t.log.length = 0;
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    for (const onChange of changes) onChange();
    await new Promise((resolve) => setTimeout(resolve, 100));
    await t.service.settled();
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    const tab = t.shownTabs()[0];
    assert.equal(tab.versions.at(-1).n, 2);
    assert.equal(tab.thumbnailVersion, 2);
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('PIC1'), 'the old turn keeps its picture');
    assert.equal(await t.thumbnailOf('v1', 2), dataUrl('PIC2'));
    // Each turn's version is recorded with the version, in the state every card reads.
    const [first, second] = tab.versions;
    assert.equal(first.turns.length, 1);
    assert.equal(second.turns.length, 1);
    assert.ok(first.turns[0].end <= second.turns[0].since + 5, 'turns in order');
    const mid = (turn) => Math.floor((turn.since + turn.end) / 2);
    assert.equal(versionProducedAt(tab.versions, mid(first.turns[0])), 1);
    assert.equal(versionProducedAt(tab.versions, mid(second.turns[0])), 2);
    // A paired device gets the same record.
    const remote = remoteVisualizeState(t.hostEvents.at(-1).state);
    assert.deepEqual(
      remote.tabs[0].versions.map((v) => v.turns?.length),
      [1, 1]
    );
  } finally {
    await t.cleanup();
  }
});

test('a turn starting while the previous turn flushes keeps its own span; versions are not merged', async () => {
  const changes = [];
  let gate = null;
  let reached = null;
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    async preparePane(target) {
      if (gate) {
        reached?.();
        await gate;
      }
      return `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}`;
    },
  });
  const edit = (text) => {
    writeFileSync(join(t.cwd, 'site', 'a.html'), text);
    for (const onChange of changes) onChange();
  };
  try {
    // Turn A opens the page (version 1) and edits it (version 2, made by its end's reload).
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    edit('<h1>two</h1>');
    let release;
    gate = new Promise((resolve) => {
      release = resolve;
    });
    const blocked = new Promise((resolve) => {
      reached = resolve;
    });
    const flushA = t.service.setTurnActive(SESSION, false);
    await blocked;
    // Turn B starts while A's reload is still running.
    await new Promise((resolve) => setTimeout(resolve, 20));
    await t.service.setTurnActive(SESSION, true);
    gate = null;
    release();
    await flushA;
    // Turn B edits the page again (version 3) and ends.
    await new Promise((resolve) => setTimeout(resolve, 20));
    edit('<h1>three</h1>');
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    const tab = t.shownTabs()[0];
    const spans = tab.versions.map((version) => version.turns ?? []);
    assert.deepEqual(
      spans.map((list) => list.length),
      [0, 1, 1],
      'turn A on version 2, turn B on version 3'
    );
    const [a] = spans[1];
    const [b] = spans[2];
    assert.ok(a.end <= b.since, 'A ended before B began');
    const mid = (turn) => Math.floor((turn.since + turn.end) / 2);
    assert.equal(versionProducedAt(tab.versions, mid(a)), 2);
    assert.equal(versionProducedAt(tab.versions, mid(b)), 3);
  } finally {
    await t.cleanup();
  }
});

test('a picture that arrives after the next turn started shows when it arrives; the turn’s own work takes none', async () => {
  let arrive;
  const asked = [];
  const t = setup({
    thumbnail: (_sessionId, tab) =>
      new Promise((resolve) => {
        asked.push(tab.id);
        arrive = () => resolve(png('LATE'));
      }),
  });
  try {
    // A tab shown before the turn; its picture is still being taken when the next turn starts.
    await t.run('open', { targets: ['site/a.html'] });
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(asked, ['v1']);
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/b.html'] });
    assert.deepEqual(asked, ['v1'], 'no picture of the running turn’s tab');
    t.events.length = 0;
    t.hostEvents.length = 0;
    arrive();
    await t.service.settled();
    for (const published of [t.events, t.hostEvents]) {
      assert.deepEqual(
        published.map((event) => [event.held, event.state.tabs.map((tab) => [tab.id, tab.thumbnail])]),
        [[true, [['v1', dataUrl('LATE')]]]],
        'the picture joins what the session shows, which stays held'
      );
    }
    for (const snapshot of [t.service.snapshot(), t.service.hostSnapshot()]) {
      assert.deepEqual(
        snapshot[0].tabs.map((tab) => [tab.id, tab.thumbnail]),
        [['v1', dataUrl('LATE')]]
      );
    }
  } finally {
    await t.cleanup();
  }
});

test('a version, a network switch and a restore during a turn change their own tab in what the session shows, and nothing of the turn shows', async () => {
  const t = setup();
  try {
    const page = join(t.cwd, 'site', 'a.html');
    await t.run('open', { targets: ['site/a.html'] });
    writeFileSync(page, '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Flow' } });

    const cases = [
      [{ action: 'version', version: 1 }, (tab) => tab.version === 1 && tab.panes[0].version === 1],
      [{ action: 'version', version: null }, (tab) => tab.version === null && tab.panes[0].version === undefined],
      [{ action: 'network', allow: false }, (tab) => tab.networkAllowed === undefined],
      [{ action: 'restore', version: 1 }, (tab) => tab.versions.length === 3 && tab.version === null],
    ];
    for (const [command, applied] of cases) {
      const name = JSON.stringify(command);
      t.events.length = 0;
      t.hostEvents.length = 0;
      await t.service.command({ sessionId: SESSION, tabId: 'v1', ...command });
      for (const published of [t.events, t.hostEvents]) {
        assert.ok(published.length > 0, name);
        assert.ok(
          published.every((event) => event.held === true && !event.reveal),
          `${name}: the hold is never lifted`
        );
        assert.ok(
          published.every((event) => event.state.tabs.map((tab) => tab.id).join() === 'v1,v2'),
          `${name}: the turn's own tab v3 is never shown`
        );
      }
      for (const state of [
        t.events.at(-1).state,
        t.service.snapshot()[0],
        remoteVisualizeState(t.service.hostSnapshot()[0]),
      ]) {
        assert.ok(applied(state.tabs[0]), `${name}: the tab shows the command's result at once`);
        assert.equal(state.active, 'v2', name);
      }
    }
    assert.equal(readFileSync(page, 'utf8'), '<h1>one</h1>', 'the restore wrote the kept version back');

    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(
      t.shownTabs().map((tab) => tab.id),
      ['v1', 'v2', 'v3']
    );
  } finally {
    await t.cleanup();
  }
});

test('a picture refused leaves the card its placeholder, never an older picture', async () => {
  const t = setup({
    async thumbnailOffscreen() {
      return { png: null, refused: true };
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    assert.equal(t.shownTabs()[0].thumbnail, undefined);
  } finally {
    await t.cleanup();
  }
});

test('a picture not ready in time leaves the turn-end card its placeholder, then captures once shown on screen', async () => {
  let started = 0;
  let requestSignal;
  let onscreenCalls = 0;
  let releaseOnscreen;
  const onscreenGate = new Promise((resolve) => {
    releaseOnscreen = resolve;
  });
  const t = setup({
    async thumbnail(_sessionId, tab) {
      onscreenCalls += 1;
      if (onscreenCalls === 1) return png('ONSCREEN-V1');
      await onscreenGate;
      return png(`ONSCREEN-V${tab.versions?.at(-1)?.n ?? 0}`);
    },
    async thumbnailOffscreen(_sessionId, _tab, _files, signal) {
      started += 1;
      requestSignal = signal;
      // Never ready: only the deadline ends it.
      await new Promise((resolve) => signal.addEventListener('abort', resolve, { once: true }));
      assert.equal(signal.aborted, true);
      return png('LATE');
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('ONSCREEN-V1'), 'outside a turn: the panel picture, as before');

    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    // The turn-end deadline is a fake timer: pending until advanced, complete exactly at it.
    mock.timers.enable({ apis: ['setTimeout'] });
    let ended = false;
    const ending = t.service.setTurnActive(SESSION, false).then(() => (ended = true));
    await waitUntil(() => started === 1, 'the picture to be requested');
    // The deadline aborts the request synchronously when its timer fires.
    mock.timers.tick(TURN_END_THUMBNAIL_MS - 1);
    assert.equal(requestSignal.aborted, false, 'still waiting one millisecond before the deadline');
    assert.equal(ended, false);
    mock.timers.tick(1);
    assert.equal(requestSignal.aborted, true, 'complete exactly at the deadline');
    await ending;
    mock.timers.reset();
    // At turn end, the card appears with its placeholder (never version 1's picture).
    const revealTab = t.events.filter((event) => !event.held && event.reveal).at(-1).state.tabs[0];
    assert.equal(revealTab.versions.at(-1).n, 2);
    assert.equal(revealTab.thumbnail, undefined, 'version 1 picture is not shown as version 2');
    // Once the shown tab renders on screen, version 2 gets its own picture while version 1 keeps its own.
    releaseOnscreen();
    await t.service.settled();
    const settledTab = t.shownTabs()[0];
    assert.deepEqual([settledTab.thumbnail, settledTab.thumbnailVersion], [dataUrl('ONSCREEN-V2'), 2]);
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('ONSCREEN-V1'), 'version 1 keeps its own');
    assert.equal(await t.thumbnailOf('v1', 2), dataUrl('ONSCREEN-V2'));
  } finally {
    releaseOnscreen?.();
    mock.timers.reset();
    await t.cleanup();
  }
});

test('a stale thumbnail from an earlier version does not block capturing the new version once shown', async () => {
  const changes = [];
  let onScreen = true;
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    async thumbnail(_sessionId, tab) {
      if (!onScreen) return null;
      return png(`PIC-V${tab.versions?.at(-1)?.n ?? 0}`);
    },
    thumbnailOffscreen: async () => null,
  });
  try {
    await t.service.setShownSessions([SESSION]);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.deepEqual([t.shownTabs()[0].thumbnail, t.shownTabs()[0].thumbnailVersion], [dataUrl('PIC-V1'), 1]);

    // Session moves off screen (or panel closes): rapid file edits bump through versions while captures return null.
    onScreen = false;
    await t.service.setShownSessions(['other-session']);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>three</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();

    // Version is now 3, but thumbnailVersion is still 1 (never shown as version 3's picture).
    assert.equal(t.shownTabs()[0].versions.at(-1).n, 3);
    assert.equal(await t.thumbnailOf('v1', 3), undefined);

    // Returning to the session on screen captures version 3 even though tab.thumbnail held version 1's picture.
    onScreen = true;
    await t.service.setShownSessions([SESSION]);
    await t.service.settled();
    const shown = t.shownTabs()[0];
    assert.deepEqual([shown.thumbnail, shown.thumbnailVersion], [dataUrl('PIC-V3'), 3]);
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('PIC-V1'), 'version 1 keeps its own');
    assert.equal(await t.thumbnailOf('v1', 3), dataUrl('PIC-V3'));

    // Also verify revealing an already-active tab (e.g. panel reopened via card click or panel resize) captures when missing.
    onScreen = false;
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>four</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 4), undefined);
    onScreen = true;
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'activate' });
    await t.service.settled();
    assert.deepEqual([t.shownTabs()[0].thumbnail, t.shownTabs()[0].thumbnailVersion], [dataUrl('PIC-V4'), 4]);

    // Panel resize is not a visibility signal: setPanelSize does not trigger thumbnail capture;
    // a ready report for the revision captures it.
    onScreen = false;
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>five</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 5), undefined);
    onScreen = true;
    t.service.setPanelSize({ width: 640, height: 800 });
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 5), undefined, 'setPanelSize never triggers capture');
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'ready', revision: t.shownTabs()[0].revision });
    await t.service.settled();
    assert.deepEqual([t.shownTabs()[0].thumbnail, t.shownTabs()[0].thumbnailVersion], [dataUrl('PIC-V5'), 5]);
  } finally {
    await t.cleanup();
  }
});

function tileFixture() {
  const drawn = [];
  const pages = [];
  const base = {
    page: async () => png('PAGE'),
    readFile: async () => png('\x89PNG\r\n\x1a\nIMG'),
    mermaidSource: async () => '',
    documentPages: async (_file, wanted) => {
      pages.push(wanted);
      return { pageCount: 9, pages: wanted.map(() => ({ mime: 'image/png', bytes: png('P1') })) };
    },
    document: async (document) => {
      drawn.push(document);
      return png('DOC');
    },
  };
  const renderers = { ...thumbnailRenderers(base, new AbortController().signal), document: base.document };
  const tab = (panes) => ({ id: 'v1', label: '', revision: 0, panes });
  return { drawn, pages, renderers, tab };
}

test("a split tab's card picture tiles its panes on one screen", async () => {
  const { drawn, renderers, tab } = tileFixture();
  const split = await exportTabBytes(
    () => Promise.reject(new Error('panel')),
    tab([
      { kind: 'html', url: 'http://127.0.0.1:1/x/a.html', label: 'a', target: 'a' },
      { kind: 'image', url: '', label: 'b', target: 'b' },
    ]),
    'png',
    0,
    { files: ['/p/a.html', '/p/b.png'], renderers: { ...renderers, page: async () => png('PAGE') }, tiles: true }
  );
  assert.equal(split.toString(), 'DOC');
  const tiles = drawn.at(-1).files;
  const html = Object.values(tiles).find((file) => String(file.type).startsWith('text/html'));
  assert.match(String(html.body), /grid-template-columns:repeat\(2,1fr\)/);
});

test('a document card picture is its first page', async () => {
  const { pages, renderers, tab } = tileFixture();
  const pdf = await exportTabBytes(
    () => Promise.reject(new Error('panel')),
    tab([{ kind: 'pdf', url: '', label: 'r', target: 'r' }]),
    'png',
    0,
    { files: ['/p/r.pdf'], renderers, tiles: true }
  );
  assert.equal(pdf.toString(), 'P1');
  assert.deepEqual(pages, [[1]], 'only the first page is drawn');
});

test('a tab only the panel can draw has no card picture', async () => {
  const { renderers, tab } = tileFixture();
  await assert.rejects(
    exportTabBytes(
      () => Promise.reject(new Error('only the panel can draw this tab')),
      tab([{ kind: 'video', url: '', label: 'v', target: 'v' }]),
      'png',
      0,
      { files: ['/p/v.mp4'], renderers, tiles: true }
    ),
    /only the panel/
  );
});

test('the privacy check sees only a visible password field, including inside iframe srcdoc and sandboxed frames', async () => {
  const check = (inputs, iframes = []) =>
    new Function('document', 'getComputedStyle', `return ${VISIBLE_PASSWORD_SCRIPT}`)(
      {
        querySelectorAll: (sel) => (sel === 'iframe' ? iframes : inputs),
      },
      (el) => el.style
    );
  const field = (box, style = {}) => ({
    getBoundingClientRect: () => box,
    style: { visibility: 'visible', display: 'inline-block', opacity: '1', ...style },
  });
  assert.equal(check([]), false);
  assert.equal(check([field({ width: 120, height: 24 })]), true);
  assert.equal(check([field({ width: 0, height: 0 })]), false);
  assert.equal(check([field({ width: 120, height: 24 }, { visibility: 'hidden' })]), false);
  assert.equal(check([field({ width: 120, height: 24 }, { opacity: '0' })]), false);

  // Visible iframe srcdoc containing a visible password input is caught by VISIBLE_PASSWORD_SCRIPT.
  const srcdocIframe = {
    ...field({ width: 400, height: 200 }),
    contentDocument: {
      querySelectorAll: (sel) => (sel === 'iframe' ? [] : [field({ width: 120, height: 24 })]),
    },
  };
  assert.equal(check([], [srcdocIframe]), true, 'same-origin iframe srcdoc password field is detected');
  const hiddenIframe = { ...srcdocIframe, ...field({ width: 0, height: 0 }) };
  assert.equal(check([], [hiddenIframe]), false, 'zero-size hidden iframe is ignored');

  // A web component's field sits in an open shadow tree, out of the document's own query.
  const shadowed = (inside) =>
    new Function('document', 'getComputedStyle', `return ${VISIBLE_PASSWORD_SCRIPT}`)(
      {
        querySelectorAll: (sel) =>
          sel === '*'
            ? [{ shadowRoot: { querySelectorAll: (inner) => (inner === 'input[type="password"]' ? inside : []) } }]
            : [],
      },
      (el) => el.style
    );
  assert.equal(shadowed([field({ width: 120, height: 24 })]), true, 'a field in a shadow tree is seen');
  assert.equal(shadowed([field({ width: 0, height: 0 })]), false);

  // Sandboxed / opaque-origin child frame whose contentDocument is unreadable is caught via framesShowPassword.
  const mainFrame = { isDestroyed: () => false, executeJavaScript: async () => false };
  const sandboxedSrcdoc = { isDestroyed: () => false, executeJavaScript: async () => true };
  assert.equal(await framesShowPassword([mainFrame, sandboxedSrcdoc]), true);
  assert.equal(await framesShowPassword([mainFrame]), false);

  // framesShowPassword fails closed on rejection or non-false return value.
  const failingFrame = {
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('navigation aborted');
    },
  };
  const undefinedFrame = { isDestroyed: () => false, executeJavaScript: async () => undefined };
  assert.equal(await framesShowPassword([mainFrame, failingFrame]), true, 'rejected check fails closed');
  assert.equal(await framesShowPassword([mainFrame, undefinedFrame]), true, 'non-false check result fails closed');

  // A script-less sandboxed srcdoc frame rejects executeJavaScript ("Script not run")
  // and is inspected statically via its ancestor frame instead of falsely refusing benign pages.
  const makeStaticParser = () =>
    class FakeDOMParser {
      parseFromString(html) {
        return {
          querySelector: (sel) =>
            sel === 'input[type="password"]' && /type\s*=\s*['"]?password/i.test(html) ? {} : null,
          querySelectorAll: () => [],
        };
      }
    };
  const makeParentFrame = (iframes) => ({
    isDestroyed: () => false,
    executeJavaScript: async (script) =>
      new Function('document', 'getComputedStyle', 'DOMParser', `return ${script}`)(
        {
          querySelectorAll: (sel) => (sel === 'iframe' ? iframes : []),
        },
        (el) => el.style,
        makeStaticParser()
      ),
  });
  const sandboxedIframeEl = ({ sandbox = '', srcdoc, contentDocument = null }) => ({
    ...field({ width: 400, height: 200 }),
    contentDocument,
    hasAttribute: (name) => (name === 'sandbox' ? sandbox !== null : name === 'srcdoc' ? srcdoc !== undefined : false),
    getAttribute: (name) => (name === 'sandbox' ? sandbox : name === 'srcdoc' ? srcdoc : null),
  });

  const safeParent = makeParentFrame([sandboxedIframeEl({ sandbox: '', srcdoc: '<p>hello widget</p>' })]);
  const safeChild = {
    url: 'about:srcdoc',
    parent: safeParent,
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('Script not run');
    },
  };
  assert.equal(
    await framesShowPassword([safeParent, safeChild]),
    false,
    'script-less sandboxed srcdoc without password field is allowed'
  );

  const passwordParent = makeParentFrame([sandboxedIframeEl({ sandbox: '', srcdoc: '<input type="password">' })]);
  const passwordChild = { ...safeChild, parent: passwordParent };
  assert.equal(
    await framesShowPassword([passwordParent, passwordChild]),
    true,
    'script-less sandboxed srcdoc containing a password input is refused'
  );

  const unreadableParent = makeParentFrame([sandboxedIframeEl({ sandbox: '' })]);
  const unreadableChild = {
    url: 'https://other.example/login',
    parent: unreadableParent,
    isDestroyed: () => false,
    executeJavaScript: async () => {
      throw new Error('Script not run');
    },
  };
  assert.equal(
    await framesShowPassword([unreadableParent, unreadableChild]),
    true,
    'unreadable non-srcdoc script-less frame still fails closed'
  );
});

test('turn-end capture excludes compare mode and never saves a composite under a kept version', async () => {
  const changes = [];
  const offscreenCalls = [];
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    async thumbnailOffscreen(_sessionId, tab) {
      offscreenCalls.push({ id: tab.id, compare: tab.compare, panes: tab.panes.length });
      return png(`OFFSCREEN-${tab.panes.length}`);
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    const v1Before = await t.thumbnailOf('v1', 1);
    assert.ok(v1Before, 'v1 has its own single-pane picture');

    // User enters compare mode (v1 beside live).
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'version', version: 1, compare: true });
    offscreenCalls.length = 0;

    // A turn edits the file while compare mode is active and ends.
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>three</h1>');
    for (const onChange of changes) onChange();
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.deepEqual(offscreenCalls, [], 'compare mode tab is never captured at turn end');
    assert.equal(await t.thumbnailOf('v1', 1), v1Before, 'kept v1 picture is never overwritten with a composite');
  } finally {
    await t.cleanup();
  }
});

test('ready report drives at most one retake per revision and an existing picture is never reported missing', async () => {
  let onscreenCalls = 0;
  let ready = false;
  const t = setup({
    async thumbnailOffscreen() {
      return png('OFFSCREEN-FINAL');
    },
    async thumbnail() {
      onscreenCalls += 1;
      if (ready) return { png: png('READY-CAPTURE') };
      return null;
    },
  });
  try {
    // Turn-end offscreen capture succeeds: an existing picture is never treated as missing or retaken on ready/resize.
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    assert.equal(onscreenCalls, 0, 'existing turn-end picture is not recaptured on screen');
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('OFFSCREEN-FINAL'));

    await t.service.setShownSessions([SESSION]);
    t.service.setPanelSize({ width: 640, height: 800 });
    t.service.reportPaneReady(t.shownTabs()[0].panes[0].url);
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'ready', revision: t.shownTabs()[0].revision });
    await t.service.settled();
    assert.equal(onscreenCalls, 0, 'existing picture is never reported missing or retaken');

    // A live open whose initial on-screen capture returns null takes at most one retake on ready.
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    assert.equal(onscreenCalls, 1);
    assert.equal(t.shownTabs()[1].thumbnail, undefined);

    ready = true;
    t.service.reportTabReady(SESSION, 'v2');
    await t.service.settled();
    assert.equal(onscreenCalls, 2);
    assert.equal(t.shownTabs()[1].thumbnail, dataUrl('READY-CAPTURE'));

    // Repeated ready reports for the same revision do not retry again.
    t.service.reportTabReady(SESSION, 'v2');
    t.service.reportTabReady(SESSION, 'v2');
    await t.service.settled();
    assert.equal(onscreenCalls, 2, 'at most one ready-driven capture per revision');
  } finally {
    await t.cleanup();
  }
});

test('two tabs past the turn-end deadline run off-screen captures one at a time and both get their thumbnails', async () => {
  let offscreenTurnCalls = 0;
  let offscreenFallbackCalls = 0;
  let activeOffscreen = 0;
  let maxConcurrentOffscreen = 0;
  let deadlinePassed = false;
  const t = setup({
    async thumbnail(_sessionId, tab) {
      return png(`ONSCREEN-${tab.id}`);
    },
    async thumbnailOffscreen(_sessionId, tab, _files, signal) {
      activeOffscreen += 1;
      maxConcurrentOffscreen = Math.max(maxConcurrentOffscreen, activeOffscreen);
      try {
        if (!deadlinePassed) {
          offscreenTurnCalls += 1;
          await new Promise((resolve) => signal.addEventListener('abort', resolve, { once: true }));
          return null;
        }
        offscreenFallbackCalls += 1;
        await Promise.resolve();
        return png(`FALLBACK-OFFSCREEN-${tab.id}`);
      } finally {
        activeOffscreen -= 1;
      }
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });

    mock.timers.enable({ apis: ['setTimeout'] });
    const ending = t.service.setTurnActive(SESSION, false);
    // Serialized: only the first tab starts its hidden window before the deadline fires.
    await waitUntil(() => offscreenTurnCalls === 1, 'first tab requested at turn end');
    assert.equal(maxConcurrentOffscreen, 1, 'turn-end off-screen captures never overlap');
    deadlinePassed = true;
    mock.timers.tick(TURN_END_THUMBNAIL_MS);
    await ending;
    mock.timers.reset();

    await t.service.settled();
    const [tabA, tabB] = t.shownTabs();
    assert.equal(tabB.thumbnail, dataUrl('ONSCREEN-v2'), 'active tab captured on screen');
    assert.equal(tabA.thumbnail, dataUrl('FALLBACK-OFFSCREEN-v1'), 'inactive shown tile captured off screen');
    assert.equal(offscreenFallbackCalls, 1);
    assert.equal(maxConcurrentOffscreen, 1, 'all off-screen captures run strictly one at a time');
  } finally {
    mock.timers.reset();
    await t.cleanup();
  }
});

test('off-screen captures serialize across multiple tabs at turn end and across post-turn fallbacks (req 4)', async () => {
  let active = 0;
  let maxConcurrent = 0;
  const order = [];
  const t = setup({
    async thumbnail() {
      return null;
    },
    async thumbnailOffscreen(_sessionId, tab) {
      active += 1;
      maxConcurrent = Math.max(maxConcurrent, active);
      order.push(`start:${tab.id}`);
      // Long enough for a second one to start beside it.
      for (let turn = 0; turn < 20; turn += 1) await new Promise((resolve) => setImmediate(resolve));
      order.push(`end:${tab.id}`);
      active -= 1;
      return png(`SERIAL-${tab.id}`);
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    // The time a turn's end gives its pictures does not run out here.
    mock.timers.enable({ apis: ['setTimeout'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.equal(maxConcurrent, 1, 'turn-end off-screen captures never run concurrently');
    assert.deepEqual(order, ['start:v1', 'end:v1', 'start:v2', 'end:v2']);
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('SERIAL-v1'));
    assert.equal(t.shownTabs()[1].thumbnail, dataUrl('SERIAL-v2'));
  } finally {
    mock.timers.reset();
    await t.cleanup();
  }
});

test('an aborted off-screen job releases the chain immediately so turn-end captures are not starved (finding 7)', async () => {
  const started = [];
  let stuckOnV1 = false;
  const t = setup({
    async thumbnail() {
      return null;
    },
    async thumbnailOffscreen(_sessionId, tab) {
      started.push(tab.id);
      if (tab.id === 'v1' && !stuckOnV1) {
        stuckOnV1 = true;
        // Simulates an unabortable off-screen render (e.g. slow document rasteriser) that ignores signal.
        await new Promise(() => {});
      }
      return png(`FAST-${tab.id}`);
    },
  });
  try {
    // Open v1 and v2 (v1 is inactive behind active v2), then show the session so refreshShownThumbnails
    // queues off-screen capture for inactive v1.
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.setShownSessions([SESSION]);
    await waitUntil(() => started.includes('v1'), 'v1 off-screen render started and holds the chain');

    // Closing v1 aborts its off-screen job; even though v1's work never settles, the chain releases
    // immediately so a subsequent turn-end capture for v3 is not starved.
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'close' });

    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'c.html'), '<h1>c</h1>');
    await t.run('open', { targets: ['site/c.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.ok(started.includes('v3'), 'turn-end capture ran without waiting for aborted v1 render');
    assert.equal(t.shownTabs().find((tab) => tab.id === 'v3')?.thumbnail, dataUrl('FAST-v3'));

    // Also verify thumbnailRenderers.documentPages rejects immediately on abort even if base hangs.
    const ac = new AbortController();
    const renderers = thumbnailRenderers(
      {
        page: async () => png('P'),
        document: async () => png('D'),
        readFile: async () => png('R'),
        mermaidSource: async () => '',
        documentPages: () => new Promise(() => {}),
      },
      ac.signal
    );
    const pendingDoc = renderers.documentPages('/p/slow.pdf', [1]);
    ac.abort();
    await assert.rejects(pendingDoc, /cancelled/);
  } finally {
    await t.cleanup();
  }
});

test('an on-screen password refusal is recorded per revision across resize, re-show, activate, and version commands', async () => {
  const changes = [];
  let onscreenCalls = 0;
  let hasPassword = true;
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    async thumbnail() {
      onscreenCalls += 1;
      if (hasPassword) return { png: null, refused: true };
      return { png: png('SAFE-NOW') };
    },
  });
  try {
    await t.service.setShownSessions([SESSION]);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.equal(onscreenCalls, 1);
    assert.equal(t.shownTabs()[0].thumbnail, undefined);

    // Every trigger on the same revision must NOT recapture: resize drags, re-show, active click, version select, ready.
    t.service.setPanelSize({ width: 500, height: 800 });
    t.service.setPanelSize({ width: 520, height: 800 });
    t.service.setPanelSize({ width: 540, height: 800 });
    await t.service.setShownSessions(['other']);
    await t.service.setShownSessions([SESSION]);
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'activate' });
    await t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'version', version: null });
    t.service.reportTabReady(SESSION, 'v1');
    await t.service.settled();
    assert.equal(onscreenCalls, 1, 'refused revision is never recaptured');

    // A new revision captures normally; unrelated errors are not misclassified as typed refusals.
    hasPassword = false;
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>no password now</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    assert.equal(onscreenCalls, 2, 'a new revision captures normally');
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('SAFE-NOW'));
    assert.equal(isThumbnailRefused(new Error('the page shows a password field')), false);
  } finally {
    await t.cleanup();
  }
});

test('a version replaced before its picture was taken is drawn from its kept files once its card asks', async () => {
  const drawn = [];
  let draws = false;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, _tab, files) {
      const text = files.map((file) => readFileSync(file, 'utf8')).join();
      drawn.push(text);
      return draws ? png(`PIC ${text}`) : null;
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    // The next turn follows at once and changes the page: version 1 never got its picture.
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    drawn.length = 0;
    draws = true;
    const [first, again] = await Promise.all([t.thumbnailOf('v1', 1), t.thumbnailOf('v1', 1)]);
    assert.equal(first, dataUrl('PIC <h1>one</h1>'), 'the earlier card shows its own version, during the turn too');
    assert.equal(again, first);
    assert.equal(await t.thumbnailOf('v1', 1), first);
    assert.deepEqual(drawn, ['<h1>one</h1>'], 'drawn once, then kept');
    assert.equal(await t.thumbnailOf('v1', 9), undefined);
    assert.equal(await t.thumbnailOf('v9', 1), undefined);
  } finally {
    await t.cleanup();
  }
});

test('a card whose tab no window draws gets the picture of a new version once it asks', async () => {
  const changes = [];
  let asked = 0;
  const t = setup({
    watch: (_path, onChange) => {
      changes.push(onChange);
      return () => {};
    },
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, tab) {
      asked += 1;
      return png(`OFF-${tab.versions.at(-1).n}`);
    },
  });
  try {
    await t.service.setShownSessions([SESSION]);
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    // The file changes with the side panel closed (or on another tab, its page dropped).
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    for (const onChange of changes) onChange();
    await t.service.settled();
    assert.equal(asked, 0, 'nothing is drawn for a card nobody looks at');
    assert.equal(await t.thumbnailOf('v1', 2), dataUrl('OFF-2'));
    assert.deepEqual([t.shownTabs()[0].thumbnail, t.shownTabs()[0].thumbnailVersion], [dataUrl('OFF-2'), 2]);
    assert.equal(asked, 1);
  } finally {
    await t.cleanup();
  }
});

test('what cannot be drawn is tried once per version, however often its card asks', async () => {
  let asked = 0;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen() {
      asked += 1;
      return asked === 3 ? { png: null, refused: true } : null;
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 1), undefined);
    assert.equal(asked, 1, 'the current version');
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 1), undefined);
    assert.equal(asked, 2, 'version 1 from its kept files');
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 2), undefined);
    assert.equal(asked, 3, 'version 2, refused');
  } finally {
    await t.cleanup();
  }
});

test('a page first pictured without its network and then not drawable is not drawn over and over', async () => {
  let asked = 0;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen() {
      asked += 1;
      return asked === 1 ? { png: png('BARE'), provisional: true, offline: true } : null;
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('BARE'));
    await t.service.setTurnActive(SESSION, true);
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>two</h1>');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 2), undefined);
    const tried = asked;
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 2), undefined);
    assert.equal(asked, tried);
  } finally {
    await t.cleanup();
  }
});

test('a page that cannot be drawn is not drawn over and over once it, or its version before, was pictured without its network', async (context) => {
  context.mock.method(console, 'warn', () => {});
  let drawn = [];
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, _tab, files) {
      drawn.push(readFileSync(files[0], 'utf8'));
      return drawn.length === 1 ? { png: png('BARE'), provisional: true, offline: true } : null;
    },
  });
  const bare = dataUrl('BARE');
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v1', 1), bare);
    assert.equal(drawn.length, 2, 'tried once more for the first card that asks');
    const now = Date.now();
    context.mock.method(Date, 'now', () => now + 3_600_000);
    assert.equal(await t.thumbnailOf('v1', 1), bare);
    assert.equal(drawn.length, 3, 'and again later');

    drawn = [];
    writeFileSync(join(t.cwd, 'site', 'b.html'), 'one');
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v2', 1), bare);
    writeFileSync(join(t.cwd, 'site', 'b.html'), 'two');
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    for (let i = 0; i < 3; i += 1) assert.equal(await t.thumbnailOf('v2', 2), undefined);
    assert.deepEqual(drawn, ['one', 'two']);
  } finally {
    await t.cleanup();
  }
});

test('a card that asks while its picture is being taken waits for that one; the tab closing ends the wait', async () => {
  let asked = 0;
  let arrive;
  const t = setup({
    thumbnail: async () => null,
    thumbnailOffscreen: (_sessionId, _tab, _files, signal) => {
      asked += 1;
      return new Promise((resolve) => {
        arrive = resolve;
        signal.addEventListener('abort', () => resolve(null), { once: true });
      });
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    const waiting = Promise.all([t.thumbnailOf('v1', 1), t.thumbnailOf('v1', 1)]);
    await waitUntil(() => arrive, 'the render to start');
    arrive(png('ONE'));
    assert.deepEqual(await waiting, [dataUrl('ONE'), dataUrl('ONE')]);
    assert.equal(asked, 1);
    arrive = undefined;
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    const closing = t.thumbnailOf('v2', 1);
    await waitUntil(() => arrive, 'the second render to start');
    await t.service.command({ sessionId: SESSION, tabId: 'v2', action: 'close' });
    assert.equal(await closing, undefined);
  } finally {
    await t.cleanup();
  }
});

test("a turn's end never waits for a running drawing, and its pictures come before the drawings that wait", async () => {
  const drawn = [];
  const gates = new Map();
  let gated = true;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(sessionId, _tab, files) {
      const text = `${sessionId}:${files.map((file) => readFileSync(file, 'utf8')).join()}`;
      drawn.push(text);
      if (gated) await new Promise((resolve) => gates.set(text, resolve));
      return png(text);
    },
  });
  const other = (action, input) => t.service.execute({ sessionId: 's2', cwd: t.cwd, action, input });
  const page = join(t.cwd, 'site', 'a.html');
  try {
    // An idle conversation's page has three versions, and its cards ask for the first two.
    for (const text of ['one', 'two', 'three']) {
      writeFileSync(page, text);
      await other('open', { targets: ['site/a.html'] });
    }
    await t.service.settled();
    const ask = (version) => t.service.command({ sessionId: 's2', tabId: 'v1', action: 'thumbnail', version });
    const asked = [ask(1)];
    await waitUntil(() => gates.has('s2:one'), 'the first drawing to start');
    asked.push(ask(2));

    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/b.html'] });
    mock.timers.enable({ apis: ['setTimeout'] });
    // The turn's time never passes: only an end that waits for nothing gets here.
    await t.service.setTurnActive(SESSION, false);
    mock.timers.reset();
    assert.equal(t.shownTabs()[0].thumbnail, undefined);
    assert.deepEqual(drawn, ['s2:one'], 'one render at a time');

    gated = false;
    gates.get('s2:one')();
    await Promise.all(asked);
    await t.service.settled();
    assert.deepEqual(drawn, ['s2:one', 's1:<h1>b</h1>', 's2:two']);
    const own = t.events.filter((event) => !event.held && event.sessionId === SESSION).at(-1).state.tabs[0];
    assert.equal(own.thumbnail, dataUrl('s1:<h1>b</h1>'));
    assert.deepEqual(
      (await Promise.all(asked)).map((answer) => answer.thumbnail),
      [dataUrl('s2:one'), dataUrl('s2:two')]
    );
  } finally {
    mock.timers.reset();
    await t.cleanup();
  }
});

test('a document still being converted holds up no other picture, and gets its own once converted', async () => {
  const base = { page: async () => png('P'), document: async () => png('D'), readFile: async () => png('R') };
  let finish;
  const converting = new Promise((resolve) => (finish = resolve));
  const renderers = thumbnailRenderers(
    { ...base, mermaidSource: async () => '', documentPages: () => converting },
    new AbortController().signal,
    { documentLimitMs: 10 }
  );
  const stopped = await renderers.documentPages('/p/slow.docx', [1]).then(assert.fail, (error) => error);
  assert.ok(stopped instanceof DocumentConverting);

  let ready = false;
  const drawn = [];
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, tab) {
      drawn.push(tab.id);
      return tab.id === 'v1' && !ready ? { png: null, converting: stopped.converted } : png(tab.id);
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    const slow = t.thumbnailOf('v1', 1);
    await waitUntil(() => drawn.length === 1, 'the document to be asked for');
    assert.equal(await t.thumbnailOf('v2', 1), dataUrl('v2'));
    ready = true;
    finish({ pageCount: 1, pages: [] });
    assert.equal(await slow, dataUrl('v1'));
    assert.deepEqual(drawn, ['v1', 'v2', 'v1']);
  } finally {
    await t.cleanup();
  }
});

test('a document whose conversion fails after the limit is not converted over and over', async () => {
  let asked = 0;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen() {
      asked += 1;
      assert.ok(asked < 3);
      return { png: null, converting: Promise.resolve(false) };
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.equal(await t.thumbnailOf('v1', 1), undefined);
    assert.equal(await t.thumbnailOf('v1', 1), undefined);
    assert.equal(asked, 1);
  } finally {
    await t.cleanup();
  }
});

test('a page drawn without the network it may use is shown, but never kept as its version', async () => {
  let network = false;
  const drawn = [];
  let reading = 0;
  const { readFile } = fsp;
  fsp.readFile = async function (path, ...rest) {
    if (!/\.png$/.test(String(path))) return readFile.call(this, path, ...rest);
    reading += 1;
    try {
      return await readFile.call(this, path, ...rest);
    } finally {
      reading -= 1;
    }
  };
  syncBuiltinESMExports();
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, _tab, files) {
      const text = readFileSync(files[0], 'utf8');
      drawn.push(text);
      // Every ask has read the kept pictures first: both asks below meet one drawing.
      await waitUntil(() => reading === 0, 'every ask to read the kept pictures');
      await new Promise((resolve) => setImmediate(resolve));
      return network ? png(`NET ${text}`) : { png: png(`BARE ${text}`), provisional: true, offline: true };
    },
  });
  const saved = () => readdirSync(t.versions, { recursive: true }).filter((name) => String(name).endsWith('.png'));
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    const answer = () => t.service.command({ sessionId: SESSION, tabId: 'v1', action: 'thumbnail', version: 1 });
    const bare = { thumbnail: dataUrl('BARE <h1>one</h1>'), thumbnailOffline: true };
    assert.deepEqual(await Promise.all([answer(), answer()]), [bare, bare], 'the current version');
    assert.equal(drawn.length, 1);
    assert.equal(t.shownTabs()[0].thumbnailOffline, true);
    assert.deepEqual(await answer(), bare);
    assert.equal(drawn.length, 2, 'drawn again for a card that asks again');
    writeFileSync(join(t.cwd, 'site', 'a.html'), 'two');
    await t.run('open', { targets: ['site/a.html'] });
    await t.service.settled();
    assert.deepEqual(await answer(), bare, 'an earlier one');
    await t.service.settled();
    assert.deepEqual(saved(), []);

    network = true;
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('NET <h1>one</h1>'));
    await t.service.settled();
    assert.equal(saved().length, 1);
    drawn.length = 0;
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('NET <h1>one</h1>'));
    assert.deepEqual(drawn, [], 'kept now');
  } finally {
    fsp.readFile = readFile;
    syncBuiltinESMExports();
    await t.cleanup();
  }
});

test('a card of a conversation released from memory before its picture was taken still gets it', async (context) => {
  const warned = context.mock.method(console, 'warn', () => {});
  const drawn = [];
  let ready = false;
  const t = setup({
    thumbnail: async () => null,
    async thumbnailOffscreen(_sessionId, tab) {
      drawn.push(`${tab.id}:${tab.panes[0].inline.source}`);
      return ready && tab.id === 'v1' ? png('DIAGRAM') : null;
    },
  });
  const reasons = () => warned.mock.calls.map((call) => String(call.arguments[0]));
  try {
    // The window is hidden: the conversation is released as soon as its turn ends.
    await t.service.setShownSessions([]);
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { content: { kind: 'mermaid', source: 'graph TD; A-->B' } });
    await t.run('open', { content: { kind: 'svg', source: '<svg/>' }, newTab: true });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();
    assert.equal(t.service.tabView(SESSION, 'v1'), null, 'released');

    ready = true;
    drawn.length = 0;
    warned.mock.resetCalls();
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('DIAGRAM'));
    assert.equal(await t.thumbnailOf('v1', 1), dataUrl('DIAGRAM'));
    assert.deepEqual(drawn, ['v1:graph TD; A-->B'], 'drawn once, from its source');
    assert.equal(t.service.tabView(SESSION, 'v1'), null, 'released again');
    assert.deepEqual(reasons(), []);

    assert.equal(await t.thumbnailOf('v2', 1), undefined);
    assert.equal(await t.thumbnailOf('v2', 1), undefined);
    assert.deepEqual(drawn.slice(1), ['v2:<svg/>'], 'what cannot be drawn is not drawn again');
    assert.equal(reasons().length, 1);
    assert.match(reasons()[0], /card picture failed: v2 \(svg\)/);
    assert.equal(await t.thumbnailOf('v9', 1), undefined);
  } finally {
    await t.cleanup();
  }
});

/** `setup` with a hidden window: every conversation is released once nothing works on it. `awake`: those with a watched
 *  file (one page each, named after it); `restores`: how often one was brought back to memory. */
async function setupReleased(thumbnailOffscreen) {
  const watched = new Map();
  const state = { restores: 0, mostAwake: 0 };
  const t = setup({
    thumbnail: async () => null,
    thumbnailOffscreen,
    watch(path) {
      const name = String(path).replace(/^.*[\\/]/, '');
      if (!watched.get(name)) state.restores += 1;
      watched.set(name, (watched.get(name) ?? 0) + 1);
      state.mostAwake = Math.max(state.mostAwake, awake().length);
      return () => watched.set(name, watched.get(name) - 1);
    },
  });
  const awake = () => [...watched].filter(([, count]) => count > 0).map(([name]) => name);
  await t.service.setShownSessions([]);
  const open = async (sessionId, name, text) => {
    writeFileSync(join(t.cwd, 'site', name), text);
    await t.service.execute({ sessionId, cwd: t.cwd, action: 'open', input: { targets: [`site/${name}`] } });
    await t.service.settled();
  };
  const ask = (sessionId, tabId, version) => t.service.command({ sessionId, tabId, action: 'thumbnail', version });
  return { ...t, state, awake, open, ask };
}

test('what could not be drawn is remembered while its conversation is released', async (context) => {
  context.mock.method(console, 'warn', () => {});
  const drawn = [];
  const t = await setupReleased(async (_sessionId, _tab, files) => {
    const text = readFileSync(files[0], 'utf8');
    drawn.push(text);
    if (text === 'slow') throw new Error('the page took too long to render for the export');
    return { png: null, reason: 'only the panel can draw this tab', lasting: true };
  });
  try {
    await t.open(SESSION, 'a.html', 'one');
    await t.open(SESSION, 'a.html', 'slow');
    await t.open(SESSION, 'a.html', 'three');
    const askAll = async () => {
      for (const version of [1, 2, 3]) assert.deepEqual(await t.ask(SESSION, 'v1', version), {});
    };
    await askAll();
    assert.deepEqual(drawn, ['one', 'slow', 'three']);
    assert.deepEqual(t.awake(), []);

    t.state.restores = 0;
    drawn.length = 0;
    await askAll();
    assert.deepEqual([drawn, t.state.restores], [[], 0]);

    const now = Date.now();
    context.mock.method(Date, 'now', () => now + 3_600_000);
    await askAll();
    await askAll();
    assert.deepEqual([drawn, t.state.restores], [['slow'], 1], 'only what can pass is tried again, once');
  } finally {
    await t.cleanup();
  }
});

test('one released conversation at a time is restored for a picture, and only while it is drawn', async () => {
  const started = [];
  let finish;
  const t = await setupReleased(async (sessionId) => {
    started.push([sessionId, t.awake()]);
    await new Promise((resolve) => (finish = resolve));
    return png(sessionId);
  });
  const step = async (count) => {
    await waitUntil(() => started.length === count, `drawing ${count}`);
    finish();
  };
  try {
    for (const name of ['a', 'b', 'c']) await t.open(name, `${name}.html`, name);
    // Another conversation, open on a phone, has the one render.
    await t.service.setShownSessions(['live']);
    await t.service.execute({
      sessionId: 'live',
      cwd: t.cwd,
      action: 'open',
      input: { content: { kind: 'svg', source: '<svg/>' } },
    });
    const live = t.ask('live', 'v1', 1);
    await waitUntil(() => started.length === 1, 'the live drawing');
    t.state.mostAwake = 0;
    t.state.restores = 0;
    const asks = ['a', 'b', 'c', 'a'].map((name) => t.ask(name, 'v1', 1));
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(t.state.restores, 0, 'none waits in memory for its turn');
    for (const count of [1, 2, 3, 4]) await step(count);
    assert.deepEqual(
      (await Promise.all([live, ...asks])).map((answer) => answer.thumbnail),
      ['live', 'a', 'b', 'c', 'a'].map(dataUrl)
    );
    assert.deepEqual(started.slice(1).sort(), [
      ['a', ['a.html']],
      ['b', ['b.html']],
      ['c', ['c.html']],
    ]);
    assert.deepEqual([t.state.mostAwake, t.awake()], [1, []]);
  } finally {
    await t.cleanup();
  }
});

test('a released conversation does not wait in memory for a document still being converted', async (context) => {
  const warned = context.mock.method(console, 'warn', () => {});
  let convert;
  const converting = new Promise((resolve) => (convert = resolve));
  let asked = 0;
  const t = await setupReleased(async (sessionId) => {
    if (sessionId === 'other') return png('OTHER');
    asked += 1;
    return { png: null, converting };
  });
  try {
    await t.open(SESSION, 'a.html', 'a');
    await t.open('other', 'b.html', 'b');
    const slow = t.ask(SESSION, 'v1', 1);
    await waitUntil(() => asked === 1, 'the document to be asked for');
    assert.equal((await t.ask('other', 'v1', 1)).thumbnail, dataUrl('OTHER'));
    assert.deepEqual(t.awake(), []);
    convert(false);
    assert.deepEqual(await slow, {});
    assert.deepEqual(await t.ask(SESSION, 'v1', 1), {});
    assert.equal(asked, 1);
    assert.equal(warned.mock.callCount(), 1);
  } finally {
    await t.cleanup();
  }
});

test('pictures drawn without their network stay in the state of a released conversation, drawn again later', async (context) => {
  const drawn = [];
  const t = await setupReleased(async (_sessionId, tab) => {
    drawn.push(tab.id);
    return { png: png(`BARE-${tab.id}`), offline: true };
  });
  const bare = (tabId) => ({ thumbnail: dataUrl(`BARE-${tabId}`), thumbnailOffline: true });
  try {
    await t.open(SESSION, 'a.html', 'a');
    await t.open(SESSION, 'b.html', 'b');
    for (const tabId of ['v1', 'v2', 'v1', 'v2']) assert.deepEqual(await t.ask(SESSION, tabId, 1), bare(tabId));
    assert.deepEqual(drawn, ['v1', 'v2']);
    // A card whose picture went missing from the state asks again: two of them would keep each other drawing.
    assert.deepEqual(
      t.shownTabs().map((tab) => tab.thumbnail),
      [bare('v1').thumbnail, bare('v2').thumbnail]
    );
    const now = Date.now();
    context.mock.method(Date, 'now', () => now + 3_600_000);
    assert.deepEqual(await t.ask(SESSION, 'v1', 1), bare('v1'));
    assert.deepEqual(drawn, ['v1', 'v2', 'v1']);
  } finally {
    await t.cleanup();
  }
});

test('a conversation shown again with its side panel closed draws the active tab too', async () => {
  const t = setup({
    thumbnail: async () => null,
    thumbnailOffscreen: async (_sessionId, tab) => png(`OFF-${tab.id}`),
  });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.settled();
    await t.service.setShownSessions([SESSION]);
    await t.service.settled();
    assert.deepEqual(
      t.shownTabs().map((tab) => tab.thumbnail),
      [dataUrl('OFF-v1'), dataUrl('OFF-v2')]
    );
  } finally {
    await t.cleanup();
  }
});
