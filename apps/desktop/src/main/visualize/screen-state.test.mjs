import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { JSDOM } from 'jsdom';

import { clearScreenSessions, reportScreenSessions } from '../screen-sessions.ts';
import { desktopScreenState, windowShowing } from './host-frames.ts';
import { createCoreLocalPages, setCoreLocalPages } from '../core-local-pages.ts';
import { localPageUrl, pageAssetType } from './test-fixtures/page-server-stand-in.ts';
import { createDesktopVisualize } from './host.ts';
import { createVisualizeService } from './service.ts';

// The core page server stands behind coreLocalPages(); here the visualize tests' stand-in answers the same calls.
setCoreLocalPages(
  createCoreLocalPages(async (name, [root, rel, third]) => {
    if (name === 'localPageUrlIn') return localPageUrl(root, rel);
    if (name === 'localPageAssetType') return pageAssetType(root, rel, third);
    if (name === 'localPageVirtualIn') return 'http://127.0.0.1:1/__virtual/index.html';
    throw new Error(`unexpected core call ${name}`);
  })
);

const TAB = { id: 'v1' };

/** A main window whose panel renderer is a jsdom document; `state` steers it. */
function fakeWindow() {
  const state = { minimized: false, shown: true, focused: true, covered: false, bodyAbsent: false, queries: [] };
  const renderer = new JSDOM(
    `<div data-visualize-body data-visualize-session="s1" data-visualize-tab="v1"><iframe></iframe></div>
     <div id="overlay"></div>`,
    { runScripts: 'outside-only' }
  );
  const { document } = renderer.window;
  const body = document.querySelector('[data-visualize-body]');
  body.getBoundingClientRect = () => ({ left: 10, top: 10, width: 400, height: 300 });
  document.elementFromPoint = () => (state.covered ? document.getElementById('overlay') : body.firstElementChild);
  const events = [];
  const window = {
    isDestroyed: () => false,
    isMinimized: () => state.minimized,
    isVisible: () => state.shown,
    isFocused: () => state.focused,
    webContents: Object.assign(new EventEmitter(), {
      isDestroyed: () => false,
      session: { webRequest: { onBeforeRequest() {}, onCompleted() {}, onErrorOccurred() {} } },
      executeJavaScript: async (script) => {
        state.queries.push(script.includes('elementFromPoint') ? 'hit' : 'rect');
        // The body went away right after the rect was read (no retry wait, unlike an absent body).
        if (state.vanishes && script.includes('elementFromPoint')) return null;
        body.hidden = state.bodyAbsent;
        return renderer.window.eval(script);
      },
      send: (_channel, event) => events.push(event),
      getZoomFactor: () => 1,
      capturePage: async () => ({ isEmpty: () => true }),
      mainFrame: { parent: null, url: 'app://index.html', isDestroyed: () => false, framesInSubtree: [] },
    }),
  };
  return { window, state };
}

/** Drives `action` under mocked `setTimeout` by advancing straight to each scheduled timer until `action` settles. */
async function driveRetries(t, action) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const mockedSetTimeout = globalThis.setTimeout;
  const mockedClearTimeout = globalThis.clearTimeout;
  let now = 0;
  const pending = new Map();
  let wake = null;
  const notify = () => {
    const fn = wake;
    wake = null;
    fn?.();
  };
  globalThis.setTimeout = (fn, delay = 0, ...args) => {
    const ms = Math.max(0, Number(delay) || 0);
    let id;
    id = mockedSetTimeout(
      (...cbArgs) => {
        pending.delete(id);
        return fn(...cbArgs);
      },
      ms,
      ...args
    );
    pending.set(id, now + ms);
    notify();
    return id;
  };
  globalThis.clearTimeout = (id) => {
    // The mock clears by queue position: a timer of an earlier run would take one of this run's with it.
    if (pending.delete(id)) mockedClearTimeout(id);
  };
  try {
    let settled = false;
    let value;
    let rejection;
    const promise = Promise.resolve()
      .then(action)
      .then(
        (res) => {
          settled = true;
          value = res;
        },
        (err) => {
          settled = true;
          rejection = err;
        }
      );
    for (let step = 0; !settled && step < 200; step += 1) {
      await new Promise((resolve) => setImmediate(resolve));
      if (settled) break;
      if (pending.size === 0) {
        await Promise.race([
          promise,
          new Promise((resolve) => {
            wake = resolve;
          }),
        ]);
        if (settled) break;
        await new Promise((resolve) => setImmediate(resolve));
        if (settled) break;
      }
      if (pending.size > 0) {
        let nextDue = Infinity;
        for (const due of pending.values()) if (due < nextDue) nextDue = due;
        const delta = Math.max(0, nextDue - now);
        now += delta;
        t.mock.timers.tick(delta);
      }
    }
    await promise;
    if (rejection !== undefined) throw rejection;
    return value;
  } finally {
    globalThis.setTimeout = mockedSetTimeout;
    globalThis.clearTimeout = mockedClearTimeout;
    t.mock.timers.reset();
  }
}

test('desktopScreenState tells focused from unfocused, covered, and hidden windows or tabs', async (t) => {
  const { window, state } = fakeWindow();
  const screen = () => driveRetries(t, () => desktopScreenState(window, 's1', TAB));

  assert.equal(await screen(), 'visible', 'in front with the body uncovered');
  assert.deepEqual(state.queries, ['rect', 'hit'], 'the hit-test is its own query after the rect');

  state.focused = false;
  assert.equal(await screen(), 'background', 'drawn uncovered, but another app has the focus');

  state.covered = true;
  assert.equal(await screen(), 'covered', 'an overlay is the topmost element over the body');
  state.focused = true;
  assert.equal(await screen(), 'covered', 'covered whether or not the window is focused');
  state.covered = false;

  state.minimized = true;
  assert.equal(await screen(), 'hidden', 'minimized');
  state.minimized = false;
  state.shown = false;
  assert.equal(await screen(), 'hidden', 'hidden');
  state.shown = true;
  assert.equal(await screen(), 'visible');

  // The body is not drawn at all (panel closed / session not shown): the rect query finds nothing.
  state.bodyAbsent = true;
  state.queries.length = 0;
  assert.equal(await screen(), 'hidden');
  assert.ok(!state.queries.includes('hit'), 'no hit-test for a body that is not there');

  // The body went away between the rect and the hit-test.
  state.bodyAbsent = false;
  state.vanishes = true;
  assert.equal(await screen(), 'hidden');
});

test('desktopScreenState tells a panel on screen showing another tab from one that is not shown', async (t) => {
  const { window, state } = fakeWindow();
  // v1 is the panel's displayed tab; the open was of v2. The wait for v2 to
  // appear runs on fake time.
  const found = await driveRetries(t, () => desktopScreenState(window, 's1', { id: 'v2' }));
  assert.equal(found, 'other-tab');
  state.minimized = true;
  assert.equal(await desktopScreenState(window, 's1', { id: 'v2' }), 'hidden', 'a minimized window shows nothing');
});

test('a tab is looked for in the window that shows it, before the one its panel stands in', async () => {
  const main = fakeWindow();
  const apart = fakeWindow();
  const showing = (tabId) => windowShowing(main.window, [apart.window], 's1', tabId);
  main.state.bodyAbsent = true;
  assert.equal(await showing('v1'), apart.window);
  assert.equal(await showing('v2'), apart.window, 'its panel is there, on another tab');
  Object.assign(main.state, { bodyAbsent: false });
  apart.state.bodyAbsent = true;
  assert.equal(await showing('v1'), main.window);
  main.state.bodyAbsent = true;
  assert.equal(await showing('v1'), main.window, 'nowhere: the main window answers for it');
});

test('a held open asks the window and the sessions its renderer paints whether the user can reach it', async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-screen-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  const { window, state } = fakeWindow();
  let remote = false;
  let remoteChat = '';
  const service = createDesktopVisualize({
    window: () => window,
    invokeDesktopOperation: async () => {
      throw new Error('unused');
    },
    browserAvailable: () => true,
    remoteViewing: async () => remote,
    remoteConversation: async (sessionId) => remoteChat === sessionId,
  });
  const open = async () =>
    (await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } })).text;
  try {
    await service.setTurnActive('s1', true);
    reportScreenSessions(window, ['other']);
    assert.match(await open(), /but this session is not open in the Mixdog window/);
    const onPhone = /as tab v1; the user has this conversation open on a paired device \(a phone\), where the tab is/;
    remoteChat = 's2';
    assert.match(await open(), /but this session is not open in the Mixdog window/, 'the phone shows another one');
    remoteChat = 's1';
    assert.match(await open(), onPhone, 'the window shows another conversation, the phone this one');
    state.minimized = true;
    assert.match(await open(), onPhone, 'the window is minimized');
    state.minimized = false;
    remoteChat = '';
    reportScreenSessions(window, ['other', 's1']);
    assert.match(await open(), /as tab v1; the side panel shows it when this turn ends \(/);
    state.focused = false;
    assert.match(await open(), /the Mixdog window is in the background/);
    state.minimized = true;
    assert.match(await open(), /the Mixdog window is minimized or hidden/);
    remote = true;
    assert.match(await open(), /the side panel shows it when this turn ends \(/, 'a paired device shows it');
  } finally {
    clearScreenSessions(window);
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

test('a held open is reachable in the window of its conversation, and while another window of the app is in front', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-screen-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  const main = fakeWindow();
  const apart = fakeWindow();
  apart.state.bodyAbsent = true;
  let browserInFront = false;
  const service = createDesktopVisualize({
    window: () => main.window,
    separateWindows: () => [apart.window],
    appInFront: () => main.state.focused || apart.state.focused || browserInFront,
    invokeDesktopOperation: async () => {
      throw new Error('unused');
    },
    browserAvailable: () => true,
  });
  t.after(() => {
    clearScreenSessions(main.window);
    clearScreenSessions(apart.window);
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  });
  const open = async () =>
    (await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } })).text;
  const shown = /the side panel shows it when this turn ends \(/;
  await service.setTurnActive('s1', true);
  reportScreenSessions(apart.window, ['s1']);
  main.state.minimized = true;
  assert.match(await open(), shown, 'the conversation in its window, the main one minimized');
  apart.state.focused = false;
  main.state.focused = false;
  assert.match(await open(), /the Mixdog window is in the background/);
  browserInFront = true;
  assert.match(await open(), shown, 'beside the browser in front');
  reportScreenSessions(apart.window, ['other']);
  assert.match(await open(), /this session is not open in the Mixdog window/);
});

test('open names what stands between the tab and the user, per screen state', async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-screen-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  let screen = 'visible';
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `fake://${target.kind}/${target.label}`,
    publish() {},
    watch: () => () => {},
    capture: async () => Buffer.from('PNG'),
    delay: async () => {},
    reloadDebounceMs: 5,
    onScreen: async () => screen,
  });
  const open = async () =>
    (await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } })).text;
  try {
    assert.match(await open(), /^Showing site\/index\.html \(html\) in the side panel as tab v1\./);
    screen = 'background';
    const background = await open();
    assert.match(
      background,
      /^Opened site\/index\.html \(html\) in the side panel as tab v1, but the Mixdog window is in the background/
    );
    assert.match(background, /another app has the focus/);
    screen = 'covered';
    const covered = await open();
    assert.match(
      covered,
      /^Opened site\/index\.html \(html\) in the side panel as tab v1, but something in the Mixdog window covers the panel/
    );
    assert.match(covered, /a dialog, Settings or another overlay/);
    screen = 'hidden';
    const hidden = await open();
    assert.match(hidden, /^Opened site\/index\.html \(html\) as tab v1, but it is not on screen/);
    assert.match(hidden, /minimized or hidden, or the session is not shown/);
    for (const text of [background, covered, hidden]) assert.doesNotMatch(text, /Showing/);
  } finally {
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});

test('a paired remote device viewing the session makes every non-visible desktop state visible', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-screen-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  const { window, state } = fakeWindow();
  let remote = false;
  const service = createDesktopVisualize({
    window: () => window,
    invokeDesktopOperation: async () => {
      throw new Error('unused');
    },
    browserAvailable: () => true,
    remoteViewing: async (sessionId) => remote && sessionId === 's1',
  });
  const open = async () =>
    (
      await driveRetries(t, () =>
        service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } })
      )
    ).text;
  const desktopStates = {
    background: () => {
      state.focused = false;
    },
    covered: () => {
      state.covered = true;
    },
    minimized: () => {
      state.minimized = true;
    },
    hidden: () => {
      state.shown = false;
    },
    'missing body': () => {
      state.vanishes = true;
    },
  };
  const reset = () =>
    Object.assign(state, { minimized: false, shown: true, focused: true, covered: false, vanishes: false });
  try {
    assert.match(await open(), /^Showing /, 'the desktop alone, in front');
    for (const [name, apply] of Object.entries(desktopStates)) {
      reset();
      apply();
      remote = false;
      assert.doesNotMatch(await open(), /^Showing /, `${name}: the desktop alone cannot be seen`);
      remote = true;
      assert.match(await open(), /^Showing /, `${name}: the remote device sees it`);
    }
    // Another session's remote viewer does not count.
    reset();
    state.covered = true;
    remote = true;
    const other = await driveRetries(t, () =>
      service.execute({
        sessionId: 's2',
        cwd,
        action: 'open',
        input: { targets: ['site/index.html'] },
      })
    );
    assert.doesNotMatch(other.text, /^Showing /);
  } finally {
    service.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});
