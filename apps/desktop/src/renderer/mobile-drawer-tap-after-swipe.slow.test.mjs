// A sideways drag inside `touch-action: pan-y` (the app shell) leaves Chromium a fling that scrolls nothing, and the next
// tap is spent on stopping it. These run real touch input, so the browser itself decides whether a click comes.
import assert from 'node:assert/strict';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { testVirtualModules } from '../../scripts/test-virtual-modules.mjs';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const ENTRY = `
  import React, { createElement as h, use, useEffect, useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { SidebarBackdrop } from './app-root/app-backdrops.tsx';
  import { requestSetDockOpen, SET_DOCK_OPEN_EVENT } from './open-dock-tab-event.ts';
  import { SessionSidebar } from './session-sidebar.tsx';
  import { installTouchGestures } from './touch-gestures.ts';
  import { useAppShellPanels } from './use-app-shell-panels.ts';
  import { useEdgeSwipeDrawers } from './use-edge-swipe-drawers.ts';
  import { WorkbenchSidePanel } from './workbench-side-view-layout.tsx';
  // How often a touch made the window wait for its end.
  window.waits = 0;
  const listen = window.addEventListener;
  window.addEventListener = (type, listener, options) => {
    if (type === 'touchend' && options?.passive === false) waits += 1;
    listen.call(window, type, listener, options);
  };
  installTouchGestures();
  const descriptors = new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]);
  const sessions = Array.from({ length: 40 }, (_, index) => ({
    id: 's-' + index, title: 'Session ' + index, preview: '', updatedAt: 1e6 - index, activityAt: 1e6 - index,
    messageCount: 2, cwd: '', classification: 'task', projectPath: null, working: false,
  }));
  const none = async () => {};
  Object.assign(window, { commitMs: 0, opened: [], presses: [], ends: [], slides: [], menus: 0, setDock: requestSetDockOpen });
  // The shell's share of a commit, in slices React can yield between.
  function Work() {
    const end = performance.now() + window.commitMs / 40;
    while (performance.now() < end);
    return null;
  }
  // Holds the commit of an open back for as long as the promise is pending.
  function Gate({ sidebarOpen }) {
    if (sidebarOpen && window.commitGate) use(window.commitGate);
    return null;
  }
  const box = (top) => ({ position: 'absolute', left: 100, top, width: 200, height: 40 });
  function Dock() {
    const [open, setOpen] = useState(false);
    useEffect(() => {
      const set = (event) => setOpen(event.detail.open);
      window.addEventListener(SET_DOCK_OPEN_EVENT, set);
      return () => window.removeEventListener(SET_DOCK_OPEN_EVENT, set);
    }, []);
    const toggled = (event) => window.opened.push(event.target.id + ':' + event.target.checked);
    return h('div', { className: 'pane-side-dock', 'data-open': String(open) },
      h('button', { id: 'button', type: 'button', style: box(100), onClick: () => window.opened.push('button') }, 'file'),
      h('input', { id: 'checkbox', type: 'checkbox', style: box(150), onChange: toggled }),
      h('label', { id: 'label', style: box(200) }, 'label', h('input', { id: 'labelled', type: 'checkbox', onChange: toggled })),
      h('select', { id: 'select', style: box(250) }, h('option', null, 'one'), h('option', null, 'two')),
      h('input', { id: 'text', style: box(300) }),
      h('input', { id: 'file', type: 'file', style: box(350) }),
      h('button', {
        id: 'trusted', type: 'button', style: box(400), 'data-trusted-click': '',
        onClick: (event) => window.opened.push('trusted:' + event.nativeEvent.isTrusted),
      }, 'pin'));
  }
  function Shell() {
    const { sidebarOpen, sidebarMotion, openSidebar, applySidebarOpen } = useAppShellPanels('pane');
    useEdgeSwipeDrawers({ sidebarOpen, openSidebar, applySidebarOpen });
    const [selection, select] = useState({ kind: 'new' });
    window.apply = applySidebarOpen;
    return h('div', { className: 'app-shell' },
      h('div', { className: 'sidebar-drawer-frame', 'data-state': sidebarOpen ? 'open' : 'closed', 'data-motion': sidebarMotion },
        h('nav', { className: 'activity-rail' }),
        h(WorkbenchSidePanel, {
          side: 'left', open: sidebarOpen, groups: [['sessions']], activeRoot: 'sessions', descriptors, hiddenKey: '',
          onSelect() {},
          renderView: (id, active) => h(SessionSidebar, {
            open: active, sessions, sessionsReady: true, selection, onNewTask() {},
            onResumeSession: (id) => { window.opened.push(id); select({ kind: 'session', id }); },
            onRenameSession: none, onDeleteSession: none,
            onArchiveSession: async (id) => { window.opened.push('archive:' + id); },
            onFavoriteSession: async (id) => { window.opened.push('favorite:' + id); },
          }),
        })),
      h(SidebarBackdrop, { open: sidebarOpen, onClose: () => { window.opened.push('scrim'); applySidebarOpen(false); } }),
      h('main', { style: { position: 'absolute', inset: 0 } },
        h('div', { id: 'elsewhere', 'data-no-edge-swipe': '', style: { height: 200 } }, 'its own drags'),
        h('button', { id: 'chat', type: 'button', style: { width: '100%', height: 200 }, onClick: () => window.opened.push('chat') }, 'chat')),
      h(Dock),
      Array.from({ length: 40 }, (_, index) => h(Work, { key: index, sidebarOpen })),
      h(Gate, { sidebarOpen }));
  }
  createRoot(document.getElementById('root')).render(h(Shell));
  window.frameEl = () => document.querySelector('.sidebar-drawer-frame');
  window.dockEl = () => document.querySelector('.pane-side-dock');
  window.rowAt = (x, y) => document.elementFromPoint(x, y)?.closest('.session-row')?.dataset.sessionId ?? null;
  for (const type of ['transitionrun', 'transitionend'])
    document.addEventListener(type, (event) => {
      if (event.propertyName === 'transform' && [frameEl(), dockEl()].includes(event.target)) slides.push(type);
    });
  document.addEventListener('contextmenu', () => { menus += 1; });
  // What each finger came down on, and where the drawer was in its opening then.
  document.addEventListener('touchstart', (event) => presses.push({
    row: event.target.closest('.session-row')?.dataset.sessionId ?? null,
    scrim: event.target.matches('.sidebar-backdrop'),
    drawer: frameEl().contains(event.target),
    sliding: slides.at(-1) === 'transitionrun',
    held: frameEl().hasAttribute('data-drawer-live'),
    committed: frameEl().dataset.state === 'open',
  }), true);
  // Whether anything cancelled each touch's end, read once its dispatch is over.
  document.addEventListener('touchend', (event) => setTimeout(() => ends.push(event.defaultPrevented)), true);
`;

const motion = (value) => `html[data-mixdog-mobile-tabs] { --mx-sheet-motion: ${value}; }`;
/** A slide no test outlasts: it is over when `endSlide` says so. */
const HELD_SLIDE = motion('600s linear');
const HTML =
  '<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>';

let assets;
async function launch(t, { css = '', userAgent = '' } = {}) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = Object.fromEntries(
    ['.woff', '.woff2', '.ttf', '.svg', '.jpg', '.png'].map((extension) => [extension, 'dataurl'])
  );
  assets ??= Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'mobile-drawer-tap-after-swipe.css',
      bundle: true,
      write: false,
      loader,
    }),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
      loader: { ...loader, '.css': 'empty' },
      // The sidebar's lazy chunks (the editor among them) stay out of the bundle.
      plugins: [
        testVirtualModules,
        {
          name: 'no-lazy-chunks',
          setup(builder) {
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
            );
          },
        },
      ],
    }),
  ]);
  const [styles, script] = await assets;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
  if (userAgent) await page.setUserAgent({ userAgent });
  // A real origin: the session sidebar keeps its list preferences in localStorage.
  await page.setRequestInterception(true);
  page.on('request', (request) => request.respond({ contentType: 'text/html', body: HTML }));
  await page.goto('http://drawer.test/');
  // No page to go back to: an edge drag is never taken as the browser's back swipe.
  const cdp = await page.createCDPSession();
  await cdp.send('Page.resetNavigationHistory');
  await page.addStyleTag({ content: styles.outputFiles[0].text + css });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  await page.waitForSelector('.sidebar-drawer-frame .session-row');
  const finger = (type, x, y, timestamp) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y }], timestamp });
  /** A quick drag, lifted while it still moves; `still`: once it stopped, which leaves no fling. The page
   *  times it with its own clock, so one meant to move a sheet has to pass half of that sheet's width: a
   *  slow machine turns any drag into a slow one, and distance alone then decides. */
  const drag = async (from, to, { still = false } = {}) => {
    let timestamp = Date.now() / 1000;
    await finger('touchStart', ...from, timestamp);
    for (let step = 1; step <= 6; step += 1) {
      timestamp += 0.016;
      await delay(16);
      const [x, y] = [0, 1].map((axis) => from[axis] + ((to[axis] - from[axis]) * step) / 6);
      await finger('touchMove', x, y, timestamp);
    }
    if (still) {
      timestamp += 0.2;
      await delay(200);
      await finger('touchMove', ...to, timestamp);
    }
    await finger('touchEnd', 0, 0, timestamp + 0.008);
  };
  /** The window's touchend listeners that can hold a fling for the main thread. */
  const blocking = async () => {
    const { result } = await cdp.send('Runtime.evaluate', { expression: 'window' });
    const { listeners } = await cdp.send('DOMDebugger.getEventListeners', { objectId: result.objectId });
    return listeners.filter((listener) => listener.type === 'touchend' && !listener.passive).length;
  };
  return {
    page,
    finger,
    drag,
    blocking,
    openDrawer: () => drag([4, 400], [280, 400]),
    drawerAtRest: () => page.waitForFunction(() => slides.at(-1) === 'transitionend'),
    endSlide: () =>
      page.evaluate(() => {
        for (const animation of frameEl().getAnimations()) animation.finish();
      }),
    opened: () => page.evaluate(() => opened),
    /** Two frames on: whatever the last touch was going to do has been done. */
    settled: () =>
      page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))),
  };
}

/** Taps a session row on screen; the press as the page saw it, once a session opened. */
async function tapRow({ page, opened, settled }) {
  await page.touchscreen.tap(150, 400);
  const press = await page.evaluate(() => presses.at(-1));
  assert.ok(press.row, 'the finger came down on a session row');
  await page.waitForFunction(() => window.opened.length > 0);
  await settled();
  assert.deepEqual(await opened(), [press.row], 'the first tap opened that session, once');
  return press;
}

test('a row tapped while the swiped-open drawer still glides opens its session', async (t) => {
  const view = await launch(t, { css: HELD_SLIDE });
  await view.openDrawer();
  await view.page.waitForFunction(() => slides.includes('transitionrun'));
  assert.equal((await tapRow(view)).sliding, true);
});

test('a finger finds the star and Archive on the selected session alone: a tap at the end of any other row opens it', async (t) => {
  const { page, openDrawer, drawerAtRest, opened, settled } = await launch(t);
  await openDrawer();
  await drawerAtRest();
  const [first, second] = await page.evaluate(() => [rowAt(150, 380), rowAt(150, 420)]);
  const buttons = (id) =>
    page.$$eval(`[data-session-id="${id}"] .session-row-action`, (nodes) =>
      nodes.map((node) => {
        const { x, y, width, height } = node.getBoundingClientRect();
        return { spot: [x + width / 2, y + height / 2], shown: getComputedStyle(node).opacity };
      })
    );
  const shown = async (id) => (await buttons(id)).map((button) => button.shown);
  /** Apart, as two at once are a double tap. */
  const tap = async (id, index) => {
    const count = (await opened()).length;
    await page.touchscreen.tap(...(await buttons(id))[index].spot);
    await page.waitForFunction((before) => window.opened.length > before, {}, count);
    await delay(400);
    return (await opened()).at(-1);
  };
  assert.deepEqual(await shown(first), ['0', '0']);
  assert.equal(await tap(first, 1), first, 'where Archive is, on a row not selected');
  assert.deepEqual(await shown(first), ['1', '1'], 'it is selected now');
  // The tap left its emulated hover on the first row.
  assert.equal(await tap(second, 0), second, 'where the star is');
  assert.deepEqual(
    [await shown(first), await shown(second)],
    [
      ['0', '0'],
      ['1', '1'],
    ]
  );
  assert.equal(await tap(second, 0), `favorite:${second}`);
  assert.equal(await tap(second, 1), `archive:${second}`);
  assert.equal(await tap(first, 0), first);
  assert.equal((await opened()).length, 5, 'each tap did one thing');

  const [star] = await buttons(second);
  await page.mouse.move(...star.spot);
  await settled();
  assert.deepEqual(await shown(second), ['1', '1'], 'a mouse on the same page finds them on any row');
  await page.mouse.click(...star.spot);
  await settled();
  assert.equal((await opened()).at(-1), `favorite:${second}`);
});

test('each control of the right dock takes the tap right after its swipe, once', async (t) => {
  const { page, drag, opened, settled, blocking } = await launch(t);
  const tapAfterSwipe = async (y) => {
    await page.evaluate(() => {
      setDock(false);
      opened.length = 0;
      ends.length = 0;
      document.activeElement?.blur();
    });
    await page.waitForFunction(
      () => dockEl().dataset.open === 'false' && getComputedStyle(dockEl()).visibility === 'hidden'
    );
    await drag([380, 600], [100, 600]);
    await page.waitForFunction(() => dockEl().dataset.open === 'true');
    await page.touchscreen.tap(200, y);
    await page.waitForFunction(() => ends.length === 2);
    await settled();
    assert.equal(await blocking(), 0);
    return page.evaluate(() => ({
      opened: [...opened],
      cancelled: ends.at(-1),
      focused: document.activeElement.id,
    }));
  };
  assert.deepEqual((await tapAfterSwipe(120)).opened, ['button']);
  assert.deepEqual((await tapAfterSwipe(170)).opened, ['checkbox:true']);
  assert.deepEqual((await tapAfterSwipe(220)).opened, ['labelled:true']);
  assert.deepEqual(
    await tapAfterSwipe(270),
    { opened: [], cancelled: false, focused: 'select' },
    'left to the browser'
  );
  assert.deepEqual(await tapAfterSwipe(320), { opened: [], cancelled: false, focused: 'text' }, 'left to the browser');
  const [chooser] = await Promise.all([page.waitForFileChooser(), tapAfterSwipe(370)]);
  assert.ok(chooser, 'the file input opened its chooser');
  assert.deepEqual(await opened(), []);
});

test('a tap beside the gliding sheet acts on what was pressed, never on the row that slid under it', async (t) => {
  const { page, finger, drag, endSlide, opened, settled } = await launch(t, { css: HELD_SLIDE });
  await drag([4, 400], [180, 400]);
  await page.waitForFunction(() => slides.includes('transitionrun'));
  await finger('touchStart', 230, 400);
  const press = await page.evaluate(() => presses.at(-1));
  assert.deepEqual([press.scrim, press.sliding], [true, true], 'pressed beside the sheet');
  await endSlide();
  assert.ok(await page.evaluate(() => rowAt(230, 400)), 'a row is there now');
  await finger('touchEnd');
  await settled();
  assert.deepEqual(await opened(), [], 'neither the row nor the scrim');

  await page.waitForFunction(() => frameEl().dataset.state === 'open' && slides.at(-1) === 'transitionend');
  await drag([280, 400], [250, 400]);
  await page.touchscreen.tap(370, 400);
  await settled();
  assert.deepEqual(await opened(), ['scrim'], 'a tap that stays on the scrim closes the drawer');
});

test('a scroll flick after the swipe scrolls the list and opens nothing', async (t) => {
  const { page, drag, openDrawer, drawerAtRest, opened, settled, blocking } = await launch(t);
  await openDrawer();
  await drawerAtRest();
  await drag([150, 600], [150, 400]);
  await page.waitForFunction(
    () => document.querySelector('.session-sidebar-sessions .session-sidebar-scroll').scrollTop > 0
  );
  await settled();
  assert.deepEqual(await opened(), []);
  assert.equal(await page.evaluate(() => ends.at(-1)), false, 'its end was not cancelled');
  assert.equal(await blocking(), 0);
});
