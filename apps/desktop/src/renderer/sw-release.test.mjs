// A release on its way into the device: which stored document may open a launch, and when a new one is announced.
import assert from 'node:assert/strict';
import test from 'node:test';

import { appMetaElement } from '../../scripts/app-meta.mjs';
import { loadWorker, memoryCacheStorage, WORKER_ORIGIN } from './sw-test-harness.mjs';

const ROUTE = `${WORKER_ORIGIN}/d/device/`;
const UPDATED = 'mixdog:shell-updated';
const UNAVAILABLE = 'mixdog:shell-unavailable';

const APP_VERSIONS = { a: '1.5.8', b: '1.5.9', c: '1.6.0', a2: '1.5.8', a3: '1.5.8' };
const updateTo = (name) => ({ type: UPDATED, version: name, appVersion: APP_VERSIONS[name] });

/** A document as the build stamps it: listed modules, linked styles, one catalog per language, desktop-only hints. */
const release = (name) => ({
  name,
  body:
    `<head><template id="mixdog-first-screen"><link rel="stylesheet" fetchpriority="high" href="./assets/${name}-style-12345678.css">` +
    `<link rel="modulepreload" crossorigin href="./assets/${name}-main-12345678.js">` +
    ['ko', 'ja']
      .map(
        (language) =>
          `<link rel="modulepreload" crossorigin data-mixdog-locale="${language}" href="./assets/${name}-${language}-12345678.js">`
      )
      .join('') +
    `<link rel="preload" data-mixdog-surface="desktop" href="./assets/${name}-seti-12345678.woff"></template>` +
    `<meta name="mixdog-shell-version" content="${name}">` +
    `<meta name="mixdog-shell-assets" content="assets/${name}-main-12345678.js,assets/${name}-shim-12345678.js">` +
    `${appMetaElement({ version: APP_VERSIONS[name], changelog: {} })}</head>`,
  files: ['main-12345678.js', 'shim-12345678.js', 'style-12345678.css', 'ko-12345678.js'].map(
    (file) => `/assets/${name}-${file}`
  ),
});
const A = release('a');
const B = release('b');
const C = release('c');
/** Redeploys of a's app version. */
const A2 = release('a2');
const A3 = release('a3');

function basic(body, init) {
  const response = new Response(body, init);
  Object.defineProperty(response, 'type', { value: 'basic' });
  return response;
}

const documents = (caches) => caches.open('mixdog-shell-v1');
const assets = (caches) => caches.open('mixdog-assets-v2');
const storedPaths = async (caches) => (await (await assets(caches)).keys()).map((key) => new URL(key.url).pathname);
const storedBody = async (caches) => (await (await documents(caches)).match(ROUTE))?.text();

async function store(caches, { body, files }) {
  await (await documents(caches)).put(ROUTE, new Response(body));
  for (const file of files) await (await assets(caches)).put(`${WORKER_ORIGIN}${file}`, new Response(file));
}

/** The relay serving one release: its document and its own files, 404 for any other. */
function relay(served) {
  const state = { served, requests: [], online: true, before: async () => undefined };
  state.fetch = async (request, init) => {
    const { pathname } = new URL(request.url);
    const asset = pathname.replace(/^\/d\/[^/]+/, '');
    state.requests.push({ path: asset, priority: init?.priority });
    await state.before(asset);
    if (!state.online) throw new TypeError('Failed to fetch');
    if (!asset.startsWith('/assets/')) return basic(state.served.body);
    return asset.startsWith(`/assets/${state.served.name}-`) ? basic(asset) : basic('', { status: 404 });
  };
  state.assets = () => state.requests.map(({ path }) => path).filter((path) => path.startsWith('/assets/'));
  return state;
}

const page = (id, url = ROUTE) => {
  const messages = [];
  return { id, url, messages, postMessage: (message) => messages.push({ ...message }) };
};

const load = (caches, server, windows = []) =>
  loadWorker({ caches, windows, systemLanguage: 'ko-KR', fetchAsset: server.fetch });

const send = async (worker, source, data) => {
  let done = Promise.resolve();
  worker.listeners.get('message')({ data, source, waitUntil: (promise) => (done = promise) });
  await done;
};
const check = (worker, source, version) => send(worker, source, { type: 'mixdog:shell-check', version });
const refresh = (worker, source) => send(worker, source, { type: 'mixdog:shell-refresh' });

const launch = async (worker, url = ROUTE, init = {}) => {
  const result = await worker.shellFirst({ url, mode: 'navigate', ...init });
  return { body: await result.response.text(), stored: result.maintenance };
};

test('a first visit leaves the whole release on the device, so the next launch waits for nobody', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  const worker = load(caches, server);
  const first = await launch(worker);
  assert.equal(first.body, A.body);
  await first.stored;
  assert.deepEqual((await storedPaths(caches)).sort(), [...A.files].sort(), 'its language, and no desktop-only file');

  server.before = () => new Promise(() => {});
  assert.equal((await launch(worker)).body, A.body);
});

test('a document whose styles or language are not all here never opens a launch', async () => {
  for (const missing of A.files) {
    const caches = memoryCacheStorage();
    await store(caches, { ...A, files: A.files.filter((file) => file !== missing) });
    const online = await launch(load(caches, relay(B)));
    assert.equal(online.body, B.body, missing);
    await online.stored;

    const offline = relay(A);
    offline.online = false;
    await store(caches, { ...A, files: [] });
    await (await assets(caches)).delete(`${WORKER_ORIGIN}${missing}`);
    assert.match((await launch(load(caches, offline))).body, /data-mixdog-offline/);
  }
});

test('a new release is announced once every file of it is stored, and the next launch opens it', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(B);
  const mine = page('mine');
  const other = page('other', `${WORKER_ORIGIN}/d/other/`);
  const reloaded = page('reloaded', `${ROUTE}index.html?session=1`);
  const worker = load(caches, server, [mine, other, reloaded]);
  const early = [];
  server.before = async (path) => {
    if (path.startsWith('/assets/')) early.push(mine.messages.length, (await storedBody(caches)) === B.body);
  };
  const opened = await launch(worker);
  assert.equal(opened.body, A.body, 'the stored page opens at once');
  await opened.stored;
  assert.deepEqual([...new Set(early)], [0, false], 'nothing said or stored while a file was missing');
  assert.deepEqual(mine.messages, [updateTo('b')]);
  assert.deepEqual(reloaded.messages, [updateTo('b')]);
  assert.deepEqual(other.messages, [], "another PC's page runs that PC's release");
  assert.ok(server.requests.filter(({ path }) => B.files.includes(path)).every(({ priority }) => priority === 'low'));

  server.online = false;
  assert.equal((await launch(worker)).body, B.body);
});

test('a launch during the download takes the network, and offline still opens the old release', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(B);
  server.before = (path) => (path.startsWith('/assets/') ? new Promise(() => {}) : undefined);
  const newer = page('newer');
  // The worker ended with the download half done; only what it stored is left.
  await launch(load(caches, server));
  await new Promise((resolve) => setImmediate(resolve));

  const worker = load(caches, server, [newer]);
  assert.equal((await launch(worker)).body, B.body, 'the PC moved on: its own page, not the old one again');
  await Promise.race([check(worker, newer, 'b'), new Promise((resolve) => setImmediate(resolve))]);
  assert.deepEqual(newer.messages, [], 'the old release is no update to the new page');

  server.online = false;
  assert.equal((await launch(load(caches, server))).body, A.body);
});

const stalledAssets = (path) => (path.startsWith('/assets/') ? new Promise(() => {}) : undefined);
/** Lets a launch whose files never arrive note what the relay answered. */
const noted = () => new Promise((resolve) => setTimeout(resolve, 5));

test('a redeploy of the same version opens the stored page at once until its files are here, then the new one', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(A2);
  server.before = stalledAssets;
  for (let n = 0; n < 2; n += 1) {
    assert.equal((await launch(load(caches, server))).body, A.body, `launch ${n}`);
    await noted();
  }
  const newer = page('newer');
  const worker = load(caches, server, [newer]);
  await Promise.race([check(worker, newer, 'a2'), noted()]);
  assert.deepEqual(newer.messages, [], 'the older page is no update to the new one');

  server.before = async () => undefined;
  const last = await launch(worker);
  assert.equal(last.body, A.body);
  await last.stored;
  const paths = await storedPaths(caches);
  assert.ok(
    [...A.files, ...A2.files].every((file) => paths.includes(file)),
    'the page now open keeps its own files'
  );
  server.before = () => new Promise(() => {});
  assert.equal((await launch(load(caches, server))).body, A2.body);
});

test('a redeploy whose files keep failing keeps no old page: the relay’s opens after a few launches', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(A2);
  server.before = async (path) => {
    if (path.endsWith('-style-12345678.css')) throw new TypeError('Failed to fetch');
  };
  const opened = [];
  for (let n = 0; n < 6; n += 1) {
    // A further redeploy gives the old page no further launches.
    if (n === 2) server.served = A3;
    const next = await launch(load(caches, server));
    await next.stored;
    opened.push(next.body === A.body);
  }
  assert.deepEqual(opened, [true, true, true, true, false, false]);
  server.online = false;
  assert.equal((await launch(load(caches, server))).body, A.body, 'offline it still opens');
});

test('a version change after a redeploy ends the old page’s launches at once', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(A2);
  server.before = stalledAssets;
  await launch(load(caches, server));
  await noted();
  server.served = B;
  await launch(load(caches, server));
  await noted();
  assert.equal((await launch(load(caches, server))).body, B.body);
});

test('a page opened from the device says so to its own timing; the relay’s does not', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  const open = () => load(caches, server).shellFirst({ url: ROUTE, mode: 'navigate' });
  const first = await open();
  assert.equal(first.response.headers.get('server-timing'), null);
  await first.maintenance;
  assert.equal((await open()).response.headers.get('server-timing'), 'mixdog-stored');
});

test('files that cannot be fetched leave the old release whole and are taken up at the next check', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(B);
  const client = page('page');
  const worker = load(caches, server, [client]);
  server.before = async (path) => {
    if (path === '/assets/b-style-12345678.css') throw new TypeError('Failed to fetch');
  };
  await refresh(worker, client);
  assert.deepEqual(client.messages, [{ type: UNAVAILABLE }], 'the page that asked is not left waiting');
  assert.equal(await storedBody(caches), A.body);

  server.before = async () => undefined;
  const kept = (await storedPaths(caches)).filter((path) => B.files.includes(path));
  server.requests.length = 0;
  client.messages.length = 0;
  await refresh(worker, client);
  assert.ok(client.messages.some(({ type, version }) => type === UPDATED && version === 'b'));
  assert.equal(await storedBody(caches), B.body);
  assert.deepEqual(
    server.assets().sort(),
    B.files.filter((file) => !kept.includes(file)).sort(),
    'what had arrived is not fetched again'
  );
});

test('a release published while one downloads is the one stored and announced', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(B);
  const client = page('page');
  const worker = load(caches, server, [client]);
  server.before = async (path) => {
    if (path.startsWith('/assets/b-')) server.served = C;
  };
  await refresh(worker, client);
  assert.deepEqual([...new Set(client.messages.map(({ version }) => version))], ['c']);
  assert.equal(await storedBody(caches), C.body);
});

test('a file the served release itself does not have ends the attempt', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay({ ...B, name: 'elsewhere' });
  const client = page('page');
  await refresh(load(caches, server, [client]), client);
  assert.deepEqual(client.messages, [{ type: UNAVAILABLE }]);
  assert.equal(server.requests.filter(({ path }) => !path.startsWith('/assets/')).length <= 2, true);
});

function fullStorage(caches, isFull) {
  return {
    ...caches,
    open: async (name) => {
      const cache = await caches.open(name);
      if (name !== 'mixdog-assets-v2') return cache;
      return {
        ...cache,
        put: async (key, response) => {
          if (await isFull()) throw Object.assign(new Error('full'), { name: 'QuotaExceededError' });
          return cache.put(key, response);
        },
      };
    },
  };
}

test('a full storage announces nothing and every launch opens the page the relay serves', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const client = page('page');
  const worker = load(
    fullStorage(caches, () => true),
    relay(B),
    [client]
  );
  const opened = await launch(worker);
  assert.equal(opened.body, A.body);
  await opened.stored;
  assert.deepEqual(client.messages, []);
  const next = await launch(worker);
  assert.equal(next.body, B.body);
  await next.stored;
});

test('a full storage makes room from what no stored release or open page needs', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const cache = await assets(caches);
  await cache.put(`${WORKER_ORIGIN}/assets/z-pane-12345678.js`, new Response('old pane'));
  const full = fullStorage(caches, async () => cache.size > A.files.length);
  // Too little room for all of b beside a; the pane goes, a's own files stay.
  const worker = load(full, relay(B));
  await (await launch(worker)).stored;
  const paths = await storedPaths(caches);
  assert.equal(paths.includes('/assets/z-pane-12345678.js'), false);
  assert.ok(A.files.every((file) => paths.includes(file)));
});

test('a cleared cache is an ordinary first visit', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  const worker = load(caches, server);
  await (await launch(worker)).stored;
  await caches.delete('mixdog-assets-v2');
  const next = await launch(worker);
  assert.equal(next.body, A.body);
  await next.stored;
  assert.deepEqual((await storedPaths(caches)).sort(), [...A.files].sort());
});

test('the page and the release being stored fetch each file once', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  const worker = load(caches, server);
  const opened = await launch(worker);
  const requested = A.files.map((file) => worker.cacheFirst(new Request(`${ROUTE}${file.slice(1)}`)));
  for (const [index, answer] of (await Promise.all(requested)).entries()) {
    assert.equal(await answer.response.text(), A.files[index]);
    await answer.maintenance;
  }
  await opened.stored;
  assert.deepEqual(server.assets().sort(), [...A.files].sort());
});

test('an explicit reload asks the relay; the stored release answers only when it cannot', async () => {
  const caches = memoryCacheStorage();
  await store(caches, A);
  const server = relay(B);
  const worker = load(caches, server);
  assert.equal((await launch(worker, ROUTE, { cache: 'no-cache' })).body, B.body);
  server.online = false;
  assert.equal((await launch(load(caches, server), ROUTE, { cache: 'no-cache' })).body, A.body);
});

test('the address several PCs share, and a route that is not a directory, wait for the relay', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  await (await launch(load(caches, server), `${WORKER_ORIGIN}/`)).stored;
  await (await launch(load(caches, server))).stored;
  server.served = B;
  for (const url of [`${WORKER_ORIGIN}/`, ROUTE.slice(0, -1)]) {
    assert.equal((await launch(load(caches, server), url)).body, B.body, url);
  }
});

test('a page at the route’s index address gets the update it asks for', async () => {
  const caches = memoryCacheStorage();
  const client = page('page', `${ROUTE}index.html`);
  await refresh(load(caches, relay(B), [client]), client);
  assert.deepEqual(client.messages, [updateTo('b')]);
});

test('an old release’s files go only once no open page runs it', async () => {
  const caches = memoryCacheStorage();
  await store(caches, B);
  const cache = await assets(caches);
  const lazy = Array.from({ length: 405 }, (_, index) => `/assets/a-pane${index}-12345678.js`);
  for (const file of lazy) await cache.put(`${WORKER_ORIGIN}${file}`, new Response(file));
  const older = page('older');
  const windows = [older];
  const worker = load(caches, relay(B), windows);
  await worker.scheduleAssetCacheTrim(cache);
  assert.equal(cache.size, 405 + B.files.length, 'a page that has not said what it runs may run any');
  await check(worker, older, 'a');
  assert.equal(cache.size, 405 + B.files.length);
  windows.splice(0, 1, page('newer'));
  await check(worker, windows[0], 'b');
  assert.equal(cache.size, 400);
  const paths = await storedPaths(caches);
  assert.ok(
    B.files.every((file) => paths.includes(file)),
    'the stored release keeps its own, the oldest entries'
  );
});

test('a page at the route’s index address hears of a release stored before it asked', async () => {
  const caches = memoryCacheStorage();
  await store(caches, B);
  const client = page('page', `${ROUTE}index.html?session=1`);
  await check(load(caches, relay(B), [client]), client, 'a');
  assert.deepEqual(client.messages, [updateTo('b')]);
});

test('a worker the browser ended and started again still knows what the open pages run', async () => {
  const caches = memoryCacheStorage();
  await store(caches, B);
  const cache = await assets(caches);
  const addPanes = async (name, count) => {
    for (let index = 0; index < count; index += 1) {
      const file = `${WORKER_ORIGIN}/assets/${name}${index}-12345678.js`;
      await cache.put(file, new Response(file));
    }
  };
  await addPanes('a-pane', 420);
  const windows = [page('current'), page('older')];
  const worker = load(caches, relay(B), windows);
  await check(worker, windows[0], 'b');
  await check(worker, windows[1], 'a');
  const all = 420 + B.files.length;
  assert.equal(cache.size, all);
  await load(caches, relay(B), windows).scheduleAssetCacheTrim(cache);
  assert.equal(cache.size, all, 'the older page may still need its files');
  windows.pop();
  await load(caches, relay(B), windows).scheduleAssetCacheTrim(cache);
  assert.equal(cache.size, 400, 'no page has to say it again');
});

test('what a closed page ran is not kept', async () => {
  const caches = memoryCacheStorage();
  const windows = [page('closed')];
  const worker = load(caches, relay(B), windows);
  await check(worker, windows[0], 'a');
  windows.splice(0, 1, page('open'));
  await check(worker, windows[0], 'b');
  const state = await caches.open(worker.APP_STATE_CACHE);
  const kept = await (await state.match('/__mixdog-app__/page-releases')).json();
  assert.deepEqual(kept, [['open', 'b']]);
});

test('the stored document keeps the security headers the relay sent last', async () => {
  const caches = memoryCacheStorage();
  const server = relay(A);
  let policy = "default-src 'self'";
  const answer = server.fetch;
  server.fetch = async (request, init) => {
    const response = await answer(request, init);
    response.headers.set('content-security-policy', policy);
    return response;
  };
  await (await launch(load(caches, server))).stored;
  policy = "default-src 'none'";
  await (await launch(load(caches, server))).stored;
  const result = await load(caches, server).shellFirst({ url: ROUTE, mode: 'navigate' });
  assert.equal(result.response.headers.get('content-security-policy'), policy);
  assert.equal(result.response.status, 200);
  await result.maintenance;
});
