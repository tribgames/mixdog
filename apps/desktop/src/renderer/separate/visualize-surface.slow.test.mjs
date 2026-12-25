import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { withVisualizeFeedbackScript } from '../../shared/visualize-feedback.ts';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { launchIsolatingFrames } from '../test-support/phone-sheet-browser.mjs';
import { freshContext } from '../test-support/shared-chrome.mjs';

// Two real windows of one profile, each with the renderer's own modules; the host behind both is this file.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { visualizeSurface } from './separate/visualize-surface';
  import { VisualizePane } from './VisualizePane';
  import * as store from './visualize-store';
  import * as feedback from './visualize-feedback-store';
  window.store = store;
  window.feedback = feedback;
  window.closes = 0;
  window.covers = [];
  window.mixdogDesktop = {
    onVisualizeChanged: (listener) => { window.hostSays = listener; return () => {}; },
    visualizeState: () => window.hostState(),
    visualizeCommand: (command) => window.hostCommand(command),
    visualizeCaptureRect: (rect) => window.hostCapture(rect),
  };
  new MutationObserver(() => {
    const body = document.querySelector('[data-visualize-body]');
    if (!body) return;
    const now = body.querySelector('.visualize-last-picture img') ? 'picture' : 'page';
    if (window.covers.at(-1) !== now) window.covers.push(now);
  }).observe(document, { subtree: true, childList: true });
  const root = createRoot(document.getElementById('root'));
  const onClose = () => { window.closes += 1; };
  window.showPane = () => flushSync(() => root.render(<VisualizePane sessionId="s1" active onClose={onClose} />));
  window.showNothing = () => flushSync(() => root.render(null));
  window.showSurface = (part, handover) =>
    flushSync(() => root.render(<visualizeSurface.Surface part={part} handover={handover} onClose={onClose} />));
  window.collect = async (part) => JSON.parse(JSON.stringify(await visualizeSurface.collect(part)));
  window.restore = (part, handover, how = 'shown') => visualizeSurface.restore(part, handover, how);
`;

const FORM = withVisualizeFeedbackScript(`<!doctype html><body style="margin:0;background:#2a6">
  <input id="name"><input id="agree" type="checkbox">
  <div id="inner" style="height:50px;overflow:auto"><div style="height:500px"></div></div>
  <button id="count" onclick="this.textContent = Number(this.textContent) + 1">0</button>
  <div style="height:4000px"></div></body>`);

let bundled;
const bundle = () => {
  const assets = { '.woff': 'empty', '.woff2': 'empty', '.ttf': 'empty', '.svg': 'dataurl', '.png': 'dataurl' };
  bundled ??= Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('..', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'visualize-surface',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      banner: { js: 'var process = { platform: "win32", env: {}, argv: [], versions: {} };' },
      loader: { ...assets, '.jpg': 'dataurl', '.md': 'text', '.webm': 'empty' },
      external: ['electron'],
      plugins: [
        testVirtualModules,
        {
          name: 'no-lazy-chunks',
          setup(builder) {
            builder.onResolve({ filter: /\?(worker|raw)$/ }, (args) => ({ path: args.path, namespace: 'stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
            );
          },
        },
      ],
    }),
    appStyles(),
  ]).then(([{ outputFiles }, styles]) => ({
    script: outputFiles.find((file) => file.path.endsWith('.js')).text,
    css: `${styles}\n${outputFiles.find((file) => file.path.endsWith('.css'))?.text ?? ''}`,
  }));
  return bundled;
};

/** The host's tabs `one` and `two`, a page each, and the windows that hear of them. */
async function openHost(t) {
  const { script, css } = await bundle();
  const shell = `<!doctype html><html><head><style>${css} html,body,#root{height:100%;margin:0}
    #root{display:flex} .visualize-pane{flex:1}</style></head><body><div id="root"></div></body></html>`;
  const server = createServer((request, response) => {
    response.setHeader('content-type', 'text/html; charset=utf-8');
    response.setHeader('allow-csp-from', '*');
    response.end(request.url === '/shell' ? shell : FORM);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  const { port } = server.address();
  const tab = (id, revision = 0) => ({
    id,
    label: `${id}.html`,
    revision,
    panes: [
      {
        kind: 'html',
        label: `${id}.html`,
        target: `${id}.html`,
        url: `http://127.0.0.1:${port}/${id}.html?${revision}`,
      },
    ],
  });
  const state = { sessionId: 's1', tabs: [tab('one'), tab('two')], active: 'two' };
  const context = await freshContext(t, { launch: launchIsolatingFrames });
  const windows = new Set();
  const says = async (event = {}) => {
    for (const page of windows)
      await page.evaluate((event) => window.hostSays?.(event), { sessionId: 's1', state, ...event });
  };
  const openWindow = async () => {
    const page = await context.newPage();
    page.on('pageerror', (error) => assert.fail(error.message));
    await page.setViewport({ width: 900, height: 700 });
    // The desktop app, not a paired browser.
    await page.setUserAgent(`${await context.browser().userAgent()} Electron/40.0.0`);
    await page.exposeFunction('hostState', () => [state]);
    await page.exposeFunction('hostCommand', async (command) => {
      if (command.action === 'activate') {
        state.active = command.tabId;
        await says();
      }
      return {};
    });
    await page.exposeFunction('hostCapture', ({ x, y, width, height }) =>
      page.screenshot({ encoding: 'base64', clip: { x, y, width, height } })
    );
    await page.goto(`http://localhost:${port}/shell`);
    await page.addScriptTag({ content: script });
    windows.add(page);
    return page;
  };
  return {
    state,
    tab,
    says,
    openWindow,
    end: (page) => {
      windows.delete(page);
      return page.close();
    },
  };
}

const PART = { kind: 'visualize', sessionId: 's1' };
const collect = (page, part = PART) => page.evaluate((part) => window.collect(part), part);
const surface = (page, handover, part = PART) =>
  page.evaluate((part, handover) => window.showSurface(part, handover), part, handover);
const shownTab = (page) => page.$eval('.browser-tab.is-active', (chip) => chip.dataset.visualizeTabId);
const percent = (page) => page.$eval('.browser-zoom-percent span', (label) => label.textContent);
const tabs = (page) =>
  page.$$eval('.browser-tab', (chips) => chips.map((chip) => chip.dataset.visualizeTabId).join(' '));

/** The frame of the page the window shows, once it is in sight: loaded, at its place, nothing over it. */
async function pageOf(page) {
  const handle = await page.waitForFunction(
    () =>
      !document.querySelector('.visualize-frame-pending, .visualize-last-picture') &&
      document.querySelector('[data-visualize-body] iframe'),
    { timeout: 10_000 }
  );
  const frame = await handle.contentFrame();
  await frame.waitForSelector('#count');
  return frame;
}
const formOf = (frame) =>
  frame.evaluate(() => ({
    name: document.getElementById('name').value,
    agree: document.getElementById('agree').checked,
    y: scrollY,
  }));
/** Waits until what the page told of itself is what would go with it. */
const told = (page, y) =>
  page.waitForFunction(
    async (part, y) =>
      (await window.collect(part)).pages.pages.some(([, record]) => record.y === y && record.fields.length > 1),
    { polling: 50, timeout: 10_000 },
    PART,
    y
  );

test('a panel goes out with its page, tab, zoom, place and form, follows its session, and comes back the same', async (t) => {
  const host = await openHost(t);
  const main = await host.openWindow();
  await main.evaluate(() => window.showPane());
  const before = await pageOf(main);
  await before.type('#name', 'Mina');
  await before.click('#agree');
  await before.click('#count');
  await before.evaluate(() => {
    localStorage.setItem('kept', 'yes');
    sessionStorage.setItem('kept', 'yes');
    document.getElementById('inner').scrollTop = 200;
    scrollTo(0, 1200);
  });
  await main.$eval('[aria-label="Zoom in"]', (button) => button.click());
  const zoom = await percent(main);
  assert.notEqual(zoom, '100%');
  const { y } = await formOf(before);
  await told(main, y);
  const handover = await collect(main);
  assert.ok(handover.pages.pictures.length > 0, 'the page goes with its picture');

  const apart = await host.openWindow();
  await surface(apart, handover);
  await main.evaluate(() => window.showNothing());
  const out = await pageOf(apart);
  assert.deepEqual(
    await apart.evaluate(() => window.covers),
    ['picture', 'page'],
    'the old picture first, then the page'
  );
  assert.equal(await shownTab(apart), 'two');
  assert.equal(await percent(apart), zoom);
  assert.deepEqual(await formOf(out), { name: 'Mina', agree: true, y });
  // What the page alone knows starts over with its new document.
  assert.deepEqual(
    await out.evaluate(() => ({
      count: document.getElementById('count').textContent,
      inner: document.getElementById('inner').scrollTop,
      local: localStorage.getItem('kept'),
      session: sessionStorage.getItem('kept'),
    })),
    { count: '0', inner: 0, local: 'yes', session: null }
  );

  // A file changes during a reply: the page is replaced in place, where the user left it.
  await out.evaluate(() => scrollTo(0, 700));
  await told(apart, 700);
  host.state.tabs = [host.tab('one'), host.tab('two', 1)];
  await host.says({ updated: 'two' });
  await apart.waitForFunction(() => document.querySelector('[data-visualize-body] iframe')?.src.endsWith('?1'));
  assert.equal((await formOf(await pageOf(apart))).y, 700);
  assert.deepEqual(
    await main.evaluate(() => [...window.store.visualizeUpdatedTabs('s1')]),
    [],
    'the user has it in sight'
  );

  const back = await collect(apart);
  await main.evaluate(
    (part, back) => {
      window.covers.length = 0;
      window.restore(part, back);
      window.showPane();
    },
    PART,
    back
  );
  await host.end(apart);
  const returned = await pageOf(main);
  assert.deepEqual(await main.evaluate(() => window.covers), ['picture', 'page']);
  assert.match(returned.url(), /two\.html\?1$/);
  assert.equal((await formOf(returned)).y, 700);
  assert.equal(await percent(main), zoom);
});

test('what the agent opens, what the user picks in the chat and his comments reach the panel in its window', async (t) => {
  const host = await openHost(t);
  const main = await host.openWindow();
  await main.evaluate(() => {
    window.revealed = [];
    window.store.onVisualizeRevealRequested((sessionId) => window.revealed.push(sessionId));
    window.showPane();
  });
  await pageOf(main);
  const apart = await host.openWindow();
  await surface(apart, await collect(main));
  await main.evaluate(() => {
    window.showNothing();
    window.revealed.length = 0;
  });
  await pageOf(apart);

  // The agent's open shows there and brings no second panel up in the main window.
  host.state.tabs = [...host.state.tabs, host.tab('three')];
  host.state.active = 'three';
  await host.says({ reveal: true, tab: 'three' });
  assert.equal(await shownTab(apart), 'three');
  assert.deepEqual(await main.evaluate(() => window.revealed), []);

  // A tab chosen there holds against the next open, and yields to a card pressed in the chat.
  await apart.click('[data-visualize-tab-id="one"] .browser-tab-select');
  host.state.active = 'two';
  await host.says({ reveal: true, tab: 'two' });
  assert.equal(await shownTab(apart), 'one');
  assert.equal(await apart.$('[data-visualize-tab-id="two"] .visualize-tab-updated').then(Boolean), true);
  await main.evaluate(() => window.store.revealVisualizeTab('s1', 'two'));
  await apart.waitForFunction(() => document.querySelector('.browser-tab.is-active').dataset.visualizeTabId === 'two');
  assert.deepEqual(await main.evaluate(() => window.revealed), ['s1'], 'the user asked for it: the shell is told');

  // A comment made there is in the composer of the main window; sent, it is gone from both.
  const pins = (page) => page.evaluate(() => window.feedback.visualizeFeedbackFor('s1').pins.map(({ note }) => note));
  await apart.evaluate(() => {
    window.feedback.addVisualizePin('s1', {
      tabId: 'two',
      pane: 0,
      label: 'button',
      file: 'two.html',
      note: 'bigger',
      target: { type: 'region', view: { x: 0, y: 0, width: 0.1, height: 0.1 } },
    });
    window.feedback.setVisualizeTweakSet('s1', { tabId: 'two', pane: 0, file: 'two.html', changes: [{ id: 'a' }] });
  });
  await main.waitForFunction(() => window.feedback.visualizeFeedbackFor('s1').tweaks.length > 0);
  assert.deepEqual(await pins(main), ['bigger']);
  await main.evaluate(() => {
    const sent = window.feedback.visualizeFeedbackFor('s1');
    // Its crop arrives while the message travels: the pin sent is still that pin.
    window.feedback.consumeVisualizeFeedback('s1', sent);
  });
  await apart.waitForFunction(
    () => !window.feedback.visualizeFeedbackPending(window.feedback.visualizeFeedbackFor('s1'))
  );

  // Closed there, it stays closed until something opens it again.
  await apart.click('.dock-header-close');
  assert.equal(await apart.evaluate(() => window.closes), 1);
  const closed = await collect(apart);
  await main.evaluate((part, closed) => window.restore(part, closed, 'closed'), PART, closed);
  assert.equal(await main.evaluate(() => window.store.visualizeRevealSuppressed('s1')), true);
});

test('tabs taken out of a panel stand apart, and each panel keeps the tab it shows', async (t) => {
  const host = await openHost(t);
  const main = await host.openWindow();
  await main.evaluate(() => window.showPane());
  await pageOf(main);
  const part = { ...PART, tabIds: ['two'] };
  const apart = await host.openWindow();
  await surface(apart, await collect(main, part), part);
  await pageOf(apart);
  await main.waitForFunction(() => document.querySelectorAll('.browser-tab').length === 1);
  assert.deepEqual([await tabs(main), await tabs(apart)], ['one', 'two']);

  host.state.tabs = [...host.state.tabs, host.tab('three')];
  host.state.active = 'three';
  await host.says({ reveal: true, tab: 'three' });
  assert.deepEqual([await tabs(main), await shownTab(main)], ['one three', 'three'], 'a new tab belongs to the panel');
  assert.deepEqual([await tabs(apart), await shownTab(apart)], ['two', 'two']);

  // Its last tab closes: the window has nothing left to show.
  host.state.tabs = host.state.tabs.filter(({ id }) => id !== 'two');
  await host.says();
  assert.equal(await apart.evaluate(() => window.closes), 1);
  assert.equal(await main.evaluate(() => window.closes), 0);
});
