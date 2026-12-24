import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { testVirtualModules } from '../../scripts/test-virtual-modules.mjs';
import { pageReadyScript } from '../main/visualize/export-render.ts';
import { withVisualizeFeedbackScript } from '../shared/visualize-feedback.ts';
import { PREVIEW_FRAME_PATH, sendPreviewFrame } from '../../../relay/lib/relay-preview-frame.mjs';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { launchIsolatingFrames } from './test-support/phone-sheet-browser.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

// Pages come from another site than the window, as they do in the app, so each runs in a process of its own: it starts as
// soon as its address answers, whatever the window's own thread is doing.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { PaneSideDock } from './pane-side-dock';
  import { VisualizePane } from './VisualizePane';
  import { applyVisualizeEvent } from './visualize-store';
  import { setVisualizeSoloPane } from './visualize-solo-pane';
  import { _runIdleReclaimForTest } from './idle-reclaim';
  const noop = () => {};
  window.commands = [];
  window.mixdogDesktop = { visualizeCommand: async (command) => { window.commands.push(command); return {}; } };
  window.pages = [];
  window.addEventListener('message', ({ data, source }) => {
    if (data?.test === 'page') window.pages.push({ ...data, source });
  });
  const GROUPS = [['visualize'], ['terminal']];
  const DESCRIPTORS = new Map([['visualize', { id: 'visualize', label: 'Visualize', icon: () => null }]]);
  const root = createRoot(document.getElementById('root'));
  let at = { session: 'a', open: true, surface: '', rows: 0 };
  /** Draws the dock beside a conversation of \`rows\` paragraphs, which comes with it as it does when a session opens. */
  window.show = (next = {}) => {
    at = { ...at, ...next };
    flushSync(() => root.render(
      <div className="pane-cell is-focused" data-pane-id="pane-1">
        <div className="pane-surface-stack">
          <div key={at.session} style={{ width: 600 }}>
            {Array.from({ length: at.rows }, (_, row) => <p key={row}>{(row + ' words of a conversation ').repeat(12)}</p>)}
          </div>
        </div>
        <PaneSideDock leafId="pane-1" groups={GROUPS} descriptors={DESCRIPTORS} focused sessionId={at.session}
          entry={{ open: at.open, view: 'visualize', surface: at.surface, diff: null }}
          onSelect={noop} onClose={noop} onCloseDiff={noop} onFocusPane={noop} openFileTab={noop}
          renderTerminalSurface={() => <div />}
          renderView={(_id, active) => (
            <VisualizePane key={at.session} sessionId={at.session} active={active} onClose={noop} />
          )} />
      </div>
    ));
  };
  /** Keeps the window's thread from its next frame for a while, once what was drawn has been committed. */
  window.workOn = () => setTimeout(() => { for (const end = performance.now() + 300; performance.now() < end; ); });
  window.put = (sessionId, tabs, active = tabs[0]?.id) => flushSync(() =>
    applyVisualizeEvent({ sessionId, state: { sessionId, active, tabs: tabs.map(([id, names, revision = 0]) => ({
      id, label: id, revision, panes: names.map((name) => ({ kind: 'html', label: name, target: name.split('?')[0],
        url: window.pagesAt + name })) })) } })
  );
  window.solo = (sessionId, tabId, index) => flushSync(() => setVisualizeSoloPane(sessionId, tabId, index));
  window.reclaim = _runIdleReclaimForTest;
`;

// It draws only from the size it finds at its first line, as the page of the report does: no later size mends it.
const pageHtml = (name) =>
  withVisualizeFeedbackScript(`<!doctype html><script>const W = innerWidth, H = innerHeight;</script>
  <body style="margin:0"><div id="drawn" style="background:#2a6"></div><script>
  document.getElementById('drawn').style.cssText += ';width:' + W + 'px;height:' + H + 'px';
  parent.postMessage({ test: 'page', name: ${JSON.stringify(name)}, first: [W, H] }, '*');
  </script>`);

let bundled;
const bundle = () => {
  const assets = { '.woff': 'empty', '.woff2': 'empty', '.ttf': 'empty', '.svg': 'dataurl', '.png': 'dataurl' };
  bundled ??= Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'visualize-page-size',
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

async function openWindow(t) {
  const { script, css } = await bundle();
  const shell = `<!doctype html><html><head><style>${css} html,body{height:100%;margin:0}</style></head><body>
    <div class="app-shell"><div class="desktop-body"><main class="workspace"><div id="root" style="display:contents"></div>
    </main></div></div></body></html>`;
  const server = createServer((request, response) => {
    const name = decodeURIComponent(new URL(request.url, 'http://x').pathname.slice(1));
    if (request.url === PREVIEW_FRAME_PATH) return void sendPreviewFrame(request, response);
    response.setHeader('content-type', 'text/html; charset=utf-8');
    response.setHeader('allow-csp-from', '*');
    response.end(name === 'shell' ? shell : pageHtml(`${name}${new URL(request.url, 'http://x').search}`));
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  const { port } = server.address();
  const page = await freshPage(t, { launch: launchIsolatingFrames });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1400, height: 900 });
  await page.goto(`http://localhost:${port}/shell`);
  await page.addScriptTag({ content: script });
  await page.evaluate((origin) => {
    window.pagesAt = origin;
  }, `http://127.0.0.1:${port}/`);
  /** Waits until just `names` are shown, each by its last frame, and compares the size each found with the one it has. */
  const shows = async (names, what) => {
    const drawn = await page
      .waitForFunction(
        (names) => {
          const frames = [...document.querySelectorAll('[data-visualize-body] .visualize-pane-content iframe')].filter(
            (frame) =>
              frame.checkVisibility({ visibilityProperty: true, opacityProperty: true }) && frame.clientWidth > 0
          );
          const found = frames.map((frame) => {
            const said = window.pages.findLast(({ source }) => source === frame.contentWindow);
            return said && { name: said.name, first: said.first, size: [frame.clientWidth, frame.clientHeight] };
          });
          if (document.querySelector('.visualize-frame-pending, .visualize-last-picture')) return false;
          return JSON.stringify(found.map((one) => one?.name)) === JSON.stringify(names) && found;
        },
        { timeout: 10_000 },
        names
      )
      .then((handle) => handle.jsonValue())
      .catch(async (error) => {
        const body = await page.$eval('#root', (root) => root.innerHTML.slice(0, 3000));
        throw new Error(`${what}: ${names} never showed (${error.message}) ${errors.join('; ')}\n${body}`);
      });
    for (const { name, first, size } of drawn) {
      assert.ok(size[0] > 100 && size[1] > 100, `${what}: ${name} has a place to be shown in: ${size}`);
      assert.deepEqual(first, size, `${what}: ${name} started at the size it is shown at`);
    }
  };
  const starts = () => page.evaluate(() => window.pages.map(({ name }) => name));
  return { page, shows, starts };
}

const idle = (page, ms) => page.evaluate((ms) => new Promise((resolve) => setTimeout(resolve, ms)), ms);

const LONG = 1500;

test('a page let go while another conversation was shown is drawn when the user comes back', async (t) => {
  const { page, shows } = await openWindow(t);
  await page.evaluate(() => {
    window.put('a', [['one', ['one.html']]]);
    window.show();
  });
  await shows(['one.html'], 'first open');
  await page.evaluate(() => {
    window.show({ session: 'b', open: false });
    window.pages.length = 0;
  });
  await page.evaluate((rows) => window.show({ session: 'a', open: true, rows }), LONG);
  await shows(['one.html'], 'back in a long conversation');
});

test('a page starts at the size it is shown at, wherever it is opened, loaded again or uncovered', async (t) => {
  const { page, shows, starts } = await openWindow(t);
  await page.evaluate((rows) => {
    window.put('first', [['one', ['first.html']]]);
    window.show({ session: 'first', rows });
  }, LONG);
  await shows(['first.html'], 'first open');

  await page.evaluate(() => {
    window.put('first', [['one', ['first.html?1'], 1]]);
    window.workOn();
  });
  await shows(['first.html?1'], 'a new revision behind the shown one');
  await page.$eval('[aria-label="Zoom in"]', (button) => button.click());
  await page.evaluate(() => {
    window.put('first', [['one', ['first.html?2'], 2]]);
    window.workOn();
  });
  await shows(['first.html?2'], 'a new revision of a zoomed page');

  await page.evaluate(() => {
    const [one, two] = [
      ['one', ['first.html?2'], 2],
      ['two', ['second.html']],
    ];
    window.put('first', [one, two], 'two');
    window.workOn();
  });
  await shows(['second.html'], 'another tab');

  for (const [name, away] of [
    ['closed', { open: false }],
    ['covered', { surface: 'terminal' }],
  ]) {
    await page.evaluate(
      (name, away) => {
        window.pages.length = 0;
        window.put(name, [['one', [`${name}.html`]]]);
        window.show({ session: name, open: true, surface: '', ...away });
      },
      name,
      away
    );
    await idle(page, 300);
    await page.evaluate((name) => window.put(name, [['one', [`${name}.html?1`], 1]]), name);
    await idle(page, 300);
    if (name === 'closed') assert.deepEqual(await starts(), [], 'nothing starts in a closed panel');
    await page.evaluate(() => window.show({ open: true, surface: '' }));
    await shows([`${name}.html?1`], `${name}, then shown`);
  }
});

test('the pages of a split start at the size of their cells, and those behind a pane shown alone at its size', async (t) => {
  const { page, shows, starts } = await openWindow(t);
  await page.evaluate(() => {
    window.put('split', [['one', ['s1.html', 's2.html', 's3.html']]]);
    window.show({ session: 'split' });
  });
  await shows(['s1.html', 's2.html', 's3.html'], 'three stacked panes');

  const readied = (revision) =>
    page.waitForFunction(
      (revision) =>
        window.commands.some(
          (told) => told.action === 'ready' && told.sessionId === 'solo' && told.revision === revision
        ),
      { timeout: 10_000 },
      revision
    );
  await page.evaluate(() => {
    window.pages.length = 0;
    window.commands.length = 0;
    window.put('solo', [['one', ['a1.html', 'a2.html', 'a3.html']]]);
    window.solo('solo', 'one', 1);
    window.show({ session: 'solo' });
  });
  await shows(['a2.html'], 'one pane alone');
  await readied(0);
  assert.deepEqual((await starts()).sort(), ['a1.html', 'a2.html', 'a3.html'], 'a capture needs every page of the tab');
  const hidden = page.frames().find((frame) => frame.url().endsWith('/a1.html'));
  const settled = await Promise.race([hidden.evaluate(pageReadyScript({ waitForLoad: false })), idle(page, 5_000)]);
  assert.equal(settled, true, 'the capture waits for a page behind the shown one no longer than for that');

  await page.evaluate(() => {
    window.pages.length = 0;
    window.put('solo', [['one', ['a1.html?1', 'a2.html?1', 'a3.html?1'], 1]]);
  });
  await readied(1);
  await page.waitForFunction(() => !document.querySelector('.visualize-frame-pending'), { timeout: 10_000 });
  assert.deepEqual(
    await page.$$eval('[data-visualize-body] iframe', (frames) => frames.map(({ src }) => src.split('/').at(-1))),
    ['a1.html?1', 'a2.html?1', 'a3.html?1'],
    'no pane keeps two pages'
  );
  for (const [index, name] of [
    [0, 'a1.html?1'],
    [2, 'a3.html?1'],
  ]) {
    await page.evaluate((index) => window.solo('solo', 'one', index), index);
    await shows([name], 'another pane alone');
  }
  assert.equal((await starts()).length, 3, 'none started again');
});

test('a page of a window out of sight starts once the window is seen', async (t) => {
  const { page, shows, starts } = await openWindow(t);
  const cdp = await page.createCDPSession();
  const { windowId } = await cdp.send('Browser.getWindowForTarget');
  await cdp.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'minimized' } });
  await page.waitForFunction(() => document.hidden, { polling: 50 });
  await page.evaluate(() => {
    window.put('a', [['one', ['one.html']]]);
    window.show();
  });
  await idle(page, 300);
  assert.deepEqual(await starts(), []);
  await cdp.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } });
  await shows(['one.html'], 'the window restored');
});

test('on a paired device a page starts at the size it is shown at', async (t) => {
  const { page, shows } = await openWindow(t);
  await page.evaluate((html) => {
    window.mixdogDesktop.visualizePaneSource = async (sessionId, _tab, index) => ({
      kind: 'html',
      srcdoc: html.replaceAll('NAME', `${sessionId}${index}`),
      contentId: `${sessionId}${index}`,
    });
  }, pageHtml('NAME'));
  await page.evaluate((rows) => {
    window.put('far', [['one', ['x.html']]]);
    window.show({ session: 'far', rows });
  }, LONG);
  await shows(['far0'], 'first open');
  await page.evaluate(() => {
    window.put('shut', [['one', ['x.html', 'y.html']]]);
    window.show({ session: 'shut', open: false });
  });
  await idle(page, 500);
  await page.evaluate(() => window.show({ open: true }));
  await shows(['shut0', 'shut1'], 'opened in a closed panel, then shown');
});
