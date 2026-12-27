// Off-screen visualize renders (thumbnails, inspections, exports) share one
// session: Electron never frees a session, so a partition per render kept its
// network context and pooled sockets for the life of the app. Each render
// still runs at an origin of its own (no storage shared) and judges its own
// requests.
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

const sessions = new Map();
const windows = [];
const netFetched = [];
const sessionFetched = [];

function fakeSession(partition, options) {
  const listeners = {};
  return {
    partition,
    options,
    listeners,
    cleared: [],
    webRequest: {
      onBeforeRequest: (_filter, listener) => (listeners.before = listener),
      onCompleted: (_filter, listener) => (listeners.completed = listener),
      onErrorOccurred: (_filter, listener) => (listeners.error = listener),
      onBeforeSendHeaders: (_filter, listener) => (listeners.sendHeaders = listener),
      onHeadersReceived: (_filter, listener) => (listeners.headersReceived = listener),
    },
    protocol: { handle: (scheme, handler) => (listeners[scheme] = handler) },
    setPermissionRequestHandler: (handler) => (listeners.permission = handler),
    setPermissionCheckHandler: (handler) => (listeners.permissionCheck = handler),
    async fetch(input, init) {
      const url = typeof input === 'string' ? input : input.url;
      sessionFetched.push({
        partition,
        url,
        method: init?.method,
        headers: init?.headers ? Object.fromEntries(new Headers(init.headers)) : undefined,
        redirect: init?.redirect,
        cache: init?.cache,
        credentials: init?.credentials,
        bypassCustomProtocolHandlers: init?.bypassCustomProtocolHandlers,
      });
      return new Response(`from ${url}`);
    },
    async clearData(filter) {
      this.cleared.push(filter);
    },
  };
}

const fakeNet = {
  async fetch(input, init) {
    const url = typeof input === 'string' ? input : input.url;
    netFetched.push({
      url,
      method: init?.method,
      redirect: init?.redirect,
      cache: init?.cache,
      credentials: init?.credentials,
      bypassCustomProtocolHandlers: init?.bypassCustomProtocolHandlers,
    });
    return new Response(`from ${url}`);
  },
};

function fromPartition(partition, options) {
  if (!sessions.has(partition)) sessions.set(partition, fakeSession(partition, options));
  return sessions.get(partition);
}

/** What the session's own `http` handler answers the request `url` of the window `webContentsId`, once that is admitted. */
async function answered(session, url, webContentsId, headers = {}) {
  const id = ++requestId;
  let refused;
  session.listeners.before({ id, url, webContentsId }, ({ cancel }) => (refused = cancel));
  assert.equal(refused, false);
  const response = await session.listeners.http(new Request(url, { headers }));
  const settle = () => session.listeners.completed({ id, url, webContentsId, statusCode: 200, error: 'net::OK' });
  return { response, settle };
}
const served = async (session, url, webContentsId) => {
  const { response, settle } = await answered(session, url, webContentsId);
  const text = await response.text();
  settle();
  return text;
};

/** While set, every window waits on it once loaded (renders kept open). */
let hold = null;
let onLive = null;
const live = [];

let requestId = 0;
/** Whether the session admits `url` for the window `webContentsId`; an admitted request then finishes, unless `pending`. */
function admitted(session, url, webContentsId, pending = false) {
  let decision;
  const id = ++requestId;
  session.listeners.before({ id, url, webContentsId }, (answer) => (decision = !answer.cancel));
  if (decision && !pending) session.listeners.completed({ id, url, webContentsId, statusCode: 200, error: 'net::OK' });
  return decision;
}

let passwordCheckHook = null;
let loadUrlHook = null;

class FakeWindow {
  constructor(options) {
    const preferences = options.webPreferences;
    this.session = preferences.session ?? fromPartition(preferences.partition);
    this.requests = [];
    this.loaded = null;
    this.servedDuring = null;
    this.events = {};
    this.captures = 0;
    this.webContents = {
      id: windows.length + 1,
      session: this.session,
      on: (name, handler) => {
        const handlers = this.events[name] ?? [];
        handlers.push(handler);
        this.events[name] = handlers;
      },
      setWindowOpenHandler: () => undefined,
      getURL: () => this.current ?? this.loaded,
      executeJavaScript: async (script) => {
        if (passwordCheckHook && script.includes('input[type="password"]')) return passwordCheckHook(script, this);
        if (script.startsWith('document.readyState')) return true;
        return false;
      },
      capturePage: async () => {
        this.captures += 1;
        const bytes = Buffer.from('png');
        return {
          getSize: () => ({ width: 10 }),
          isEmpty: () => false,
          toBitmap: () => bytes,
          toPNG: () => bytes,
        };
      },
    };
    windows.push(this);
  }
  emit(name, ...args) {
    for (const handler of this.events[name] ?? []) handler(...args);
  }
  async loadURL(url) {
    const { id } = this.webContents;
    this.loaded = url;
    this.requests.push(['own', admitted(this.session, `${url}asset.css`, id)]);
    this.requests.push(['foreign', admitted(this.session, 'http://127.0.0.1:9/elsewhere.js', id)]);
    // A service or shared worker's request names no window: no render owns it.
    this.requests.push(['windowless', admitted(this.session, `${new URL(url).origin}/sw.js`, undefined)]);
    this.servedDuring = await served(this.session, `${url}asset.css?v=1`, id);
    if (loadUrlHook) await loadUrlHook(this, url);
    if (hold) {
      live.push(this);
      onLive?.();
      await hold;
    }
  }
  getBounds() {
    return { x: 0, y: 0, width: 1280, height: 800 };
  }
  setContentSize() {}
  isDestroyed() {
    return this.gone === true;
  }
  destroy() {
    if (this.gone) throw new TypeError('Object has been destroyed');
    this.gone = true;
    this.emit('destroyed');
  }
}

globalThis.__exportRenderElectron = { BrowserWindow: FakeWindow, net: fakeNet, session: { fromPartition } };
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,export const BrowserWindow=globalThis.__exportRenderElectron.BrowserWindow;' +
            'export const net=globalThis.__exportRenderElectron.net;' +
            'export const session=globalThis.__exportRenderElectron.session;' +
            'export const screen={getDisplayMatching:()=>({scaleFactor:1})};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { OFFSCREEN_FETCH_PARTITION, OFFSCREEN_PARTITION } = await import('../offscreen-partition.ts');
const { renderFileSnapshot } = await import('../file-snapshot.ts');
const { actPageOffscreen, inspectPageOffscreen, renderPageThumbnail } = await import('./export-render.ts');
const { pathToFileURL } = await import('node:url');
const { tmpdir } = await import('node:os');
const { join } = await import('node:path');

test('repeated off-screen renders and file snapshots share one non-persistent session', async () => {
  await renderPageThumbnail('http://127.0.0.1:4100/a/', false, { quietMs: 5 });
  await renderPageThumbnail('http://127.0.0.1:4100/b/', false, { quietMs: 5 });
  await inspectPageOffscreen('http://127.0.0.1:4100/c/', false, 'true');
  const file = join(tmpdir(), 'shared-partition-check.html');
  await renderFileSnapshot({
    fileUrl: pathToFileURL(file).href,
    root: tmpdir(),
    signal: new AbortController().signal,
  });
  assert.equal(windows.length, 4);
  assert.equal(new Set(windows.map((window) => window.session)).size, 1);
  // One shared non-persistent render partition and one dedicated non-persistent fetch partition, both uncached.
  assert.equal(sessions.size, 2);
  const shared = sessions.get(OFFSCREEN_PARTITION);
  const fetchSession = sessions.get(OFFSCREEN_FETCH_PARTITION);
  assert.ok(shared);
  assert.ok(fetchSession);
  assert.equal(shared.partition.startsWith('persist:'), false);
  assert.deepEqual(shared.options, { cache: false });
  assert.equal(fetchSession.partition.startsWith('persist:'), false);
  assert.deepEqual(fetchSession.options, { cache: false });

  // Both permission request and permission check handlers deny all permissions.
  for (const ses of [shared, fetchSession]) {
    let granted = true;
    ses.listeners.permission(null, 'notifications', (decision) => (granted = decision));
    assert.equal(granted, false);
    assert.equal(ses.listeners.permissionCheck(null, 'notifications', '', {}), false);
  }
});

test('every render loads at an origin of its own, served from its page only while it runs', async () => {
  windows.length = 0;
  const shared = sessions.get(OFFSCREEN_PARTITION);
  const fetchedBefore = sessionFetched.length;
  const netFetchedBefore = netFetched.length;
  // Two at once, then one later: the same page each time.
  await Promise.all([
    renderPageThumbnail('http://127.0.0.1:4100/tok/page.html', false, { quietMs: 5 }),
    renderPageThumbnail('http://127.0.0.1:4100/tok/page.html', false, { quietMs: 5 }),
  ]);
  await renderPageThumbnail('http://127.0.0.1:4100/tok/page.html', false, { quietMs: 5 });
  const origins = windows.map((window) => new URL(window.loaded).origin);
  assert.equal(new Set(origins).size, 3, `three renders, three origins: ${origins}`);
  for (const [index, window] of windows.entries()) {
    assert.match(origins[index], /^http:\/\/[\da-f]{32}\.localhost$/);
    assert.equal(new URL(window.loaded).pathname, '/tok/page.html');
    assert.equal(window.servedDuring, 'from http://127.0.0.1:4100/tok/page.htmlasset.css?v=1');
  }
  assert.equal(netFetched.length, netFetchedBefore, 'http fetches never go through electronNet.fetch / defaultSession');
  assert.deepEqual(
    sessionFetched
      .slice(fetchedBefore)
      .map(({ partition, method, redirect, cache, credentials, bypassCustomProtocolHandlers }) => [
        partition,
        method,
        redirect,
        cache,
        credentials,
        bypassCustomProtocolHandlers,
      ]),
    [
      [OFFSCREEN_FETCH_PARTITION, 'GET', 'manual', 'no-store', 'omit', true],
      [OFFSCREEN_FETCH_PARTITION, 'GET', 'manual', 'no-store', 'omit', true],
      [OFFSCREEN_FETCH_PARTITION, 'GET', 'manual', 'no-store', 'omit', true],
    ]
  );
  // Released: no longer served, and what its page stored is dropped.
  for (const origin of origins) {
    assert.equal((await shared.listeners.http(new Request(`${origin}/tok/page.html`))).status, 404);
    assert.ok(shared.cleared.some((filter) => filter.origins?.length === 1 && filter.origins[0] === origin));
  }
  // Any other http address goes out through the isolated fetch session cookieless and uncached.
  const outside = 'http://example.test/a.js';
  let answer;
  loadUrlHook = async (window) => {
    answer = await served(shared, outside, window.webContents.id);
  };
  try {
    await inspectPageOffscreen('http://127.0.0.1:4100/tok/page.html', true, 'true');
  } finally {
    loadUrlHook = null;
  }
  assert.equal(answer, `from ${outside}`);
  const fetched = sessionFetched.length;
  assert.equal((await shared.listeners.http(new Request(outside))).type, 'error', 'no render asks for it any more');
  assert.equal(sessionFetched.length, fetched);
  assert.equal(netFetched.length, netFetchedBefore);
  assert.equal(sessionFetched.at(-1).partition, OFFSCREEN_FETCH_PARTITION);
  assert.equal(sessionFetched.at(-1).cache, 'no-store');
  assert.equal(sessionFetched.at(-1).credentials, 'omit');
  assert.equal(sessionFetched.at(-1).bypassCustomProtocolHandlers, true);
});

test('each render filters its own requests on the shared session, overlapping renders included', async () => {
  windows.length = 0;
  const [first, second] = await Promise.all([
    inspectPageOffscreen('http://127.0.0.1:4101/x/', false, 'true'),
    inspectPageOffscreen('http://127.0.0.1:9/y/', true, 'true'),
  ]);
  assert.deepEqual(windows[0].requests, [
    ['own', true],
    ['foreign', false],
    ['windowless', false],
  ]);
  assert.deepEqual(windows[1].requests, [
    ['own', true],
    ['foreign', true],
    ['windowless', false],
  ]);
  assert.equal(first.problems.length, 1);
  assert.match(first.problems[0], /^blocked request: /);
  assert.deepEqual(second.problems, []);

  const shared = windows[0].session;
  const origin = new URL(windows[0].loaded).origin;
  // A finished render's window and origin, and a request no render owns, are refused.
  assert.equal(admitted(shared, `${origin}/x/late.js`, windows[0].webContents.id), false);
  assert.equal(admitted(shared, `${origin}/x/worker.js`, undefined), false);
  assert.equal(admitted(shared, 'http://127.0.0.1:4101/x/worker.js', undefined), false);
});

/** Two renders kept open at once, `network` allowed for the first only. */
async function twoLive(check) {
  windows.length = 0;
  live.length = 0;
  let release;
  hold = new Promise((resolve) => (release = resolve));
  const bothLive = new Promise((resolve) => (onLive = () => live.length === 2 && resolve()));
  const renders = Promise.all([
    inspectPageOffscreen('http://127.0.0.1:4102/a/', true, 'true'),
    inspectPageOffscreen('http://127.0.0.1:4102/b/', false, 'true'),
  ]);
  await bothLive;
  try {
    const [a, b] = windows;
    await check({ a, b, origin: (window) => new URL(window.loaded).origin, shared: a.session });
  } finally {
    hold = null;
    onLive = null;
    release();
    await renders;
  }
}

test('a request toward another live render is refused, from a window or from none', async () => {
  await twoLive(({ a, b, origin, shared }) => {
    // Even with network allowed, another render's origin is not an address.
    assert.equal(admitted(shared, `${origin(b)}/b/secret.json`, a.webContents.id), false);
    assert.equal(admitted(shared, `${origin(a)}/a/own.json`, a.webContents.id), true);
    // A request without a window is judged by no render: not by the one it targets.
    assert.equal(admitted(shared, `${origin(b)}/b/secret.json`, undefined), false);
    assert.equal(admitted(shared, `${origin(a)}/a/own.json`, undefined), false);
  });
});

test('no off-screen request carries or sets a cookie, and frames of other origins run sandboxed', async () => {
  await twoLive(({ a, origin, shared }) => {
    let sent;
    shared.listeners.sendHeaders(
      {
        url: 'https://cdn.example.test/x.js',
        webContentsId: a.webContents.id,
        requestHeaders: { Cookie: 'k=1', Accept: '*/*' },
      },
      (answer) => (sent = answer.requestHeaders)
    );
    assert.deepEqual(sent, { Accept: '*/*' });
    const received = (url, resourceType, responseHeaders) => {
      let headers;
      shared.listeners.headersReceived(
        { url, resourceType, webContentsId: a.webContents.id, responseHeaders },
        (answer) => (headers = answer.responseHeaders)
      );
      return headers;
    };
    assert.deepEqual(
      received('https://cdn.example.test/x.js', 'script', {
        'set-cookie': ['k=1'],
        'Content-Type': ['text/javascript'],
      }),
      {
        'Content-Type': ['text/javascript'],
      }
    );
    assert.deepEqual(
      received('https://embed.example.test/', 'subFrame', { 'content-security-policy': ["default-src 'self'"] }),
      {
        'content-security-policy': [
          "default-src 'self'",
          'sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-presentation',
        ],
      }
    );
    // The render's own frames keep its origin (and their script cookies).
    assert.deepEqual(received(`${origin(a)}/a/inner.html`, 'subFrame', {}), {});
  });
});

test("an off-screen act follows the page's own links only within the lease it was opened from; inspect stays put", async () => {
  /** Whether each navigation the page starts is let through. */
  const navigations = (targets) => {
    const window = windows.at(-1);
    const origin = new URL(window.loaded).origin;
    return targets.map((target) => {
      const event = { prevented: false, preventDefault: () => (event.prevented = true) };
      const url = target.replace('ORIGIN', origin);
      window.emit('will-navigate', event, url);
      return [target, !event.prevented];
    });
  };
  const targets = ['ORIGIN/lease/next.html', 'ORIGIN/other/page.html', 'https://example.com/'];
  const act = async (allowNetwork, work = async () => navigations(targets), capture = false) =>
    (
      await actPageOffscreen('http://127.0.0.1:4100/lease/page.html', allowNetwork, work, {
        viewport: { width: 400, height: 300 },
        capture: () => capture,
      })
    ).data.result;

  for (const allowNetwork of [false, true]) {
    assert.deepEqual(
      await act(allowNetwork),
      [
        ['ORIGIN/lease/next.html', true],
        ['ORIGIN/other/page.html', false],
        ['https://example.com/', false],
      ],
      `network ${allowNetwork ? 'allowed' : 'blocked'}`
    );
  }

  // The address moved off the lease without a navigation (history.pushState): no step or picture runs there.
  const leave = () => {
    const window = windows.at(-1);
    window.current = `${new URL(window.loaded).origin}/other/page.html`;
  };
  const stepped = await act(false, async (exec) => {
    await exec('first');
    leave();
    return exec('second').then(
      () => 'ran',
      (error) => error.message
    );
  });
  assert.match(stepped, /left the address it was opened at before this step/);
  // A requested final picture is not taken there either; the steps' report is kept.
  let captures;
  const reported = await actPageOffscreen(
    'http://127.0.0.1:4100/lease/page.html',
    false,
    async (exec) => {
      await exec('first');
      leave();
      captures = windows.at(-1).captures;
      return exec('second').then(
        () => ['ran'],
        (error) => ['done', error.message]
      );
    },
    { viewport: { width: 400, height: 300 }, capture: () => true }
  );
  assert.deepEqual(reported.data, {
    result: ['done', 'the page left the address it was opened at before this step'],
  });
  assert.equal(windows.at(-1).captures, captures, 'no picture of the other page');

  let read = [];
  loadUrlHook = async () => {
    read = navigations(targets);
  };
  try {
    await inspectPageOffscreen('http://127.0.0.1:4100/lease/page.html', true, 'true');
  } finally {
    loadUrlHook = null;
  }
  assert.deepEqual(
    read.map(([, allowed]) => allowed),
    [false, false, false],
    'a reading or export never leaves the page it loaded'
  );
});

test('renderPageThumbnail returns a typed refusal and never captures when the password check fails or returns non-false (req 1)', async () => {
  windows.length = 0;
  try {
    // Normal page settles across two matching captures and returns { refused: false, data }.
    passwordCheckHook = null;
    const ok = await renderPageThumbnail('http://127.0.0.1:4100/ok/', false, { quietMs: 5 });
    assert.equal(ok.refused, false);
    assert.deepEqual(ok.data, Buffer.from('png'));
    assert.equal(windows.at(-1).captures, 2);

    // Rejected password check fails closed without calling capturePage.
    passwordCheckHook = async () => {
      throw new Error('execution failed');
    };
    const rejected = await renderPageThumbnail('http://127.0.0.1:4100/err/', false, { quietMs: 5 });
    assert.deepEqual(rejected, { refused: true });
    assert.equal(windows.at(-1).captures, 0);

    // Non-false return value fails closed without calling capturePage.
    passwordCheckHook = async () => undefined;
    const ambiguous = await renderPageThumbnail('http://127.0.0.1:4100/undef/', false, { quietMs: 5 });
    assert.deepEqual(ambiguous, { refused: true });
    assert.equal(windows.at(-1).captures, 0);

    // A password field appearing during capturePage is caught by post-capture check and dropped.
    let checks = 0;
    passwordCheckHook = async () => {
      checks += 1;
      return checks >= 2;
    };
    const midCapture = await renderPageThumbnail('http://127.0.0.1:4100/mid/', false, { quietMs: 5 });
    assert.deepEqual(midCapture, { refused: true });
    assert.equal(windows.at(-1).captures, 1);
  } finally {
    passwordCheckHook = null;
  }
});
