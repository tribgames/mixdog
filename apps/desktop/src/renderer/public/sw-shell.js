// Document cache and release handoff. Kept outside the push/share worker so
// startup recovery has one owner and can be exercised without those features.
const SHELL_CACHE = 'mixdog-shell-v1';
const SHELL_UPDATE_MESSAGE = 'mixdog:shell-updated';
const SHELL_CHECK_MESSAGE = 'mixdog:shell-check';
// A page returning to the foreground asks for a fresh document: an installed
// app kept open is never navigated, so a deploy never reached it otherwise.
const SHELL_REFRESH_MESSAGE = 'mixdog:shell-refresh';
// Answers a refresh that ended without a stored release.
const SHELL_UNAVAILABLE_MESSAGE = 'mixdog:shell-unavailable';
const MAX_SHELL_ENTRIES = 16;
const MAX_SHELL_BYTES = 4 * 1024 * 1024;
const MAX_SHELL_ENTRY_BYTES = 512 * 1024;
const SHELL_STORED_BYTES_HEADER = 'x-mixdog-shell-bytes';
// The relay has answered with another document since. One of another app version means its PC no longer takes this release, which
// then opens only while the relay cannot be reached; one of the same version leaves it the launches of the header below.
const SHELL_SUPERSEDED_HEADER = 'x-mixdog-shell-superseded';
const SHELL_LAUNCHES_HEADER = 'x-mixdog-shell-launches';
// How many more launches a release may open once a redeploy of its version is known: enough for the new files to arrive behind
// them, few enough that a download that keeps failing does not keep an old page.
const SUPERSEDED_LAUNCHES = 3;
// Tells the page it came from this device (PerformanceNavigationTiming.serverTiming, remote-connection-report.ts).
const STORED_PAGE_TIMING = 'mixdog-stored';
// Half of the six connections a browser opens to one host; the running page keeps the others.
const SHELL_FILE_DOWNLOADS = 3;
let shellWrites = Promise.resolve();
/** The release each route is storing now, by document key. */
const adoptions = new Map();
/** What each open page last said it runs, by client id. Kept on the device too: the browser ends an idle worker, and the
 *  pages do not say it again to the next one. */
const pageReleases = new Map();
const PAGE_RELEASES_ENTRY = '/__mixdog-app__/page-releases';

// Shared tokens and notification query parameters do not change the shell.
// Device routes stay distinct; unrelated navigations are not app documents.
function shellCacheKey(request) {
  const url = new URL(typeof request === 'string' ? request : request.url);
  if (url.pathname !== '/' && !/^\/d\/[^/]+\/?$/.test(url.pathname)) return null;
  url.search = '';
  url.hash = '';
  if (!url.pathname.endsWith('/')) url.pathname += '/';
  return url.toString();
}

/** The route an open page belongs to: the version screen reloads through the route's index.html. */
function pageShellKey(url) {
  return shellCacheKey(url.replace(/\/index\.html(?=[?#]|$)/, '/'));
}

// A `no-store` document (the relay's "update your PC" page) answers this
// moment only: keeping it would show it offline, and the shell it replaces
// would keep masking it.
function isTransientDocument(response) {
  return /(^|[\s,])no-store([\s,;]|$)/i.test(response.headers.get('cache-control') || '');
}

// A rejected navigation is the browser's own error page, and in the Android
// app it never reaches the native recovery (the WebView reports no error for a
// navigation a service worker answered). With no network and no retained
// shell the answer is the app's background alone, which reloads itself once
// its server answers: any answer is shown, and only a gateway that cannot
// reach the server (502/503/504) keeps it waiting, as ReconnectState does.
// Android Back reads `data-mixdog-offline` (MainActivity) to leave for the PC list.
const OFFLINE_FRAME =
  '<!doctype html><html data-mixdog-offline style="background:#111"><head><meta charset="utf-8">' +
  '<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">' +
  '<meta name="color-scheme" content="dark"><meta name="theme-color" content="#111111">' +
  '<style>html,body{margin:0;height:100%;background:#111}</style></head><body><script>' +
  '(function(){var delay=2000,timer=0,probing=false;' +
  'function later(){clearTimeout(timer);timer=setTimeout(retry,delay);delay=Math.min(delay*2,30000)}' +
  'function retry(){clearTimeout(timer);if(probing||document.visibilityState==="hidden")return;probing=true;' +
  'fetch(location.href,{cache:"no-store"}).then(function(response){probing=false;' +
  'var s=response.status;if(s===502||s===503||s===504)later();else location.reload()},' +
  'function(){probing=false;later()})}' +
  'function now(){delay=2000;retry()}' +
  'addEventListener("online",now);document.addEventListener("visibilitychange",now);later()})();' +
  '</script></body></html>';

function offlineFrame() {
  return new Response(OFFLINE_FRAME, {
    headers: { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' },
  });
}

function queueShellWrite(write) {
  const done = shellWrites.then(write);
  shellWrites = done.catch(() => false);
  return done;
}

/** `launches`: for a superseded document only, how many it may still open. */
function shellCopy(headers, body, launches) {
  const copy = new Headers(headers);
  // The body here is decoded (see storableCopy).
  copy.delete('content-encoding');
  copy.delete('content-length');
  copy.set(SHELL_STORED_BYTES_HEADER, String(shellBytes(body)));
  if (launches !== undefined) {
    copy.set(SHELL_SUPERSEDED_HEADER, '1');
    copy.set(SHELL_LAUNCHES_HEADER, String(launches));
  }
  return new Response(body, { headers: copy });
}

function storedPage({ response, body }) {
  const headers = new Headers(response.headers);
  headers.set('server-timing', STORED_PAGE_TIMING);
  return new Response(body, { headers });
}

function shellBytes(body) {
  return new TextEncoder().encode(body).byteLength;
}

async function storedShell(cache, key) {
  const response = await cache.match(key, { ignoreVary: true });
  if (!response) return null;
  const body = await response.clone().text();
  const superseded = response.headers.has(SHELL_SUPERSEDED_HEADER);
  return {
    response,
    body,
    version: shellMeta(body, 'mixdog-shell-version'),
    superseded,
    launches: superseded ? Number(response.headers.get(SHELL_LAUNCHES_HEADER)) || 0 : SUPERSEDED_LAUNCHES,
  };
}

/** `isCurrent` is asked when the write's turn comes: a newer document may have arrived while it waited. */
function storeShell(cache, key, { headers, body }, isCurrent) {
  return queueShellWrite(async () => {
    if (!isCurrent()) return false;
    await cache.put(key, shellCopy(headers, body));
    const keys = await cache.keys();
    let total = 0;
    const rows = [];
    for (const candidate of keys) {
      const stored = await cache.match(candidate, { ignoreVary: true });
      if (!stored) continue;
      const recorded = Number(stored.headers.get(SHELL_STORED_BYTES_HEADER));
      // Retire legacy URL variants/entries whose retained size is not known.
      if (shellCacheKey(candidate) !== candidate.url || !(recorded > 0)) {
        await cache.delete(candidate);
        continue;
      }
      total += recorded;
      rows.push({ key: candidate, bytes: recorded });
    }
    // Cache.put does not change insertion order when refreshing an entry.
    // Prefer the document this request just published over older routes.
    rows.sort((a, b) => Number(a.key.url === key) - Number(b.key.url === key));
    while (rows.length > MAX_SHELL_ENTRIES || total > MAX_SHELL_BYTES) {
      const oldest = rows.shift();
      if (!oldest) break;
      await cache.delete(oldest.key);
      total -= oldest.bytes;
    }
    return true;
  });
}

/** Notes that the relay serves `body` now, which takes launches from a different stored document. `opened`: that document opened
 *  the launch this answer came to. True when there is one. */
function supersedeShell(cache, key, body, opened) {
  return queueShellWrite(async () => {
    const stored = await storedShell(cache, key);
    if (!stored || stored.body === body) return false;
    const appVersion = shellAppVersion(body);
    const sameApp = appVersion !== '' && appVersion === shellAppVersion(stored.body);
    const launches = sameApp ? Math.max(0, stored.launches - (stored.superseded && opened ? 1 : 0)) : 0;
    if (!stored.superseded || launches !== stored.launches) {
      try {
        await cache.put(key, shellCopy(stored.response.headers, stored.body, launches));
      } catch {
        await cache.delete(key);
      }
    }
    return true;
  });
}

function shellMeta(body, name) {
  const match = new RegExp(`<meta name="${name}" content="([^"]*)">`).exec(body);
  return match ? match[1] : '';
}

/** The app version a document was released as (scripts/app-meta.mjs), '' for one that carries none. */
function shellAppVersion(body) {
  const meta = /<script type="application\/json" id="mixdog-app-meta">([^<]*)<\/script>/.exec(body);
  try {
    return String(JSON.parse(meta[1]).version || '');
  } catch {
    return '';
  }
}

/** What a page is told of the release stored for it. */
function shellUpdate(body) {
  return {
    type: SHELL_UPDATE_MESSAGE,
    version: shellMeta(body, 'mixdog-shell-version'),
    appVersion: shellAppVersion(body),
  };
}

async function announceShellUpdate(key, body) {
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  for (const client of windows) {
    if (pageShellKey(client.url) === key) client.postMessage(shellUpdate(body));
  }
}

/** The files a release needs to open on this device, cache key to address: the modules it lists and what its document links,
 *  without the desktop app's own and other languages' catalogs. Null when the document proves no such list. `documentUrl` is
 *  the shell's own URL: the lists are relative, so a device-route document names /d/<deviceId>/assets/..., exactly what the
 *  page requests and the asset cache keys. */
async function shellFiles(body, documentUrl) {
  const listed = shellMeta(body, 'mixdog-shell-assets').split(',').filter(Boolean);
  if (!shellMeta(body, 'mixdog-shell-version') || listed.length === 0) return null;
  const language = await notificationLanguage();
  for (const [link] of body.matchAll(/<link\b[^>]*>/g)) {
    const attribute = (name) => new RegExp(`\\s${name}="([^"]*)"`).exec(link)?.[1];
    const href = attribute('href') ?? '';
    const locale = attribute('data-mixdog-locale');
    if (!href.startsWith('./assets/') || attribute('data-mixdog-surface') === 'desktop') continue;
    if (!locale || locale === language) listed.push(href);
  }
  const files = new Map();
  for (const path of listed) {
    const url = new URL(path, documentUrl);
    const key = url.origin === self.location.origin ? hashedAssetKey(url) : null;
    if (!key) return null;
    files.set(key, url.href);
  }
  return files;
}

async function missingFiles(cache, files) {
  const entries = [...files];
  // Side by side: the first paint waits for these.
  const found = await Promise.all(entries.map(([key]) => cache.match(key, { ignoreVary: true })));
  return entries.filter((_, index) => !found[index]);
}

async function shellAssetsReady(body, documentUrl) {
  const files = await shellFiles(body, documentUrl);
  return files !== null && (await missingFiles(await caches.open(ASSET_CACHE), files)).length === 0;
}

async function downloadRelease(cache, { files, priority }, isCurrent) {
  const waiting = await missingFiles(cache, files);
  const next = async () => {
    for (let file = waiting.shift(); file && isCurrent(); file = waiting.shift()) {
      await storeAsset(cache, file[0], file[1], { priority }).catch((error) => {
        waiting.length = 0;
        throw error;
      });
    }
  };
  await Promise.all(Array.from({ length: SHELL_FILE_DOWNLOADS }, next));
}

/** Stores every file of a release, then its document, then tells the route's open pages. Resolves with the version stored. */
async function storeRelease(cache, adoption) {
  const { key, body, priority } = adoption;
  const isCurrent = () => adoptions.get(key) === adoption;
  const files = shellBytes(body) > MAX_SHELL_ENTRY_BYTES ? null : await shellFiles(body, key);
  if (!files) return '';
  adoption.files = files;
  const assets = await caches.open(ASSET_CACHE);
  try {
    await downloadRelease(assets, adoption, isCurrent);
  } catch (error) {
    if (error.gone) {
      // The relay serves the files of one release only: another one took its place, or this one is broken.
      const response = await fetchShell(key);
      if (!response.ok || (await response.clone().text()) === body) throw error;
      return (await receiveShell(cache, key, response, priority)).adopted;
    }
    if (error.name !== 'QuotaExceededError' || !(await trimCache(assets, 0))) throw error;
    await downloadRelease(assets, adoption, isCurrent);
  }
  if (!(await storeShell(cache, key, adoption, isCurrent))) return adoptions.get(key)?.done ?? '';
  if (adoption.replaces) await announceShellUpdate(key, body);
  return adoption.version;
}

/** Stores a release unless the route is storing it already. Resolves with the version stored, '' for none. */
function adoptRelease(cache, release) {
  const { key, body } = release;
  const running = adoptions.get(key);
  if (running?.body === body) return running.done;
  const adoption = { ...release, version: shellMeta(body, 'mixdog-shell-version'), files: new Map() };
  adoptions.set(key, adoption);
  // A failed download keeps what arrived; the next launch or return to the foreground takes the rest.
  adoption.done = storeRelease(cache, adoption)
    .catch(() => '')
    .finally(() => {
      if (adoptions.get(key) === adoption) adoptions.delete(key);
    });
  return adoption.done;
}

/** Takes in a document the relay answered with. By the time this settles, a different stored one is superseded (`supersedeShell`);
 *  `adopted` is the release being stored behind it. */
async function receiveShell(cache, key, response, priority, opened = false) {
  if (!response.ok || response.type !== 'basic') return { adopted: '' };
  if (isTransientDocument(response)) {
    adoptions.delete(key);
    await queueShellWrite(() => cache.delete(key)).catch(() => false);
    return { adopted: '' };
  }
  const body = await response.clone().text();
  const replaces = await supersedeShell(cache, key, body, opened).catch(() => false);
  return { adopted: adoptRelease(cache, { key, headers: response.headers, body, replaces, priority }) };
}

function fetchShell(key) {
  return fetch(new Request(key, { cache: 'no-cache' }));
}

// biome-ignore lint/correctness/noUnusedVariables: used by sw.js, which loads this file via importScripts('/sw-shell.js'), and by sw-cache.test.mjs.
async function shellFirst(request) {
  const key = shellCacheKey(request);
  if (!key) return { response: await fetch(request), maintenance: null };
  const { pathname } = new URL(request.url);
  const cache = await caches.open(SHELL_CACHE);
  const stored = await storedShell(cache, key);
  // Without its closing slash a route's relative files resolve elsewhere: only the relay's redirect opens it.
  const usable =
    stored && pathname.endsWith('/') ? shellAssetsReady(stored.body, key).catch(() => false) : Promise.resolve(false);
  // `/` is every PC's address, so only the relay knows whose release belongs there. An explicit reload is the
  // version-refusal recovery: don't answer it with the same cached client while the matching release is fetched.
  const opens =
    pathname !== '/' && request.cache !== 'reload' && request.cache !== 'no-cache' && stored?.launches > 0
      ? usable
      : Promise.resolve(false);
  const settled = fetch(request)
    .then(async (response) => {
      const opened = await opens;
      return { response, ...(await receiveShell(cache, key, response, opened ? 'low' : 'auto', opened)) };
    })
    .catch((error) => ({ error }));
  if (await opens) return { response: storedPage(stored), maintenance: settled.then((result) => result.adopted) };
  const result = await settled;
  if (result.response) return { response: result.response, maintenance: result.adopted || null };
  // Offline, a retained shell is still preferable to losing the whole app.
  if (await usable) return { response: storedPage(stored), maintenance: null };
  return { response: offlineFrame(), maintenance: null };
}

/** Every open page of the app with the release it runs, undefined where it has not said. */
async function openPageReleases() {
  let known = pageReleases;
  try {
    known = new Map([...JSON.parse((await readAppState(PAGE_RELEASES_ENTRY)) || '[]'), ...pageReleases]);
  } catch {
    // Unreadable: only what this worker was told counts.
  }
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  return windows.filter((client) => pageShellKey(client.url)).map(({ id }) => [id, known.get(id)]);
}

function notePageRelease(id, version) {
  pageReleases.set(id, version);
  return queueShellWrite(async () =>
    writeAppState(PAGE_RELEASES_ENTRY, JSON.stringify(await openPageReleases()))
  ).catch(() => undefined);
}

/** The files no trim may touch: those of every stored release and of one being stored. Null while an open page runs a release
 *  the relay may no longer serve: any file of it still here may be one that page has yet to load. */
// biome-ignore lint/correctness/noUnusedVariables: used by sw.js, which loads this file via importScripts('/sw-shell.js').
async function retainedFiles() {
  const cache = await caches.open(SHELL_CACHE);
  const versions = new Set();
  const retained = new Set();
  for (const { url } of await cache.keys()) {
    const stored = await storedShell(cache, url);
    if (!stored) continue;
    if (!stored.superseded) versions.add(stored.version);
    for (const file of (await shellFiles(stored.body, url))?.keys() ?? []) retained.add(file);
  }
  for (const { version, files } of adoptions.values()) {
    versions.add(version);
    for (const file of files.keys()) retained.add(file);
  }
  return (await openPageReleases()).every(([, version]) => versions.has(version)) ? retained : null;
}

/** The page may start listening after the refresh finished. Compare its
 *  release with the retained document instead of relying on a one-shot event. */
self.addEventListener('message', (event) => {
  if (event.data?.type === SHELL_REFRESH_MESSAGE && event.source?.id) {
    event.waitUntil(recoverMissingAsset(event.source.id).catch(() => undefined));
    return;
  }
  if (event.data?.type !== SHELL_CHECK_MESSAGE || !event.source?.url) return;
  event.waitUntil(
    (async () => {
      const { id, url } = event.source;
      const key = new URL(url).origin === self.location.origin ? pageShellKey(url) : null;
      if (!key) return;
      const noted = notePageRelease(id, event.data.version);
      const stored = await storedShell(await caches.open(SHELL_CACHE), key);
      if (
        stored?.version &&
        !stored.superseded &&
        stored.version !== event.data.version &&
        (await shellAssetsReady(stored.body, key))
      ) {
        event.source.postMessage(shellUpdate(stored.body));
      }
      await noted;
      // The last page of an older release may just have gone.
      await scheduleAssetCacheTrim(await caches.open(ASSET_CACHE));
    })().catch(() => undefined)
  );
});

/** A missing lazy chunk after a release is not a reusable cache entry.
 *  Store the owner's current release and let the page offer it. */
async function recoverMissingAsset(clientId) {
  if (!clientId) return;
  const client = await self.clients.get(clientId);
  if (!client?.url) return;
  const key = new URL(client.url).origin === self.location.origin ? pageShellKey(client.url) : null;
  if (!key) return;
  const cache = await caches.open(SHELL_CACHE);
  const adopted = await fetchShell(key)
    .then(async (response) => (await receiveShell(cache, key, response, 'low')).adopted)
    .catch(() => '');
  const stored = adopted ? await storedShell(cache, key) : null;
  client.postMessage(stored ? shellUpdate(stored.body) : { type: SHELL_UNAVAILABLE_MESSAGE });
}
