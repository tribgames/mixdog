/**
 * Real off-screen renders and snapshots in one Electron run: what a later or
 * an overlapping render of another artifact finds in origin-scoped storage,
 * and how many connections repeated renders open to the page server (here a
 * loopback stand-in for the core's page server: one origin, a token per page
 * folder). Prints one OFFSCREEN_ISOLATION_RESULT line.
 */
import { subscribe } from 'node:diagnostics_channel';
import { constants, copyFile, mkdir, open, readFile, writeFile } from 'node:fs/promises';
import { createServer as createHttpServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { createServer as createHttpsServer } from 'node:https';
import type { AddressInfo, Socket } from 'node:net';
import { extname, join, normalize } from 'node:path';
import { pathToFileURL } from 'node:url';
import { app, BrowserWindow, nativeImage, session } from 'electron';

import { renderFileSnapshot } from '../../file-snapshot';
import { actPageOffscreen, inspectPageOffscreen, renderPageThumbnail } from '../export-render';

const directory = process.env.OFFSCREEN_ISOLATION_DIRECTORY as string;
app.setPath('userData', join(directory, 'user-data'));
app.on('window-all-closed', () => undefined);
// An external site on a name of its own, served from this process.
const EXTERNAL = 'cookies.test';
app.commandLine.appendSwitch('host-resolver-rules', `MAP ${EXTERNAL} 127.0.0.1`);
// A system proxy would resolve EXTERNAL itself, past the rule above.
app.commandLine.appendSwitch('no-proxy-server');
// A self-signed test certificate for EXTERNAL (P-256, valid to 2126).
const EXTERNAL_KEY = `-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgSwQZJpIAlCqcqhwz
uT+uxP1StopnjAo10tbsOUYn3H+hRANCAARvOl420e45ailgY+H+ohh/FlKNG1s8
ArzY9fzMO5vx/PAyaHqDPIgNuRD/0hGiZIP2SLUKU9WkZ+vjEnPkm5bV
-----END PRIVATE KEY-----`;
const EXTERNAL_CERT = `-----BEGIN CERTIFICATE-----
MIIBnjCCAUSgAwIBAgIUS2X7QZvK4gnpXF25UarZPxO8kxEwCgYIKoZIzj0EAwIw
FzEVMBMGA1UEAwwMY29va2llcy50ZXN0MCAXDTI2MTEwNDIzMzYxNFoYDzIxMjYx
MDExMjMzNjE0WjAXMRUwEwYDVQQDDAxjb29raWVzLnRlc3QwWTATBgcqhkjOPQIB
BggqhkjOPQMBBwNCAARvOl420e45ailgY+H+ohh/FlKNG1s8ArzY9fzMO5vx/PAy
aHqDPIgNuRD/0hGiZIP2SLUKU9WkZ+vjEnPkm5bVo2wwajAdBgNVHQ4EFgQUukBY
fpgvcOB+h1oCINYJiRthxcUwHwYDVR0jBBgwFoAUukBYfpgvcOB+h1oCINYJiRth
xcUwDwYDVR0TAQH/BAUwAwEB/zAXBgNVHREEEDAOggxjb29raWVzLnRlc3QwCgYI
KoZIzj0EAwIDSAAwRQIhAI2a5LMvW5HAubJOY2f3dnK+LiQi8LZOxilelabX6EpG
AiBMlJWsFiOBkDahMhXSFU2jA0JuJAwj0aHZG+xwXcn48A==
-----END CERTIFICATE-----`;

/** What the external site saw: each request's render tag and Cookie header. */
const externalSeen: Array<{ tag: string; path: string; cookie: string }> = [];

/** Sets a cookie named after the requesting render on every answer; a frame
 *  page also reports its script cookies and sets one more. */
function externalSite(request: IncomingMessage, response: ServerResponse): void {
  const url = new URL(request.url ?? '/', 'http://x');
  const tag = url.searchParams.get('r') ?? '?';
  const secure = 'encrypted' in request.socket;
  externalSeen.push({
    tag,
    path: `${secure ? 'https' : 'http'} ${url.pathname}`,
    cookie: request.headers.cookie ?? '',
  });
  response.setHeader('Set-Cookie', `site-${tag}=1; Path=/${secure ? '; SameSite=None; Secure' : ''}`);
  response.setHeader('Access-Control-Allow-Origin', request.headers.origin ?? '*');
  response.setHeader('Access-Control-Allow-Credentials', 'true');
  response.setHeader('Cache-Control', 'no-store');
  if (url.pathname === '/frame') {
    response.setHeader('Content-Type', 'text/html');
    response.end(`<script>
      let cookies;
      try { cookies = document.cookie; document.cookie = 'script-${tag}=1; SameSite=None; Secure; Path=/'; }
      catch (error) { cookies = 'threw ' + error.name; }
      parent.postMessage({ frameCookies: cookies }, '*');
    </script>`);
    return;
  }
  response.setHeader('Content-Type', 'text/plain');
  response.end('ok');
}

/** Reads and writes every origin-scoped store a page can reach. */
const STORAGE = `<script>
const attempt = async (read) => { try { return await read(); } catch (error) { return 'threw ' + error.name; } };
const database = () => new Promise((resolve, reject) => {
  const open = indexedDB.open('probe', 1);
  open.onupgradeneeded = () => open.result.createObjectStore('kv');
  open.onsuccess = () => resolve(open.result);
  open.onerror = () => reject(open.error);
});
window.storageState = async () => ({
  local: await attempt(() => localStorage.getItem('k')),
  idb: await attempt(async () => {
    const db = await database();
    return new Promise((resolve) => {
      const get = db.transaction('kv').objectStore('kv').get('k');
      get.onsuccess = () => resolve(get.result ?? null);
      get.onerror = () => resolve('failed');
    });
  }),
  cookie: await attempt(() => document.cookie),
  caches: await attempt(async () => (await caches.keys()).join(',')),
  workers: await attempt(async () => (await navigator.serviceWorker.getRegistrations()).length),
});
window.writeStorage = async (tag) => {
  await attempt(() => localStorage.setItem('k', tag));
  await attempt(async () => {
    const db = await database();
    await new Promise((resolve) => {
      const put = db.transaction('kv', 'readwrite');
      put.objectStore('kv').put(tag, 'k');
      put.oncomplete = resolve;
      put.onerror = resolve;
    });
  });
  await attempt(() => { document.cookie = 'k=' + tag + '; max-age=3600; path=/'; });
  await attempt(async () => (await caches.open('c-' + tag)).put('/x', new Response(tag)));
  await attempt(() => navigator.serviceWorker.register('sw.js'));
};
</script>`;

const IMAGES = 12;

async function project(name: string): Promise<string> {
  const root = join(directory, name);
  await mkdir(root, { recursive: true });
  const images = Array.from({ length: IMAGES }, (_, i) => `<img src="a${i}.svg" width="8">`).join('');
  await writeFile(join(root, 'page.html'), `<!doctype html><title>${name}</title>${STORAGE}${images}`);
  // A snapshot cannot be asked anything: the page names what it found in
  // the URL of an image it requests.
  await writeFile(
    join(root, 'snap.html'),
    `<!doctype html><title>${name}</title><h1>${name}</h1>${STORAGE}<script>(async () => {
      const before = await storageState();
      await writeStorage(document.title);
      const after = await storageState();
      new Image().src = 'state-' + encodeURIComponent(JSON.stringify({ before, after })) + '.png';
    })();</script>`
  );
  await writeFile(join(root, 'sw.js'), '');
  // Workers that fetch the URL they are given and answer with the outcome.
  const fetchAndTell = `fetch(url).then((r) => r.status, (e) => 'refused ' + e.name)`;
  await writeFile(join(root, 'fetcher.js'), `onmessage = ({ data: url }) => ${fetchAndTell}.then(postMessage);`);
  await writeFile(
    join(root, 'shared-fetcher.js'),
    `onconnect = ({ ports: [port] }) => { port.onmessage = ({ data: url }) => ${fetchAndTell}.then((s) => port.postMessage(s)); };`
  );
  for (let i = 0; i < IMAGES; i++) {
    await writeFile(join(root, `a${i}.svg`), '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>');
  }
  return root;
}

const PAGE_TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.woff': 'font/woff',
};
const folders = new Map<string, string>();
let pageServer: ReturnType<typeof createHttpServer> | undefined;
let fontOriginHeader: string | null = null;
/** A file the page server takes the request for and never answers. */
const UNANSWERED = 'unanswered.bin';
/** Windows only: a file opened with this flag is refused while anything else has it open. */
const EXCLUSIVE = 0x10000000;

/** The page server's stand-in: `/<token>/<file>` answers the file of the folder the token names. */
async function servePage(request: IncomingMessage, response: ServerResponse): Promise<void> {
  const [, token = '', ...rest] = decodeURIComponent(new URL(request.url ?? '/', 'http://x').pathname).split('/');
  const folder = folders.get(token);
  const file = normalize(rest.join('/'));
  if (!folder || file.startsWith('..')) {
    response.writeHead(404).end();
    return;
  }
  if (extname(file) === '.woff') {
    fontOriginHeader = request.headers.origin ?? null;
  }
  if (file === UNANSWERED) return;
  try {
    const body = await readFile(join(folder, file));
    response.writeHead(200, {
      'Content-Type': PAGE_TYPES[extname(file)] ?? 'application/octet-stream',
      'Cache-Control': 'no-store',
    });
    response.end(body);
  } catch {
    response.writeHead(404).end();
  }
}

const pageOf = (root: string) => {
  const token = `t${folders.size}`;
  folders.set(token, root);
  if (!pageServer) throw new Error('the page server is not listening');
  return `http://127.0.0.1:${(pageServer.address() as AddressInfo).port}/${token}/page.html`;
};
const READ = 'storageState()';
const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/** A page's visit to the external site, as render `tag`: credentialed fetches
 *  over https and http, an image, and a frame that reports its cookies. */
const externalVisit = (tag: string, httpPort: number, httpsPort: number) => `(async () => {
  const query = '?r=${tag}';
  await fetch('https://${EXTERNAL}:${httpsPort}/fetch' + query, { credentials: 'include' }).catch(() => {});
  await fetch('http://${EXTERNAL}:${httpPort}/fetch' + query, { credentials: 'include' }).catch(() => {});
  await new Promise((done) => { const image = new Image(); image.onload = image.onerror = done; image.src = 'https://${EXTERNAL}:${httpsPort}/image' + query; });
  const frameCookies = await new Promise((done) => {
    addEventListener('message', (event) => done(event.data.frameCookies));
    const frame = document.createElement('iframe');
    frame.src = 'https://${EXTERNAL}:${httpsPort}/frame' + query;
    document.body.append(frame);
    setTimeout(() => done('no answer'), 5000);
  });
  return { frameCookies };
})()`;

/** What a page's workers get asking for `target`, and whether a service
 *  worker registers; `own` is a dedicated worker asking for the page itself. */
const workerProbe = (target: string) => `(async () => {
  const ask = (worker, port, url) => new Promise((done) => {
    port.onmessage = (event) => done(event.data);
    port.postMessage(url);
    setTimeout(() => done('no answer'), 5000);
  });
  const dedicated = new Worker('fetcher.js');
  const shared = new SharedWorker('shared-fetcher.js');
  shared.port.start();
  return {
    own: await ask(dedicated, dedicated, location.href),
    dedicated: await ask(dedicated, dedicated, ${JSON.stringify(target)}),
    shared: await ask(shared, shared.port, ${JSON.stringify(target)}),
    serviceWorker: await navigator.serviceWorker.register('sw.js').then(() => 'registered', (error) => 'rejected ' + error.name),
  };
})()`;
const writeThenRead = (tag: string) =>
  `(async () => { await writeStorage(${JSON.stringify(tag)}); return storageState(); })()`;

async function run() {
  const { OFFSCREEN_PARTITION } = await import('../../offscreen-partition');
  // The test certificate is trusted for EXTERNAL only, on the renders' session.
  session
    .fromPartition(OFFSCREEN_PARTITION, { cache: false })
    .setCertificateVerifyProc(({ hostname }, verified) => verified(hostname === EXTERNAL ? 0 : -3));
  const plain = createHttpServer(externalSite);
  const secure = createHttpsServer({ key: EXTERNAL_KEY, cert: EXTERNAL_CERT }, externalSite);
  await Promise.all([plain, secure].map((server) => new Promise<void>((done) => server.listen(0, '127.0.0.1', done))));
  const [httpPort, httpsPort] = [plain, secure].map((server) => (server.address() as AddressInfo).port);

  pageServer = createHttpServer((request, response) => void servePage(request, response));
  await new Promise<void>((done) => pageServer?.listen(0, '127.0.0.1', done));
  const [first, second] = await Promise.all([project('artifact-a'), project('artifact-b')]);
  const [pageA, pageB] = [pageOf(first), pageOf(second)];
  const port = (pageServer.address() as AddressInfo).port;
  let accepted = 0;
  subscribe('net.server.socket', (message) => {
    if ((message as { socket: Socket }).socket.localPort === port) accepted += 1;
  });

  // One after another: A writes, then B (another project) and A again read.
  const written = (await inspectPageOffscreen(pageA, false, writeThenRead('A'))).data;
  const laterOther = (await inspectPageOffscreen(pageB, false, READ)).data;
  const laterSame = (await inspectPageOffscreen(pageA, false, READ)).data;

  // At once: B reads while A, which has written, is still open.
  let wrote!: () => void;
  const hasWritten = new Promise<void>((resolve) => (wrote = resolve));
  let finish!: () => void;
  const finished = new Promise<void>((resolve) => (finish = resolve));
  const writer = actPageOffscreen(
    pageA,
    false,
    async (exec) => {
      const state = await exec(writeThenRead('W'));
      wrote();
      await finished;
      return state;
    },
    { viewport: { width: 800, height: 600 }, capture: () => false }
  );
  await hasWritten;
  const overlapping = (await inspectPageOffscreen(pageB, false, READ)).data;
  finish();
  const overlapWritten = (await writer).data.result;

  // Two network-allowed renders visit the same external site in turn.
  const visitA = (await inspectPageOffscreen(pageA, true, externalVisit('A', httpPort, httpsPort))).data;
  const visitB = (await inspectPageOffscreen(pageB, true, externalVisit('B', httpPort, httpsPort))).data;
  const external = { visitA, visitB, seen: [...externalSeen] };

  // A network-allowed render's workers, given the URL of another render that is open.
  let opened!: (href: string) => void;
  const otherOpen = new Promise<string>((resolve) => (opened = resolve));
  let close!: () => void;
  const closing = new Promise<void>((resolve) => (close = resolve));
  const other = actPageOffscreen(
    pageB,
    false,
    async (exec) => {
      opened(String(await exec('location.href')));
      await closing;
    },
    { viewport: { width: 800, height: 600 }, capture: () => false }
  );
  const workers = (await inspectPageOffscreen(pageA, true, workerProbe(await otherOpen))).data;
  close();
  await other;

  // Repeated card pictures: connections the page server accepts meanwhile.
  accepted = 0;
  const renders = 12;
  for (let i = 0; i < renders; i++) await renderPageThumbnail(pageA, false);
  const thumbnailConnections = accepted;

  const snapshot = (root: string, page = 'snap.html') =>
    renderFileSnapshot({
      fileUrl: pathToFileURL(join(root, page)).href,
      root,
      signal: new AbortController().signal,
    });

  // A local @font-face page loaded off screen must load its font with no page problems.
  const fontPath = process.env.OFFSCREEN_ISOLATION_FONT_PATH as string;
  await copyFile(fontPath, join(first, 'probe.woff'));
  await writeFile(
    join(first, 'font.html'),
    `<!doctype html><style>@font-face{font-family:'ProbeFont';src:url('probe.woff') format('woff')}body{font-family:'ProbeFont',sans-serif}</style><p>Hello</p>`
  );
  const fontUrl = pageA.replace(/page\.html$/, 'font.html');
  const fontRead = await inspectPageOffscreen(
    fontUrl,
    false,
    `document.fonts.ready.then(() => [...document.fonts].map((f) => f.family.replace(/^['"]|['"]$/g, '') + ':' + f.status))`
  );
  const font = { statuses: fontRead.data, problems: fontRead.problems, originHeader: fontOriginHeader };

  // Card pictures that must not end empty: a page drawing well after its load, one an outside script stalls, and one
  // that keeps replacing its frame.
  const stalled = createHttpServer(() => undefined);
  await new Promise<void>((done) => stalled.listen(0, '127.0.0.1', done));
  const script = `<script src="http://${EXTERNAL}:${(stalled.address() as AddressInfo).port}/never.js"></script>`;
  const heading = '<h1 style="background:#c33">drawn</h1>';
  const pages = {
    late: `<div id="o"></div><script>setTimeout(() => { o.innerHTML = '${heading}'; }, 1200)</script>`,
    stalledHead: `<head>${script}</head>${heading}`,
    stalledBody: `${heading}${script}`,
    frames: `${heading}<div id="o"></div><script>setInterval(() => { o.innerHTML = '<iframe srcdoc="<p>x</p>"></iframe>'; }, 200)</script>`,
    empty: '<p></p>',
  };
  const cards: Record<string, string> = {};
  for (const [name, body] of Object.entries(pages)) {
    await writeFile(join(first, `${name}.html`), `<!doctype html>${body}`);
    const picture = await renderPageThumbnail(pageA.replace(/page\.html$/, `${name}.html`), true, {
      settleLimitMs: 1000,
      contentWaitMs: 5000,
    }).catch((error: Error) => ({ refused: false as const, data: Buffer.alloc(0), blank: undefined, error }));
    if (picture.refused) cards[name] = 'refused';
    else if ('error' in picture) cards[name] = picture.error.message;
    else if (picture.blank) cards[name] = 'blank';
    else {
      const bitmap = nativeImage.createFromBuffer(picture.data).resize({ width: 64 }).toBitmap();
      cards[name] = bitmap.every((byte, at) => at < 4 || byte === bitmap[at - 4]) ? 'flat' : 'drawn';
    }
  }
  stalled.closeAllConnections();
  stalled.close();

  // More renders than Chromium opens connections to one host (6), each leaving a request behind: a download it
  // cancelled, one the server never answers.
  await writeFile(join(first, 'large.bin'), Buffer.alloc(8 * 1024 * 1024));
  const leaving = {
    cancelled: `const stop = new AbortController(); fetch('large.bin', { signal: stop.signal }).then(() => stop.abort())`,
    unanswered: `fetch('${UNANSWERED}').catch(() => {})`,
  };
  const left: Record<string, string> = {};
  for (const [name, script] of Object.entries(leaving)) {
    await writeFile(join(first, `${name}.html`), `<!doctype html><h1>${name}</h1><script>${script}</script>`);
    left[name] = 'every render ended';
    for (let i = 1; i <= 8; i++) {
      try {
        await inspectPageOffscreen(pageA.replace(/page\.html$/, `${name}.html`), false, '1');
      } catch (error) {
        left[name] = `render ${i}: ${(error as Error).message}`;
        break;
      }
    }
  }

  // A page that loads itself again and again leaves requests behind each time, all within one render.
  const asks = `for (const n of [1, 2, 3, 4, 5]) fetch('${UNANSWERED}?' + n).catch(() => {});`;
  await writeFile(join(first, 'reloads.html'), `<!doctype html><h1>reloads</h1><script>${asks}</script>`);
  left.reloaded = await actPageOffscreen(
    pageA.replace(/page\.html$/, 'reloads.html'),
    false,
    async (exec) => {
      for (let i = 1; i <= 3; i++) {
        await exec('window.earlier = true; location.reload()');
        const again = 'window.earlier !== true && document.readyState';
        // Asked again while the old document takes the question with it; the test's limit ends a load that hangs.
        while ((await Promise.race([exec(again).catch(() => ''), pause(1_000)])) !== 'complete') await pause(50);
      }
      return 'every load ended';
    },
    { viewport: { width: 800, height: 600 }, capture: () => false }
  ).then(
    ({ data }) => data.result,
    (error: Error) => error.message
  );

  // A page whose renderer dies, or whose window is closed, holds its connections no longer than it lives.
  const endings = {
    crashed: (window: BrowserWindow) => window.webContents.forcefullyCrashRenderer(),
    closed: (window: BrowserWindow) => window.close(),
  };
  for (const [name, end] of Object.entries(endings)) {
    let loaded!: () => void;
    const hasLoaded = new Promise<void>((resolve) => (loaded = resolve));
    const dying = actPageOffscreen(
      pageA.replace(/page\.html$/, 'reloads.html'),
      false,
      async (exec) => {
        // A page that asks to stay cannot keep its window, nor the app's quit, waiting.
        await exec("addEventListener('beforeunload', (event) => event.preventDefault())");
        loaded();
        return exec('new Promise(() => {})');
      },
      { viewport: { width: 800, height: 600 }, capture: () => false }
    ).then(
      () => 'ended',
      (error: Error) => error.message
    );
    await Promise.race([hasLoaded, dying]);
    for (const window of BrowserWindow.getAllWindows()) end(window);
    left[name] = String(await dying);
  }

  // A snapshot closes the files its page asked for, one whose download the page cancelled too.
  await writeFile(join(second, 'large.bin'), Buffer.alloc(64 * 1024 * 1024));
  await writeFile(join(second, 'cancels.html'), `<!doctype html><h1>x</h1><script>${leaving.cancelled}</script>`);
  await snapshot(second, 'cancels.html');
  const exclusively = () =>
    open(join(second, 'large.bin'), constants.O_RDONLY | EXCLUSIVE).then(
      (file) => file.close().then(() => 'closed'),
      (error: NodeJS.ErrnoException) => String(error.code)
    );
  // A file a defect keeps open is never closed: the test's limit ends the wait.
  while ((await exclusively()) !== 'closed') await pause(50);
  left.snapshot = 'closed';

  // The same towards an outside host: `/never` gets no answer, `/held` gets one when the test says so.
  const held: ServerResponse[] = [];
  let holds = () => {};
  const outside = createHttpServer((request, response) => {
    response.setHeader('Access-Control-Allow-Origin', '*');
    if (request.url === '/held') {
      held.push(response);
      holds();
    } else if (request.url === '/ok') response.end('ok');
  });
  await new Promise<void>((done) => outside.listen(0, '127.0.0.1', done));
  const host = `http://${EXTERNAL}:${(outside.address() as AddressInfo).port}`;
  // Two renders wait on one URL and one of them ends: the other still gets its answer.
  const bothHeld = new Promise<void>((resolve) => (holds = () => held.length === 1 && resolve()));
  const waiting = actPageOffscreen(
    pageA,
    true,
    (exec) => exec(`fetch('${host}/held').then((r) => r.text()).catch((error) => 'cut: ' + error.message)`),
    { viewport: { width: 800, height: 600 }, capture: () => false }
  );
  await bothHeld;
  const secondHeld = new Promise<void>((resolve) => (holds = () => held.length === 2 && resolve()));
  await actPageOffscreen(
    pageB,
    true,
    async (exec) => {
      await exec(`fetch('${host}/held').catch(() => {}), 0`);
      await secondHeld;
    },
    { viewport: { width: 800, height: 600 }, capture: () => false }
  );
  const heldRequests = held.length;
  for (const response of held) response.end('answered');
  const kept = { heldRequests, answer: (await waiting).data.result };
  // The page itself and a sandboxed frame, whose origin is nobody's, each leave two requests: eight of each kind.
  const ask = `for (const n of [1, 2]) fetch('${host}/never?' + n).catch(() => {})`;
  await writeFile(
    join(first, 'outside.html'),
    `<!doctype html><h1>outside</h1><script>${ask}</script>
     <iframe sandbox="allow-scripts" srcdoc="<script>${ask}</script>"></iframe>`
  );
  for (let i = 1; i <= 4; i++) await inspectPageOffscreen(pageA.replace(/page\.html$/, 'outside.html'), true, '1');
  left.outside = await inspectPageOffscreen(pageA, true, `fetch('${host}/ok').then((r) => r.text())`).then(
    ({ data }) => String(data),
    (error: Error) => error.message
  );
  outside.closeAllConnections();
  outside.close();

  // Snapshots, one after another: B reports what it found, then wrote. Last: listening here takes the place of the
  // partition's own listeners.
  await snapshot(first);
  const reported: string[] = [];
  const note = (details: { url: string }) => {
    if (details.url.includes('state-')) reported.push(details.url);
  };
  const snapshots = session.fromPartition(OFFSCREEN_PARTITION, { cache: false });
  snapshots.webRequest.onCompleted(note);
  snapshots.webRequest.onErrorOccurred(note);
  const picture = await snapshot(second);
  const match = /state-([^/?#]*)\.png/.exec(reported.at(-1) ?? '');
  const snapshotState = match ? JSON.parse(decodeURIComponent(match[1])) : null;

  return {
    written,
    laterOther,
    laterSame,
    overlapWritten,
    overlapping,
    external,
    workers,
    renders,
    thumbnailConnections,
    snapshotState,
    snapshotPicture: picture.slice(0, 22),
    font,
    cards,
    left,
    kept,
  };
}

app.whenReady().then(
  async () => {
    try {
      console.log(`OFFSCREEN_ISOLATION_RESULT ${JSON.stringify(await run())}`);
      app.exit(0);
    } catch (error) {
      console.error(error);
      app.exit(1);
    }
  },
  () => app.exit(1)
);
