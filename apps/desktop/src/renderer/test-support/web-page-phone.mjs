// The phone's browser panel in a real Chrome, over a stand-in PC session and a stand-in page host (docs/remote-web-page.md §7).
import { once } from 'node:events';
import { createServer } from 'node:http';
import { basename } from 'node:path';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { launchPuppeteerBrowser } from './browser-launch.mjs';
import { build } from './cached-build.mjs';
import { freshContext } from './shared-chrome.mjs';

const HARNESS = `
import React, { useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { initUiLanguage, setUiLanguagePreference } from './i18n';
import { prefetchBrowserPane } from './lazy-widgets';
import { MarkdownLink, MarkdownSessionContext } from './MarkdownLink';
import { showBrowserPage } from './browser-page-view';
import { useMobileBack } from './mobile-back';
import { webPageLane } from './remote-web-page-client';
import { clearWebPageHost, forgetWebPageAddress } from './remote-web-page-frames';
import { SessionBrowserParkingHost, SessionBrowserSlot } from './session-browser-surfaces';
import { sheetWentBack } from './touch-gestures';
import { ToolActivityGroup } from './transcript-tool-ui';
import { useAgentBrowserSurfaceRequests } from './use-agent-browser-surface-requests';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces';
import ko from './locales/ko.json';

/** The PC's end of a session: it opens what it is asked for and answers every request with an empty 200. */
const pc = { silent: false, refuse: '', sent: [], session: null };
const say = (message, session = pc.session) => webPageLane.receive(session, { type: 'web-page', ...message });
const answer = (session, message) => {
  if (pc.silent) return;
  if (message.op === 'open' && pc.refuse) say({ op: 'refused', page: message.page, word: pc.refuse }, session);
  else if (message.op === 'open') say({ op: 'opened', page: message.page }, session);
  else if (message.op === 'request')
    say({ op: 'head', id: message.id, status: 200, statusText: 'OK', headers: [], end: true }, session);
};
const connect = (offer = true) => {
  const session = {
    async send(message) {
      pc.sent.push(message);
      queueMicrotask(() => answer(session, message));
    },
    async sendData(id) {
      pc.sent.push({ op: 'data', id });
    },
  };
  pc.session = session;
  webPageLane.opened(session, offer);
};

/** The PC's browser: one page per tab, its picture sent for every request of the stream. */
const browser = {
  url: 'https://example.com/',
  title: 'Example',
  tabs: null,
  picture: 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7',
  size: { width: 390, height: 700, viewportWidth: 390, viewportHeight: 700 },
};
const streams = [];
const controls = [];
const outside = [];
let onFrame = null;
let seq = 0;
const sendFrame = () => {
  const [mimeType, data] = browser.picture.slice(5).split(';base64,');
  const tab = { id: 'pc-1', title: browser.title, url: browser.url, active: true, loading: false, kind: 'page' };
  onFrame?.({
    sessionId: 's',
    seq: ++seq,
    frameId: 'f',
    documentId: browser.url,
    url: browser.url,
    title: browser.title,
    loading: false,
    canGoBack: false,
    canGoForward: false,
    ...browser.size,
    tabs: browser.tabs ?? [tab],
    image: { mimeType, data },
  });
};
const shows = () => document.querySelector('.remote-web-page')?.dataset.view ?? 'picture';
window.mixdogDesktop = {
  remoteBrowserSessionTabs: true,
  async remoteBrowserStream(id, options) {
    streams.push({ asks: options !== null, view: shows() });
    if (options) setTimeout(sendFrame, 1);
  },
  remoteBrowserStreamAck() {},
  onRemoteBrowserFrame(listener) {
    onFrame = listener;
    return () => { onFrame = null; };
  },
  async remoteBrowserControl(_id, input) {
    controls.push(input);
    if (input.type === 'navigate') {
      browser.url = input.url;
      if (browser.tabs) browser.tabs = browser.tabs.map((tab) => (tab.active ? { ...tab, url: input.url } : tab));
    }
    if (input.type === 'new-tab') {
      const [tab] = browser.tabs ?? [{ id: 'pc-1', title: browser.title, loading: false, kind: 'page' }];
      const others = (browser.tabs ?? [{ ...tab, url: browser.url }]).map((one) => ({ ...one, active: false }));
      browser.tabs = [...others, { ...tab, id: 'pc-' + (others.length + 1), url: 'about:blank', active: true }];
      browser.url = 'about:blank';
    }
    if (input.type === 'select-tab') {
      browser.tabs = browser.tabs.map((tab) => ({ ...tab, active: tab.id === input.tabId }));
      browser.url = browser.tabs.find((tab) => tab.active).url;
    }
    if (input.type === 'close-tab') return { remainingTabs: 0 };
    setTimeout(sendFrame, 1);
  },
  async openExternal(url) { outside.push(url); },
};

const search = new URLSearchParams(location.search);
const { default: RemoteBrowserPane } = search.has('chat') ? {} : await import('./RemoteBrowserPane');

function Phone() {
  const [open, setOpen] = useState(true);
  const [there, setThere] = useState(true);
  const sheet = useRef(null);
  window.phone.setOpen = setOpen;
  window.phone.setThere = setThere;
  useMobileBack(open, () => {
    if (sheetWentBack(sheet.current)) return false;
    setOpen(false);
  }, 'shell');
  return (
    <div
      ref={sheet}
      className="phone-sheet"
      data-open={open}
      style={{ position: 'fixed', inset: 0, display: open ? 'flex' : 'none', flexDirection: 'column' }}
    >
      {there && <RemoteBrowserPane sessionId="s" active={open} />}
    </div>
  );
}

/** A conversation with a link and the card of a page a tool call opened; the panel is one of the sheet's surfaces. */
const CALL = { kind: 'tool', id: 'c1', name: 'browser', status: 'done', result: 'ok' };
function Chat() {
  const surfaces = useSessionPaneSurfaces();
  const [surface, show] = useState('');
  const [href, setHref] = useState(search.get('chat'));
  window.phone.show = show;
  window.phone.setHref = setHref;
  useAgentBrowserSurfaceRequests({
    owners: [{ sessionId: 's', leafId: 'pane' }],
    focusedLeafId: 'pane',
    surfaces,
    prefetch: prefetchBrowserPane,
    select: (_leaf, name) => show(name),
  });
  const open = surface === 'browser';
  return (
    <MarkdownSessionContext.Provider value="s">
      <p className="chat-link"><MarkdownLink href={href}>the shop</MarkdownLink></p>
      <ToolActivityGroup
        key={href}
        items={[{ ...CALL, args: { action: 'navigate', url: href } }]}
        groupKey="g"
        disclosureScope="s"
        turnKey="t"
      />
      <div className="phone-sheet" style={{ position: 'fixed', inset: 0, display: surface ? 'flex' : 'none' }}>
        {surface === 'files' && <p>Files</p>}
        <SessionBrowserSlot controller={surfaces.browserSurfaces} sessionId="s" active={open} foreground={open} />
      </div>
      <SessionBrowserParkingHost controller={surfaces.browserSurfaces} />
    </MarkdownSessionContext.Provider>
  );
}

window.phone = {
  pc,
  say,
  connect,
  keep: () => webPageLane.kept(pc.session),
  resume: () => webPageLane.resumed(pc.session),
  end: () => webPageLane.ended(pc.session),
  /** What each frame drawn from the next tap on shows of the panel. */
  watch() {
    const drawn = [];
    const look = () => {
      const open = document.querySelector('.phone-sheet').style.display === 'flex';
      if (open && document.querySelector('.browser-pane')) drawn.push(shows());
      requestAnimationFrame(look);
    };
    addEventListener('click', () => requestAnimationFrame(look), { capture: true, once: true });
    return drawn;
  },
  lane: webPageLane,
  browser,
  streams,
  controls,
  outside,
  sendFrame,
  shows,
  unpair: clearWebPageHost,
  pair: forgetWebPageAddress,
  /** The press of "View" on a page an agent opened. */
  viewAgentPage: (tabId) => showBrowserPage({ viewer: 's', owner: 's', ownerName: '', tabId }),
};
localStorage.setItem('mixdog.remote-device', 'pc-one');
if (search.has('chat')) window.mixdogRemoteServer = location.origin;
if (!search.has('away')) connect();
setUiLanguagePreference(search.has('ko') ? 'ko' : 'en');
await initUiLanguage(async () => ({ default: ko }));
createRoot(document.getElementById('root')).render(search.has('chat') ? <Chat /> : <Phone />);
`;

/** Before the app's script: \`hurry[ms]\` is what a timer of \`ms\` takes instead, and what the page must let go of is counted. */
const WATCH = `
window.hurry = {};
const timeout = window.setTimeout;
window.setTimeout = (call, ms, ...rest) => timeout(call, window.hurry[ms] ?? ms, ...rest);
window.held = { listeners: 0, channels: 0 };
const { addEventListener: add, removeEventListener: remove } = window;
window.addEventListener = function (type, ...rest) { if (type === 'message') held.listeners += 1; return add.call(this, type, ...rest); };
window.removeEventListener = function (type, ...rest) { if (type === 'message') held.listeners -= 1; return remove.call(this, type, ...rest); };
const Native = window.BroadcastChannel;
window.BroadcastChannel = class extends Native {
  constructor(name) { super(name); held.channels += 1; }
  close() { held.channels -= 1; super.close(); }
};
if (location.search.includes('sentinel')) delete window.CloseWatcher;
`;

/** The page host's side of §5, without a worker: a document is served by the server itself once its ticket is allowed. */
const BOOT = `<!doctype html><script>
const MAIN = location.origin.replace('//page.', '//');
const say = (t, more) => parent.postMessage({ mx: 1, t, ...more }, MAIN);
window.heard = [];
window.link = null;
addEventListener('message', async ({ source, origin, data, ports }) => {
  if (source !== parent || origin !== MAIN || data?.mx !== 1) return;
  if (data.t === 'prepare') {
    if (data.session) sessionStorage.clear();
    const answer = await fetch('/__mx/prepare?' + new URLSearchParams({ clear: data.clear, cookies: JSON.stringify(data.cookies ?? null) }));
    say('prepared', await answer.json());
  } else if (data.t === 'link') {
    link = ports[0];
    link.onmessage = async ({ data: message }) => {
      heard.push(message);
      if (message.t !== 'allow') return;
      if (message.path !== undefined) await fetch('/__mx/ticket?' + new URLSearchParams(message));
      link.postMessage({ t: 'allowed', ticket: message.ticket });
      if (message.path === undefined) return;
      await fetch('/__mx/entered?ticket=' + message.ticket);
      link.postMessage({ t: 'entered', ticket: message.ticket });
    };
    say('linked');
  }
});
say('hello');
</script>`;

/** A page of the PC with the part of the page script that tells the parent. \`/quiet\` never says that it is drawn. */
const PAGE = `<!doctype html><meta name="viewport" content="width=device-width"><title>Shop</title><h1>Shop</h1><script>
const MAIN = location.origin.replace('//page.', '//');
const say = (t, more, ports = []) => top.postMessage({ mx: 1, t, ...more }, MAIN, ports);
const tell = () => say('location', {
  path: location.pathname + location.search + location.hash,
  title: document.title + location.pathname,
  canGoBack: navigation.canGoBack,
  canGoForward: navigation.canGoForward,
});
window.heard = [];
addEventListener('message', ({ source, origin, data }) => {
  if (source !== top || origin !== MAIN || data?.mx !== 1) return;
  heard.push(data);
  if (data.t !== 'go') return;
  if (data.to === 'back' || data.to === 'forward') navigation[data.to]();
  else if (data.to === 'reload') location.reload();
});
navigation.addEventListener('currententrychange', tell);
tell();
say('loading', { on: false });
if (location.pathname !== '/quiet') say('painted');
</script>`;

const UNSERVED = `<!doctype html><script>
top.postMessage({ mx: 1, t: 'unserved' }, location.origin.replace('//page.', '//'));
</script>`;

/** The panel's code is a chunk of its own, as in the app; no other lazily loaded part is there. */
const onlyPanelChunk = {
  name: 'only-panel-chunk',
  setup(builder) {
    builder.onResolve({ filter: /.*/ }, ({ kind, path }) =>
      kind === 'dynamic-import' && !/^\.\/(?:BrowserPane\.lazy|RemoteBrowserPane)$/.test(path)
        ? { path, external: true }
        : null
    );
  },
};

let built = null;
async function buildApp() {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  const assets = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'esm',
      splitting: true,
      jsx: 'automatic',
      outdir: 'web-page',
      define: { 'process.env.NODE_ENV': '"production"' },
      loader: assets,
      plugins: [testVirtualModules, onlyPanelChunk],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css"; @import "./pane-side-dock-bottom.css"; @import "./mobile-web-runtime.css"; @import "./desktop/32-browser-pane.css";',
      },
      outfile: 'web-page.css',
      bundle: true,
      write: false,
      logLevel: 'error',
      loader: { ...assets, '.jpg': 'dataurl' },
    }),
  ]);
  const css = [styles, bundle].flatMap((result) => result.outputFiles.filter((file) => file.path.endsWith('.css')));
  return {
    css: css.map((file) => file.text).join('\n'),
    scripts: new Map(
      bundle.outputFiles
        .filter((file) => file.path.endsWith('.js'))
        .map((file) => [`/${basename(file.path)}`, file.text])
    ),
  };
}

/** Main host and page host on one port: `localhost` and `page.localhost`. `pageHost` answers for the page host instead of the
 *  stand-in. */
export async function serveRelay(t, { pageHost } = {}) {
  built ??= buildApp();
  const app = await built;
  const relay = {
    ...{
      offered: true,
      prepared: { ok: true },
      unserved: false,
      prepares: [],
      cookies: [],
      boots: 0,
      tickets: new Map(),
    },
    /** Whether the page frame's navigation meets the worker. */
    meets: true,
    /** What an answer waits for: that of the offer, and scripts from now on. */
    hold: { offer: null, scripts: null, prepare: null },
    /** The devices the offer was asked for. */
    asked: [],
    scripts: [],
  };
  /** By ticket: settled once its navigation met the worker. */
  const entries = new Map();
  const entry = (ticket) => {
    if (!entries.has(ticket)) entries.set(ticket, Promise.withResolvers());
    return entries.get(ticket);
  };
  const shell = `<!doctype html><html data-mixdog-mobile-tabs data-mixdog-theme="basic"><head><meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1"><style>${app.css}</style><script>${WATCH}</script></head>
    <body><div id="root"></div><script type="module" src="/stdin.js"></script></body></html>`;
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, `http://${request.headers.host}`);
    const send = (status, type, body, headers = {}) => {
      response.writeHead(status, { 'content-type': type, 'cache-control': 'no-store', ...headers });
      response.end(body);
    };
    const html = 'text/html; charset=utf-8';
    if (!url.hostname.startsWith('page.')) {
      if (url.pathname === '/web-page') {
        relay.asked.push(url.searchParams.get('device'));
        await relay.hold.offer;
        send(relay.offered ? 200 : 404, 'application/json', JSON.stringify({ v: 1, host: `page.${url.hostname}` }));
      } else if (app.scripts.has(url.pathname)) {
        relay.scripts.push(url.pathname);
        await relay.hold.scripts;
        send(200, 'text/javascript; charset=utf-8', app.scripts.get(url.pathname));
      } else send(url.pathname === '/' ? 200 : 404, html, shell);
      return;
    }
    if (pageHost) return pageHost(request, url, send);
    if (url.pathname === '/__mx/boot.html') {
      relay.boots += 1;
      send(200, html, BOOT);
    } else if (url.pathname === '/__mx/prepare') {
      relay.prepares.push(url.searchParams.get('clear') === 'true');
      relay.cookies.push(JSON.parse(url.searchParams.get('cookies')));
      await relay.hold.prepare;
      send(200, 'application/json', JSON.stringify(relay.prepared));
    } else if (url.pathname === '/__mx/ticket') {
      relay.tickets.set(url.searchParams.get('ticket'), url.searchParams.get('path'));
      send(200, 'text/plain', '');
    } else if (url.pathname === '/__mx/entered') {
      await entry(url.searchParams.get('ticket')).promise;
      send(200, 'text/plain', '');
    } else if (url.pathname.startsWith('/__mx/enter/')) {
      const ticket = url.pathname.split('/').at(-1);
      const path = relay.tickets.get(ticket);
      relay.tickets.delete(ticket);
      if (path === undefined || relay.unserved) send(200, html, UNSERVED);
      else {
        if (relay.meets) entry(ticket).resolve();
        send(302, html, '', { location: path });
      }
    } else send(200, html, PAGE);
  });
  // `once` rejects on an 'error' event, which node:test can otherwise fail to tie to the case: the case then waits for ever.
  await once(server.listen(0, '127.0.0.1'), 'listening');
  const { port } = server.address();
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  relay.origin = `http://localhost:${port}`;
  relay.pageOrigin = `http://page.localhost:${port}`;
  return relay;
}

/** Chrome asks for `localhost` on ::1 too, where a port that is free on 127.0.0.1 can be another program's. */
const LOOPBACK = '--host-resolver-rules=MAP localhost 127.0.0.1, MAP *.localhost 127.0.0.1';

export const phoneContext = (t) =>
  freshContext(t, {
    launch: (options) => launchPuppeteerBrowser(puppeteer, { ...options, args: [LOOPBACK] }),
  });

/** A phone showing its browser panel, or a conversation that names `chat`, with what a test does and asks. */
export async function openPhone(t, { relay, context, search = '', chat } = {}) {
  relay ??= await serveRelay(t);
  context ??= await phoneContext(t);
  const page = await context.newPage();
  page.setDefaultTimeout(15_000);
  await page.emulateMediaFeatures([{ name: 'prefers-color-scheme', value: 'dark' }]);
  await page.emulate({
    userAgent:
      'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36',
    viewport: { width: 390, height: 844, deviceScaleFactor: 2, isMobile: true, hasTouch: true },
  });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  if (chat) {
    await page.goto(`${relay.origin}/?chat=${encodeURIComponent(chat)}${search}`);
    await page.waitForSelector('.transcript-browser-page-open');
  } else {
    await page.goto(`${relay.origin}/${search}`);
    await page.waitForSelector('.browser-pane-address');
    await page.waitForFunction(() => window.phone.streams.some(({ asks }) => asks));
  }

  const phone = {
    page,
    relay,
    context,
    errors,
    run: (call, ...args) => page.evaluate(call, ...args),
    view: () => page.evaluate(() => window.phone.shows()),
    shows: (view) => page.waitForFunction((name) => window.phone.shows() === name, {}, view),
    until: (check, ...args) => page.waitForFunction(check, {}, ...args),
    text: (selector) => page.$eval(selector, (element) => element.textContent),
    /** A press by finger, once one would meet it there: a card just set still opens. */
    async tap(selector) {
      await phone.until((name) => {
        const box = document.querySelector(name)?.getBoundingClientRect();
        return box && document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)?.closest(name);
      }, selector);
      await page.tap(selector);
    },
    async go(address) {
      await page.$eval('.browser-pane-address', (input) => input.focus());
      await page.$eval('.browser-pane-address', (input) => input.select());
      await page.keyboard.type(address);
      await page.keyboard.press('Enter');
    },
    /** Opens the ⋯ menu; the labels of its rows and whether each is checked. */
    async menu() {
      await page.click('.dock-header-more');
      await page.waitForSelector('.dock-header-menu');
      return page.$$eval('.dock-header-menu > button', (rows) =>
        rows.map((row) => [row.textContent, row.getAttribute('aria-checked')])
      );
    },
    async pick(label) {
      await page.evaluate((name) => {
        [...document.querySelectorAll('.dock-header-menu > button')].find((row) => row.textContent === name).click();
      }, label);
    },
    /** The frames of the page host: the hidden one and the page's. */
    frame: (part) =>
      page.frames().find((frame) => frame.url().startsWith(relay.pageOrigin) && frame.url().includes(part)),
    boot: () => phone.frame('/__mx/boot.html'),
    pageFrame: () =>
      page
        .frames()
        .find(
          (frame) => frame.url().startsWith(relay.pageOrigin) && !new URL(frame.url()).pathname.startsWith('/__mx')
        ),
    sent: (op) => page.evaluate((name) => window.phone.pc.sent.filter((message) => message.op === name), op),
    /** What a page leaves behind that is over. */
    left: () =>
      page.evaluate(async () => ({
        frames: document.querySelectorAll('iframe').length + window.length,
        locks: (await navigator.locks.query()).held.length,
        ...window.held,
      })),
    /** Requests of the picture stream made while a page was shown. */
    strays: () =>
      page.evaluate(() => window.phone.streams.filter(({ asks, view }) => asks && view !== 'picture').length),
    pictures: () => page.evaluate(() => window.phone.streams.filter(({ asks }) => asks).length),
  };
  return phone;
}
