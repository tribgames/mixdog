// The phone's full-screen layers over a live conversation, in the app's own components and styles: the conversation holds
// still only in frames where the layer really hides all of it.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const ENTRY = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import './bootstrap-styles.ts';
  import { CommandSurface } from './CommandSurface.tsx';
  import { installDecorativeMotionSync } from './decorative-motion-sync.ts';
  import { SET_DOCK_OPEN_EVENT } from './open-dock-tab-event.ts';
  import { PaneSideDock } from './pane-side-dock.tsx';
  import { openRemoteScreen, closeRemoteScreen } from './remote-screen-request.ts';
  import { RemoteScreenHost } from './RemoteScreenHost.tsx';
  import { SessionSearchHost } from './SessionSearchDialog.tsx';
  import { SettingsView } from './settings/SettingsView.tsx';
  import { SidebarLoadingDialog } from './sidebar-dialog.tsx';
  import { Dialog } from './ui/dialog.tsx';
  import { TextShimmer } from './transcript-primitives.tsx';
  import { useEdgeSwipeDrawers } from './use-edge-swipe-drawers.ts';
  import { UnsavedChangesDialog } from './WorkbenchOverlays.tsx';

  const h = React.createElement;
  const noop = () => {};
  // Every call answers like a capability AND is its own unsubscribe.
  const reply = () => {
    const answer = Promise.resolve({ value: {} });
    return Object.assign(() => {}, {
      then: (...handlers) => answer.then(...handlers),
      catch: (handler) => answer.catch(handler),
      finally: (handler) => answer.finally(handler),
    });
  };
  const readCapabilities = async (requests) => requests.map(() => ({ ok: true, value: {} }));
  const api = new Proxy({ readCapabilities }, { get: (own, name) => (name === 'sections' ? undefined : own[name] ?? reply) });
  window.mixdogDesktop = api;
  installDecorativeMotionSync();

  const descriptors = new Map([['routines', { id: 'routines', label: 'Profile', tooltip: 'Profile', icon: () => null }]]);
  const Dock = ({ open }) => {
    useEdgeSwipeDrawers({ sidebarOpen: false, openSidebar: noop, applySidebarOpen: noop });
    return h(PaneSideDock, {
      leafId: 'pane-1',
      entry: { open, view: 'routines', surface: '', diff: null },
      groups: [['routines']],
      descriptors,
      focused: true,
      onSelect: noop,
      onClose: noop,
      onCloseDiff: noop,
      onFocusPane: noop,
      openFileTab: noop,
      renderView: () => h('div', { id: 'dock-body', style: { height: '100%' } }, h('span', { className: 'spin', id: 'dock-spin' })),
    });
  };
  const layers = {
    settings: () => h(SettingsView, { api, open: true, onClose: noop }),
    doctor: () => h(CommandSurface, { api, surface: 'doctor', onClose: noop }),
    usage: () => h(CommandSurface, { api, surface: 'stats', onClose: noop }),
    editor: () => h(SidebarLoadingDialog, { title: 'Agent', onClose: noop }),
    dialog: () => h(Dialog, { size: 'middle', title: 'Agent', onClose: noop }),
    confirm: () => h(UnsavedChangesDialog, { title: 'a.ts', busy: false, error: '', onSave: noop, onDiscard: noop, onCancel: noop }),
  };
  const root = createRoot(document.getElementById('root'));
  window.show = (layer) => {
    if (layer === 'screen') openRemoteScreen();
    else closeRemoteScreen();
    flushSync(() =>
      root.render(
        h('div', { className: 'app-shell' },
          h('div', { className: 'pane-cell' },
            h('div', { className: 'workspace-tabs-shell' }, h('span', { className: 'spin', id: 'strip-spin' })),
            h('div', { className: 'pane-conversation-slot' },
              h('span', { className: 'spin', id: 'chat-spin' }),
              h('span', { className: 'live-activity-arcs', id: 'chat-arcs' }),
              h(TextShimmer, { text: 'Thinking about the dock', active: true })
            ),
            h(Dock, { open: layer === 'dock' })
          ),
          h(RemoteScreenHost),
          h(SessionSearchHost, { key: layer === 'search' ? 'search' : 'none', sessions: [], onOpenSession: noop }),
          layers[layer]?.()
        )
      )
    );
    if (layer === 'search') window.dispatchEvent(new Event('mixdog:open-session-search'));
  };
  window.addEventListener(SET_DOCK_OPEN_EVENT, (event) => window.show(event.detail.open ? 'dock' : ''));
  window.show('');
`;

const PROBES = `
  window.steps = 0;
  new MutationObserver((records) => { steps += records.length; }).observe(
    document.querySelector('.pane-conversation-slot [data-slot="text-shimmer-glint"]'),
    { attributes: true, attributeFilter: ['style'] }
  );
  const plays = (id) => getComputedStyle(document.getElementById(id)).animationPlayState === 'running';
  // Whether \`selector\` fills the screen, at full opacity, on an opaque fill.
  const hides = (selector) => {
    const layer = document.querySelector(selector);
    if (!layer) return false;
    const box = layer.getBoundingClientRect();
    if (box.left > 0 || box.top > 0 || box.right < innerWidth || box.bottom < innerHeight) return false;
    for (let node = layer; node; node = node.parentElement) if (getComputedStyle(node).opacity !== '1') return false;
    const [, alpha = '1'] = /[,/]\\s*([\\d.]+)\\)$/.exec(getComputedStyle(layer).backgroundColor.replace(/^rgb\\(.*/, '')) ?? [];
    return getComputedStyle(layer).backgroundColor !== 'transparent' && alpha === '1';
  };
  window.now = (selector) => ({
    covered: document.documentElement.hasAttribute('data-mixdog-conversation-covered'),
    hidden: hides(selector),
    chat: plays('chat-spin') || plays('chat-arcs') || plays('strip-spin'),
    dock: document.getElementById('dock-spin') ? plays('dock-spin') : null,
  });
  const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
  // Every frame from \`act\` until \`done\` holds, at most \`cap\`.
  window.record = async (selector, act, done, cap = 180) => {
    act();
    const frames = [now(selector)];
    while (frames.length < cap && !done(frames.at(-1))) {
      await frame();
      frames.push(now(selector));
    }
    return frames;
  };
  window.idle = async (count) => {
    const before = steps;
    for (let at = 0; at < count; at += 1) await frame();
    return steps - before;
  };
`;

let bundled;
async function bundle() {
  bundled ??= build({
    stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: ENTRY },
    outdir: 'conversation-cover-out',
    bundle: true,
    write: false,
    format: 'iife',
    platform: 'browser',
    jsx: 'automatic',
    define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
    logLevel: 'error',
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.jpg': 'dataurl',
      '.png': 'dataurl',
      '.webm': 'empty',
    },
    plugins: [
      {
        name: 'vite-suffix-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?(raw|worker)$/ }, (args) => ({ path: args.path, namespace: 'vite-suffix' }));
          builder.onLoad({ filter: /\?raw$/, namespace: 'vite-suffix' }, () => ({ contents: '', loader: 'text' }));
          builder.onLoad({ filter: /\?worker$/, namespace: 'vite-suffix' }, () => ({
            contents: 'export default class {}',
            loader: 'js',
          }));
        },
      },
    ],
  });
  const { outputFiles } = await bundled;
  const text = (ext) => outputFiles.find((file) => file.path.endsWith(ext)).text;
  return { script: text('.js'), styles: text('.css') };
}

const PHONE_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';
const PORTRAIT = { width: 390, height: 844 };
const LANDSCAPE = { width: 844, height: 390 };
/** What the root carries for each look: a skin as desktop-skin.ts puts it there (an opaque tint under translucent
 *  plates), and a user theme (appearance/theme-tokens.ts), whose colors may be translucent themselves. */
const LOOKS = {
  plain: '',
  skin: 'data-mixdog-skin="test" data-mixdog-skin-plate="dark" style="--mx-skin-tint: rgb(24, 28, 36); --mx-skin-ink: rgb(240, 240, 240); --mx-skin-panel: rgba(24, 28, 36, 0.6); --mx-skin-veil: rgba(24, 28, 36, 0.4); --mx-skin-card-amount: 60%"',
  'user theme': 'data-mixdog-user-theme="test"',
  'translucent user theme': 'data-mixdog-user-theme="test"',
};
const userTheme = (alpha) =>
  `:root[data-mixdog-user-theme][data-mixdog-theme]:not([data-mixdog-skin]) { --mx-workspace-sheet: #101820${alpha}; --mx-bg-base: #182028${alpha}; --mx-bg-layer-1: #202830${alpha}; }`;
const phone = (size) => ({ ...size, isMobile: true, hasTouch: true });

async function launch(t, { look = 'plain', size = PORTRAIT } = {}) {
  const { script, styles } = await bundle();
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.stack ?? error.message));
  await page.setUserAgent(PHONE_UA);
  await page.setViewport(phone(size));
  await page.setContent(
    `<!doctype html><html data-mixdog-mobile-tabs data-mixdog-theme="dark" ${LOOKS[look]}><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>`
  );
  await page.addStyleTag({ content: styles });
  if (look.endsWith('user theme')) {
    await page.addStyleTag({ content: userTheme(look.startsWith('translucent') ? 'cc' : '') });
  }
  await page.addScriptTag({
    content:
      'window.process = { env: {}, platform: "win32", version: "v20.0.0", versions: {}, cwd: () => "/", argv: [] };',
  });
  await page.addScriptTag({ content: script });
  assert.deepEqual(errors, [], 'the bundle loaded');
  await page.addScriptTag({ content: PROBES });
  t.after(() => assert.deepEqual(errors, [], errors.join('\n')));
  return page;
}

/** What shows the conversation while it holds still, or keeps it moving once it is fully hidden, of recorded frames. */
const wrong = (frames) =>
  frames.flatMap((frame, at) => {
    if (frame.covered && !frame.hidden) return [`frame ${at}: held though it shows`];
    if (frame.covered === frame.chat) return [`frame ${at}: covered ${frame.covered}, its loops run ${frame.chat}`];
    return [];
  });

const LAYERS = {
  dock: '.pane-side-dock',
  settings: '.mixdog-settings-v2',
  doctor: '.command-surface',
  usage: '.command-surface',
  editor: '.mx-dialog-room',
  dialog: '.mx-dialog-room',
  search: '.workbench-quick-access-layer',
  screen: '.remote-screen-overlay',
};
/** The layers the conversation shows through. */
const TRANSLUCENT = {
  // A phone held sideways has room for the dock's inline form, which a skin paints on its translucent panel plate.
  'skin landscape': ['dock'],
  'translucent user theme portrait': Object.keys(LAYERS),
};
/** Frames past the longest entrance. */
const SETTLED = 60;

for (const [look, size] of [
  ['plain', PORTRAIT],
  ['plain', LANDSCAPE],
  ['skin', PORTRAIT],
  ['skin', LANDSCAPE],
  ['user theme', PORTRAIT],
  ['user theme', LANDSCAPE],
  ['translucent user theme', PORTRAIT],
]) {
  const setup = `${look} ${size === PORTRAIT ? 'portrait' : 'landscape'}`;
  test(`${setup}: a full-screen layer holds the conversation still while it hides it, and only then`, async (t) => {
    const page = await launch(t, { look, size });
    for (const [layer, selector] of Object.entries(LAYERS)) {
      const hides = !TRANSLUCENT[setup]?.includes(layer);
      const opened = await page.evaluate(
        (layer, selector, cap) =>
          record(
            selector,
            () => show(layer),
            (frame) => frame.covered,
            cap
          ),
        layer,
        selector,
        hides ? 180 : SETTLED
      );
      assert.deepEqual(wrong(opened), [], `${layer} opening`);
      const rest = opened.at(-1);
      assert.deepEqual([rest.hidden, rest.covered], [hides, hides], `${layer}: hides the conversation, covers it`);
      if (layer === 'dock') assert.equal(rest.dock, true, "the sheet's own spinner runs on");
      assert.equal((await page.evaluate(() => idle(12))) === 0, hides, `${layer}: the shimmer is not stepped`);
      const closed = await page.evaluate(
        (selector) =>
          record(
            selector,
            () => show(''),
            () => false,
            4
          ),
        selector
      );
      assert.equal(closed[0].covered, false, `${layer}: freed in the commit that closes it, before a frame`);
      assert.deepEqual(wrong(closed), [], `${layer} closing`);
      assert.ok((await page.evaluate(() => idle(12))) > 0, `${layer}: the shimmer steps again`);
    }
  });
}

test('turning the phone with a skin on and the dock open frees the conversation as it starts to show, and holds it again', async (t) => {
  const page = await launch(t, { look: 'skin' });
  const dock = LAYERS.dock;
  const until = (covered) =>
    page.evaluate(
      (selector, covered) =>
        record(
          selector,
          () => {},
          (frame) => frame.covered === covered
        ),
      dock,
      covered
    );
  await page.evaluate(() => show('dock'));
  assert.equal((await until(true)).at(-1).covered, true);
  await page.evaluate((selector) => {
    window.turned = [];
    const read = () => {
      turned.push(now(selector));
      requestAnimationFrame(read);
    };
    read();
  }, dock);
  await page.setViewport(phone(LANDSCAPE));
  assert.deepEqual((({ covered, hidden }) => [covered, hidden])((await until(false)).at(-1)), [false, false]);
  await page.setViewport(phone(PORTRAIT));
  assert.equal((await until(true)).at(-1).covered, true);
  assert.deepEqual(wrong(await page.evaluate(() => turned)), []);
});

test('a card over the conversation leaves it running', async (t) => {
  const page = await launch(t);
  const frames = await page.evaluate(() =>
    record(
      '.mx-dialog-room',
      () => show('confirm'),
      () => false,
      40
    )
  );
  assert.ok(frames.every((frame) => !frame.covered && frame.chat));
});

test('a finger dragging the dock sheet frees the conversation with its first paint; let go, it holds again at rest', async (t) => {
  const page = await launch(t);
  await page.evaluate(() =>
    record(
      '.pane-side-dock',
      () => show('dock'),
      (frame) => frame.covered
    )
  );
  // Every frame of the drag, read from the page: the sheet off its rest with the conversation held is a failure.
  await page.evaluate(() => {
    window.dragged = [];
    const read = () => {
      const left = document.querySelector('.pane-side-dock').getBoundingClientRect().left;
      dragged.push({ left, ...now('.pane-side-dock') });
      window.reading = requestAnimationFrame(read);
    };
    read();
  });
  const cdp = await page.createCDPSession();
  const at = (x) => [{ x, y: 500, id: 1 }];
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: at(60) });
  for (let x = 70; x <= 130; x += 10) {
    await new Promise((resolve) => setTimeout(resolve, 60));
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: at(x) });
  }
  const held = await page.evaluate(() => now('.pane-side-dock'));
  assert.deepEqual([held.covered, held.chat], [false, true], 'under the finger');
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
  const back = await page.evaluate(() =>
    record(
      '.pane-side-dock',
      () => {},
      (frame) => frame.covered
    )
  );
  assert.equal(back.at(-1).covered, true, 'back at rest');
  const dragged = await page.evaluate(() => {
    cancelAnimationFrame(reading);
    return window.dragged;
  });
  assert.ok(
    dragged.some(({ left }) => left > 30),
    'the sheet followed the finger'
  );
  assert.deepEqual(wrong(dragged), []);
});
