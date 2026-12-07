import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { mock } from 'node:test';

import { waitUntil } from '../bounded-wait.mjs';
import { remoteVisualizeState, versionProducedAt } from '../../shared/visualize.ts';
import { TURN_END_THUMBNAIL_MS } from './thumbnails.ts';
import { framesShowPassword, VISIBLE_PASSWORD_SCRIPT } from './export-render.ts';
import { exportTabBytes, isThumbnailRefused, thumbnailRenderers } from './host-export-path.ts';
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
    cleanup() {
      service.dispose();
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
    t.cleanup();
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
    t.cleanup();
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
    t.cleanup();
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
  const edit = async (text) => {
    writeFileSync(join(t.cwd, 'site', 'a.html'), text);
    for (const onChange of changes) onChange();
    await new Promise((resolve) => setTimeout(resolve, 100));
  };
  try {
    // Turn A opens the page (version 1) and edits it (version 2, made by its end's reload).
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await edit('<h1>two</h1>');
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
    await edit('<h1>three</h1>');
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
    t.cleanup();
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
    t.cleanup();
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
    t.cleanup();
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
    t.cleanup();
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
    t.cleanup();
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
    await new Promise((resolve) => setTimeout(resolve, 30));
    await t.service.settled();
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>three</h1>');
    for (const onChange of changes) onChange();
    await new Promise((resolve) => setTimeout(resolve, 30));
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
    await new Promise((resolve) => setTimeout(resolve, 30));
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
    await new Promise((resolve) => setTimeout(resolve, 30));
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
    t.cleanup();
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
    await new Promise((resolve) => setTimeout(resolve, 60));
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.deepEqual(offscreenCalls, [], 'compare mode tab is never captured at turn end');
    assert.equal(await t.thumbnailOf('v1', 1), v1Before, 'kept v1 picture is never overwritten with a composite');
  } finally {
    t.cleanup();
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
    t.cleanup();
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
    t.cleanup();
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
      await new Promise((resolve) => setTimeout(resolve, 15));
      order.push(`end:${tab.id}`);
      active -= 1;
      return png(`SERIAL-${tab.id}`);
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'] });
    await t.service.setTurnActive(SESSION, false);
    await t.service.settled();

    assert.equal(maxConcurrent, 1, 'turn-end off-screen captures never run concurrently');
    assert.deepEqual(order, ['start:v1', 'end:v1', 'start:v2', 'end:v2']);
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('SERIAL-v1'));
    assert.equal(t.shownTabs()[1].thumbnail, dataUrl('SERIAL-v2'));
  } finally {
    t.cleanup();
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
    t.cleanup();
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
    await new Promise((resolve) => setTimeout(resolve, 30));
    await t.service.settled();
    assert.equal(onscreenCalls, 2, 'a new revision captures normally');
    assert.equal(t.shownTabs()[0].thumbnail, dataUrl('SAFE-NOW'));
    assert.equal(isThumbnailRefused(new Error('the page shows a password field')), false);
  } finally {
    t.cleanup();
  }
});
