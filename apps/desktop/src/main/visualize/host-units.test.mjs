import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import vm from 'node:vm';

import { framePinchScript } from '../../shared/frame-zoom-script.ts';
import { MOVING_PICTURE_FRAME, SMIL_START_SCRIPT } from '../../shared/moving-picture.ts';
import { waitUntil } from '../bounded-wait.mjs';
import { failedRequestLine, pageReadyScript } from './export-render.ts';
import { exportTabBytes } from './host-export-path.ts';
import { createVisualizeService } from './service.ts';
import { capturedPng, captureWindowRect, htmlFrames, paneFrames, windowAccess } from './host-frames.ts';
import { watchFile } from './host-file-watch.ts';
import { pagePoint, visualizeZoomKey, watchVisualizeZoomInput } from './host-zoom-input.ts';
import { PANE_SCROLLBAR_SCRIPT, preparePaneFrame } from './host-pane-frame.ts';
import { watchPageProblems } from './host-page-observer.ts';
import { requireShownWindow } from './host-page-ops.ts';

const frame = (url, parent = null) => ({ url, parent, isDestroyed: () => false });

test('htmlFrames matches frames by lease prefix and paneFrames keeps only direct pane frames', () => {
  const root = frame('app://panel/');
  const pane = frame('http://127.0.0.1:1/tok/index.html', root);
  const nested = frame('http://127.0.0.1:1/tok/inner.html', pane);
  const other = frame('http://127.0.0.1:1/other/index.html', root);
  const window = { webContents: { mainFrame: { framesInSubtree: [root, pane, nested, other] } } };
  const tab = { panes: [{ kind: 'html', label: 'a', url: 'http://127.0.0.1:1/tok/index.html' }, { kind: 'image' }] };
  assert.deepEqual(
    htmlFrames(window, tab).map((entry) => [entry.pane, entry.frame]),
    [
      ['a', pane],
      ['a', nested],
    ]
  );
  assert.deepEqual(
    paneFrames(window, tab).map((entry) => entry.frame),
    [pane]
  );
});

test('capturePage rect is scaled by the zoom factor and an empty capture throws', async () => {
  let seen;
  const window = {
    webContents: {
      getZoomFactor: () => 1.5,
      capturePage: async (rect) => {
        seen = rect;
        return { isEmpty: () => false, toPNG: () => Buffer.from('png') };
      },
    },
  };
  const image = await captureWindowRect(window, { x: 1, y: 2, width: 0.2, height: 10 });
  assert.deepEqual(seen, { x: 2, y: 3, width: 1, height: 15 });
  assert.equal(capturedPng(image).toString(), 'png');
  assert.throws(() => capturedPng({ isEmpty: () => true }), /capture came back empty/);
});

test('watchFile reports changes of the watched file only and stops after dispose', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'host-watch-'));
  try {
    let changes = 0;
    const stop = watchFile(join(dir, 'a.html'), () => {
      changes += 1;
    });
    // A sentinel watcher on the file written last proves the earlier event
    // would already have been delivered, so "nothing happened" is observed.
    const sentinel = (name) => {
      const seen = { count: 0 };
      const stopSentinel = watchFile(join(dir, name), () => {
        seen.count += 1;
      });
      return { seen, stopSentinel };
    };
    const until = (ready) => waitUntil(ready, 'the file watcher to report', { pollMs: 10 });
    const b = sentinel('b.html');
    await writeFile(join(dir, 'b.html'), 'x');
    await until(() => b.seen.count >= 1);
    assert.equal(changes, 0);
    await writeFile(join(dir, 'a.html'), 'x');
    await until(() => changes >= 1);
    stop();
    const before = changes;
    const c = sentinel('c.html');
    await writeFile(join(dir, 'a.html'), 'y');
    await writeFile(join(dir, 'c.html'), 'x');
    await until(() => c.seen.count >= 1);
    assert.equal(changes, before);
    b.stopSentinel();
    c.stopSentinel();
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('watchFile on a missing folder yields a harmless disposer', () => {
  const stop = watchFile(join(tmpdir(), 'host-watch-missing-folder', 'a.html'), () => {});
  assert.doesNotThrow(stop);
});

test('requireShownWindow turns a failure into the remote-only message only when a remote device is viewing', async () => {
  const tab = { id: 't', panes: [] };
  const failure = new Error('no window');
  const viewer = (remote) => ({
    requireWindow: () => {
      throw failure;
    },
    remoteViewing: async () => remote,
  });
  await assert.rejects(requireShownWindow('s', tab, viewer(true), 'remote only'), /remote only/);
  await assert.rejects(requireShownWindow('s', tab, viewer(false), 'remote only'), (error) => error === failure);
});

function fakeContents(id) {
  const handlers = {};
  const web = {};
  const contents = {
    id,
    on: (name, handler) => {
      handlers[name] = handler;
    },
    session: {
      webRequest: new Proxy(web, {
        get: (_target, name) => (_filter, handler) => {
          handlers[name] = handler;
        },
      }),
    },
  };
  return { contents, handlers };
}

test('watchPageProblems judges a request of any window on the session, leaves an unattributed one alone, and ignores aborted loads', () => {
  const calls = [];
  const service = {
    reportConsole: (report) => calls.push(['console', report.frameUrl]),
    guardNavigation: (_chain, url, appInitiated) => {
      calls.push(['nav', url, appInitiated]);
      return true;
    },
    guardRequest: (chain, request) => {
      calls.push(['request', chain.length, request.url]);
      return chain.length > 0;
    },
    reportAssetFailure: (url, detail, chain) => calls.push(['asset', url, detail, chain.length]),
    reportNavigation: (url, code) => calls.push(['navigated', url, code]),
    reportLoadFailure: (url, description) => calls.push(['load', url, description]),
  };
  const { contents, handlers } = fakeContents(7);
  watchPageProblems(contents, service);

  const mine = { webContentsId: 7, frame: frame('http://x/a/'), referrer: 'http://x/ref' };
  const foreign = { webContentsId: 8, frame: frame('http://x/a/'), referrer: 'http://x/ref' };
  let cancelled;
  handlers.onBeforeRequest({ ...mine, url: 'http://y/', resourceType: 'script' }, (answer) => {
    cancelled = answer.cancel;
  });
  assert.equal(cancelled, true);
  // A window opened after this one was observed has another id: its frames are still judged.
  handlers.onBeforeRequest({ ...foreign, url: 'http://y/', resourceType: 'script' }, () => {});
  // A request naming no window, frame or referrer belongs to no Visualize page: it passes.
  let unattributed;
  handlers.onBeforeRequest({ frame: null, referrer: '', url: 'http://y/', resourceType: 'other' }, (reply) => {
    unattributed = reply.cancel;
  });
  assert.equal(unattributed, false);
  handlers.onCompleted({ ...mine, url: 'http://y/a.css', statusCode: 404, resourceType: 'stylesheet' });
  handlers.onCompleted({ ...mine, url: 'http://y/', statusCode: 404, resourceType: 'mainFrame' });
  handlers.onErrorOccurred({ ...mine, url: 'http://y/b.js', error: 'net::ERR_ABORTED', resourceType: 'script' });
  handlers.onErrorOccurred({
    ...mine,
    url: 'http://y/font.woff2',
    error: 'net::ERR_CACHE_MISS',
    resourceType: 'font',
  });
  handlers.onErrorOccurred({ ...mine, url: 'http://y/c.js', error: 'net::ERR_FAILED', resourceType: 'script' });
  handlers['did-fail-load']({}, -3, 'superseded', 'http://y/d', false);
  handlers['did-fail-load']({}, -2, 'gone', 'http://y/e', false);
  handlers['did-frame-navigate']({}, 'http://y/f', 200, '', true);
  handlers['did-frame-navigate']({}, 'http://y/g', 200, '', false);

  assert.deepEqual(calls, [
    ['request', 2, 'http://y/'],
    ['request', 2, 'http://y/'],
    ['request', 0, 'http://y/'],
    ['asset', 'http://y/a.css', '404', 2],
    ['asset', 'http://y/c.js', 'net::ERR_FAILED', 2],
    ['load', 'http://y/e', 'gone'],
    ['navigated', 'http://y/g', 200],
  ]);

  // Off-screen failedRequestLine applies the same ERR_CACHE_MISS exclusion so
  // on-screen and off-screen check agree on Cache-Control: no-store assets.
  const none = new Set();
  assert.equal(
    failedRequestLine(
      { id: 1, url: 'http://127.0.0.1:1/tok/font.woff2', resourceType: 'font', error: 'net::ERR_CACHE_MISS' },
      none
    ),
    null
  );
  assert.equal(
    failedRequestLine(
      { id: 2, url: 'http://127.0.0.1:1/tok/missing.woff2', resourceType: 'font', statusCode: 404 },
      none
    ),
    'failed request: HTTP 404 tok/missing.woff2'
  );
  assert.equal(
    failedRequestLine(
      { id: 3, url: 'http://127.0.0.1:1/tok/c.js', resourceType: 'script', error: 'net::ERR_FAILED' },
      none
    ),
    'failed request: net::ERR_FAILED tok/c.js'
  );
});

test('windowAccess hands out only a live window and throws when there is none', () => {
  const alive = { isDestroyed: () => false, webContents: { isDestroyed: () => false } };
  const closed = { isDestroyed: () => true, webContents: { isDestroyed: () => false } };
  const noContents = { isDestroyed: () => false, webContents: { isDestroyed: () => true } };
  assert.equal(windowAccess(() => alive).require(), alive);
  assert.equal(windowAccess(() => closed).live(), null);
  assert.equal(windowAccess(() => noContents).live(), null);
  assert.throws(() => windowAccess(() => null).require(), /desktop window is not open/);
});

test('exportTabBytes refuses a PDF of a non-HTML pane and captures the panel for a PNG of one', async () => {
  const capture = async () => Buffer.from('shot');
  const tab = { panes: [{ kind: 'image', url: '' }] };
  await assert.rejects(exportTabBytes(capture, tab, 'pdf', 0), /Save as PDF is for HTML pages/);
  assert.equal((await exportTabBytes(capture, tab, 'png', 0)).toString(), 'shot');
});

const zoomKey = (key, extra = {}) => ({ type: 'keyDown', key, control: true, meta: false, alt: false, ...extra });

test('visualizeZoomKey maps Ctrl/Cmd zoom keys and ignores the rest', () => {
  const key = zoomKey;
  assert.equal(visualizeZoomKey(key('=')), 'in');
  assert.equal(visualizeZoomKey(key('+')), 'in');
  assert.equal(visualizeZoomKey(key('-')), 'out');
  assert.equal(visualizeZoomKey(key('0', { control: false, meta: true })), 'reset');
  assert.equal(visualizeZoomKey(key('=', { control: false })), null);
  assert.equal(visualizeZoomKey(key('=', { alt: true })), null);
  assert.equal(visualizeZoomKey(key('=', { type: 'keyUp' })), null);
  assert.equal(visualizeZoomKey(key('a')), null);
});

test('zoom gestures inside a pane frame are forwarded to the renderer, once per window', () => {
  const key = zoomKey;
  // Every registration is recorded: a Map keyed by event name would hide a
  // second listener for the same event.
  const registrations = [];
  const handlers = { get: (name) => registrations.find(([event]) => event === name)?.[1] };
  const sent = [];
  const mainFrame = {};
  const contents = {
    mainFrame,
    focusedFrame: mainFrame,
    isDestroyed: () => false,
    on: (name, handler) => registrations.push([name, handler]),
    send: (channel, event) => sent.push([channel, event]),
  };
  const cursor = { x: 40, y: 50 };
  watchVisualizeZoomInput(contents, () => cursor);
  const wired = registrations.length;
  assert.deepEqual(registrations.map(([name]) => name).sort(), ['before-input-event', 'zoom-changed'].sort());
  watchVisualizeZoomInput(contents, () => cursor);
  assert.equal(registrations.length, wired, 'a second watch must not register again');

  // Ctrl+wheel the frame's page left alone: the pointer's place goes with it.
  // A wheel input-event carries no position (only type and modifiers), so the
  // place cannot come from it.
  handlers.get('input-event')?.({}, { type: 'mouseWheel', modifiers: ['control'] });
  handlers.get('zoom-changed')({}, 'in');
  assert.deepEqual(sent.pop()[1], { sessionId: '', zoom: 'in', point: { x: 40, y: 50 } });

  // A zoom key counts only while a subframe holds focus; the panel's own
  // document handles the main frame's keys itself.
  const press = (input) => {
    let prevented = false;
    handlers.get('before-input-event')({ preventDefault: () => (prevented = true) }, input);
    return prevented;
  };
  assert.equal(press(key('=')), false);
  assert.equal(sent.length, 0);
  // Focus in a page frame: the key is swallowed (the page must not act on it too) and forwarded.
  contents.focusedFrame = { url: 'http://127.0.0.1:1/tok/a.html', parent: mainFrame };
  assert.equal(press(key('-')), true);
  assert.deepEqual(
    sent.map(([, event]) => event),
    [{ sessionId: '', zoom: 'out' }]
  );
  sent.length = 0;
  assert.equal(press(key('x')), false);
  assert.equal(press({ type: 'keyDown', key: 'Control', control: true, meta: false, alt: false }), false);
  assert.equal(sent.length, 0);

  // Focus inside a PDF / Office viewer (a frame under the preview pane frame):
  // the viewer zooms itself, so the key reaches it and the panel hears nothing.
  const viewerPane = { url: 'mixdog-media://preview/tok/a.pdf', parent: mainFrame };
  contents.focusedFrame = { url: 'chrome-extension://viewer/index.html', parent: viewerPane };
  assert.equal(press(key('=')), false);
  contents.focusedFrame = viewerPane;
  assert.equal(press(key('0')), false);
  assert.equal(sent.length, 0);
});

test('a moving picture gets the relay of its pinches and the start of its SMIL when it loads; a page’s frame of its name does not', async () => {
  const ran = [];
  const name = `${MOVING_PICTURE_FRAME}1`;
  const document = { querySelectorAll: () => [{ name: '' }, { name }] };
  const app = {
    url: 'http://127.0.0.1:1/',
    name: '',
    parent: null,
    executeJavaScript: async (script) => vm.runInNewContext(script, { document }),
  };
  const page = { url: 'http://127.0.0.1:1/tok/index.html', name, parent: app, executeJavaScript: async () => [name] };
  const loaded = (frame) =>
    preparePaneFrame(
      { isDestroyed: () => false, executeJavaScript: async (script) => void ran.push(script), ...frame },
      { isPaneFrame: () => false, marksForFrame: () => [] }
    );
  const picture = { url: 'about:srcdoc', name, parent: app };
  for (const [what, frame] of Object.entries({
    'another picture of the app': { ...picture, name: '' },
    'a page that took the name': { url: page.url, name, parent: app },
    'a page that took such a name and went to about:srcdoc': { ...picture, name: `${MOVING_PICTURE_FRAME}2` },
    'a frame in a page, from elsewhere': { ...picture, url: 'https://bank.example/', parent: page },
    'a srcdoc frame in a page': { ...picture, parent: page },
    'the app itself': { ...picture, parent: null },
  })) {
    await loaded(frame);
    assert.deepEqual(ran, [], what);
  }
  await loaded(picture);
  assert.deepEqual(ran, [`${framePinchScript()}\n${SMIL_START_SCRIPT}`]);
  // The wheel and the keys reach the main process itself (watchVisualizeZoomInput): relayed too, they would zoom twice.
  assert.ok(ran[0].includes('touchmove') && !/wheel|keydown/.test(ran[0]));
});

test('a loaded pane page gets the app scrollbar as a layered constructed sheet; other frames get nothing', async () => {
  const ran = [];
  const paneFrame = (url) => ({
    url,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      ran.push(script);
    },
  });
  const source = {
    isPaneFrame: (url) => url.startsWith('http://127.0.0.1:1/tok/'),
    marksForFrame: () => [{ selector: 'h1', label: 'a' }],
  };

  await preparePaneFrame(paneFrame('app://panel/other'), source);
  assert.deepEqual(ran, []);

  await preparePaneFrame(paneFrame('http://127.0.0.1:1/tok/index.html'), source);
  assert.equal(ran.length, 2);
  const scrollbar = ran.find((script) => script === PANE_SCROLLBAR_SCRIPT);
  assert.ok(scrollbar);
  assert.ok(
    ran.some((script) => /attachShadow/.test(script)),
    'the marks are redrawn too'
  );

  // Run the injected script against a minimal document.
  const document = { adoptedStyleSheets: ['page-sheet'] };
  class CSSStyleSheet {
    replaceSync(css) {
      this.css = css;
    }
  }
  vm.runInNewContext(scrollbar, { document, CSSStyleSheet });
  assert.equal(document.adoptedStyleSheets.length, 2);
  const { css } = document.adoptedStyleSheets[1];
  // The thin pill look of 02-base.css, inside a cascade layer so the page's own
  // unlayered ::-webkit-scrollbar / scrollbar-width / scrollbar-color rules win.
  assert.match(css, /^@layer [\w-]+ \{/);
  assert.match(css, /::-webkit-scrollbar \{ width: 8px; height: 8px; \}/);
  assert.match(css, /::-webkit-scrollbar-thumb \{[^}]*border-radius: 999px/);
  assert.doesNotMatch(css, /!important|scrollbar-width|scrollbar-color/);
});

test('the cursor maps to page CSS px through the window origin and a non-1 zoom factor', () => {
  assert.deepEqual(pagePoint({ x: 300, y: 200 }, { x: 100, y: 50 }, 1), { x: 200, y: 150 });
  // At 150% a page px is 1.5 device px: 300 device px right of the origin is 200 CSS px.
  assert.deepEqual(pagePoint({ x: 400, y: 350 }, { x: 100, y: 50 }, 1.5), { x: 200, y: 200 });
  assert.deepEqual(pagePoint({ x: 400, y: 350 }, { x: 100, y: 50 }, 0), { x: 300, y: 300 });
});

test('watchPageProblems flags nested child-frame navigations separately from direct pane frames', () => {
  const navs = [];
  const mainFrame = { url: 'app://panel/', parent: null, processId: 1, routingId: 1, isDestroyed: () => false };
  const pane = {
    url: 'http://127.0.0.1:1/tok/index.html',
    parent: mainFrame,
    processId: 2,
    routingId: 10,
    isDestroyed: () => false,
  };
  const nested = {
    url: 'http://127.0.0.1:1/tok/child.html',
    parent: pane,
    processId: 2,
    routingId: 11,
    isDestroyed: () => false,
  };
  mainFrame.framesInSubtree = [mainFrame, pane, nested];
  const { contents, handlers } = fakeContents(9);
  contents.mainFrame = mainFrame;
  watchPageProblems(contents, {
    reportConsole() {},
    guardNavigation: () => false,
    guardRequest: () => false,
    reportAssetFailure() {},
    reportNavigation: (url, code, opts) => navs.push([url, code, Boolean(opts?.childFrame)]),
    reportLoadFailure() {},
  });
  handlers['did-frame-navigate']({}, pane.url, 200, '', false, 2, 10);
  handlers['did-frame-navigate']({}, nested.url, 200, '', false, 2, 11);
  assert.deepEqual(navs, [
    [pane.url, 200, false],
    [nested.url, 200, true],
  ]);
});

test('on-screen problem reporting records allowed external 404s and preserves errors across child-frame navigation', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'host-parity-'));
  const html = join(dir, 'index.html');
  await writeFile(html, '<h1>hi</h1>');
  const paneUrl = `http://127.0.0.1:4321/${'a'.repeat(32)}/index.html`;
  const childUrl = `http://127.0.0.1:4321/${'a'.repeat(32)}/child.html`;
  const events = [];
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async () => paneUrl,
    publish: (event) => events.push(event),
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    delay: async () => {},
  });
  const currentProblems = () => events.at(-1)?.state?.tabs?.[0]?.problems ?? [];
  try {
    await service.execute({ sessionId: 's1', cwd: dir, action: 'open', input: { targets: ['index.html'] } });
    // External stylesheet 404 with outside network allowed (default) is recorded on screen, matching off-screen check.
    service.reportAssetFailure('https://cdn.example.com/missing.css', '404', [paneUrl]);
    // Foreign lease on the same loopback server is still rejected.
    service.reportAssetFailure('http://127.0.0.1:4321/other/x.css', '404', [paneUrl]);
    assert.deepEqual(
      currentProblems().map((p) => [p.kind, p.message]),
      [['asset-failed', 'https://cdn.example.com/missing.css (404)']]
    );

    // A nested child-frame navigation (200) must NOT clear the pane's earlier real error.
    service.reportNavigation(childUrl, 200, { childFrame: true });
    assert.equal(currentProblems().length, 1, 'child-frame 200 preserves earlier pane problems');

    // A nested child-frame 404 adds its own problem without clearing earlier ones.
    service.reportNavigation(`http://127.0.0.1:4321/${'a'.repeat(32)}/missing-frame.html`, 404, { childFrame: true });
    assert.equal(currentProblems().length, 2);

    // A direct pane-frame navigation DOES clear stale problems.
    service.reportNavigation(paneUrl, 200);
    assert.equal(currentProblems().length, 0);

    // When outside network is blocked, external failures are not double-recorded as asset-failed.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    service.reportAssetFailure('https://cdn.example.com/missing.css', 'net::ERR_BLOCKED_BY_CLIENT', [paneUrl]);
    assert.equal(currentProblems().length, 0);
  } finally {
    service.dispose();
    await rm(dir, { recursive: true, force: true });
  }
});

test('pageReadyScript skips cross-origin/sandboxed iframes and awaits fonts, same-origin frames, and ready condition', async () => {
  const runScript = (doc, options, extra = {}) =>
    vm.runInNewContext(pageReadyScript(options), {
      document: doc,
      requestAnimationFrame: (cb) => setImmediate(cb),
      ...extra,
    });

  // Cross-origin / sandboxed iframe (contentDocument === null or throws SecurityError) resolves immediately.
  const crossOriginFrame = {
    contentDocument: null,
    addEventListener() {
      throw new Error('must not wait for load on unreadable iframe');
    },
  };
  const throwingFrame = {
    get contentDocument() {
      throw new Error('SecurityError');
    },
    addEventListener() {
      throw new Error('must not wait for load on throwing iframe');
    },
  };
  const fast = await runScript({
    readyState: 'complete',
    fonts: { ready: Promise.resolve() },
    querySelectorAll: () => [crossOriginFrame, throwingFrame],
  });
  assert.equal(fast, true);

  // Waits for fonts, loading same-origin iframe, and chart/custom ready attribute via MutationObserver.
  let resolveFonts;
  const fontsReady = new Promise((resolve) => {
    resolveFonts = resolve;
  });
  let frameLoadListener = null;
  const childDoc = { readyState: 'loading', fonts: { ready: Promise.resolve() }, querySelectorAll: () => [] };
  const sameOriginFrame = {
    contentDocument: childDoc,
    addEventListener(event, fn) {
      if (event === 'load') frameLoadListener = fn;
    },
  };
  let readyAttr = false;
  let observerCallback = null;
  class FakeMutationObserver {
    constructor(cb) {
      observerCallback = cb;
    }
    observe() {}
    disconnect() {}
  }
  let settled = false;
  const waiting = runScript(
    {
      readyState: 'complete',
      documentElement: { hasAttribute: () => readyAttr },
      fonts: { ready: fontsReady },
      querySelectorAll: () => [sameOriginFrame],
    },
    { chart: true },
    { MutationObserver: FakeMutationObserver }
  ).then((value) => {
    settled = true;
    return value;
  });

  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false, 'waits while fonts, child iframe, and chart attribute are pending');
  resolveFonts();
  childDoc.readyState = 'complete';
  frameLoadListener?.();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false, 'still waits for chart ready attribute');
  readyAttr = true;
  observerCallback?.();
  assert.equal(await waiting, true);
});
