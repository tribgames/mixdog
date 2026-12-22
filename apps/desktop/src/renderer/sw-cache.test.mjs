import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';

import { loadWorker, memoryCacheStorage, WORKER_ORIGIN } from './sw-test-harness.mjs';

const shellMarkup = (label) =>
  `${label}<meta name="mixdog-shell-version" content="${label}">` +
  '<meta name="mixdog-shell-assets" content="assets/bootstrap-12345678.js">';

/** A Cache double that holds nothing; override the members a test observes. */
const stubCache = (overrides = {}) => ({
  match: async () => undefined,
  put: async () => undefined,
  keys: async () => [],
  delete: async () => true,
  ...overrides,
});

test('service-worker cache copies retain the body stream without encoded headers', async () => {
  let cloned = 0;
  const body = new ReadableStream({
    start(controller) {
      controller.enqueue(new TextEncoder().encode('streamed'));
      controller.close();
    },
  });
  const response = {
    headers: new Headers({
      'content-encoding': 'br',
      'content-length': '8',
      'content-type': 'text/plain',
    }),
    status: 200,
    statusText: 'OK',
    clone() {
      cloned += 1;
      return { body };
    },
  };
  const { storableCopy } = loadWorker({ cache: {} });
  const copy = storableCopy(response);

  assert.equal(cloned, 1);
  assert.equal(copy.headers.has('content-encoding'), false);
  assert.equal(copy.headers.has('content-length'), false);
  assert.equal(await copy.text(), 'streamed');
});

test('a cached shell document answers without waiting for the network', async () => {
  let networkCalls = 0;
  let stored = null;
  const cache = {
    match: async () => new Response(shellMarkup('cached shell')),
    put: async (_request, response) => {
      stored = response;
    },
    keys: async () => [],
    delete: async () => true,
  };
  const { shellFirst } = loadWorker({
    cache,
    fetchAsset: async () => {
      networkCalls += 1;
      const response = new Response(shellMarkup('fresh shell'));
      Object.defineProperty(response, 'type', { value: 'basic' });
      return response;
    },
  });
  // Shell assets resolve against the document, which shares the worker's origin.
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/`, mode: 'navigate' });

  // The paint gets the copy already on the device; the round trip runs behind it.
  assert.equal(await result.response.text(), shellMarkup('cached shell'));
  assert.equal(typeof result.maintenance?.then, 'function');
  await result.maintenance;
  assert.equal(networkCalls, 1);
  assert.equal(await stored.text(), shellMarkup('fresh shell'));
});

test('a first launch with no cached shell still answers from the network', async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/abc/`;
  const { shellFirst } = loadWorker({ caches, fetchAsset: shellNetwork('first shell') });
  const result = await shellFirst({ url, mode: 'navigate' });

  assert.equal(await result.response.text(), shellMarkup('first shell'));
  await result.maintenance;
  assert.equal(await (await (await caches.open('mixdog-shell-v1')).match(url)).text(), shellMarkup('first shell'));
});

test('a document that names no release answers its launch and is not kept', async () => {
  const caches = memoryCacheStorage();
  const { shellFirst } = loadWorker({ caches, fetchAsset: async () => basicResponse('no release') });
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/`, mode: 'navigate' });
  assert.equal(await result.response.text(), 'no release');
  await result.maintenance;
  assert.equal(caches.peek('mixdog-shell-v1').size, 0);
});

const offline = async () => {
  throw new TypeError('Failed to fetch');
};

/** What a person sees of a document: its text outside scripts and styles. */
const visibleText = (html) =>
  html
    .replace(/<(script|style)[^>]*>[\s\S]*?<\/\1>/g, '')
    .replace(/<[^>]+>/g, '')
    .trim();

test('with no network and no saved shell a navigation answers the app background, never an error', async () => {
  const { shellFirst } = loadWorker({ cache: stubCache(), fetchAsset: offline });
  const result = await shellFirst({ url: 'https://relay/d/abc/', mode: 'navigate' });

  assert.equal(result.maintenance, null);
  assert.equal(result.response.status, 200);
  assert.match(result.response.headers.get('content-type'), /^text\/html/);
  assert.equal(result.response.headers.get('cache-control'), 'no-store');
  const html = await result.response.text();
  assert.match(html, /<html[^>]* style="background:#111">/);
  assert.equal(visibleText(html), '', 'no title, text or spinner');
});

test('a navigation outside the app documents still answers the background when offline', async () => {
  const worker = loadWorker({ caches: memoryCacheStorage(), fetchAsset: offline });
  let answer;
  let done = Promise.resolve();
  worker.listeners.get('fetch')({
    request: { url: `${WORKER_ORIGIN}/connect`, mode: 'navigate', method: 'GET' },
    respondWith: (promise) => {
      answer = promise;
    },
    waitUntil: (promise) => {
      done = promise;
    },
  });
  const response = await answer;
  await done;
  assert.equal(response.status, 200);
  assert.equal(visibleText(await response.text()), '');
});

const settle = () => new Promise((resolve) => setImmediate(resolve));

/** Runs the background frame's own script on a page double; `answers` are the probes' outcomes in turn, then 200. */
async function runOfflineFrame(answers) {
  const { shellFirst } = loadWorker({ cache: stubCache(), fetchAsset: offline });
  const html = await (await shellFirst({ url: 'https://relay/d/abc/', mode: 'navigate' })).response.text();
  const script = /<script>([\s\S]*)<\/script>/.exec(html)[1];
  const timers = [];
  const pageListeners = new Map();
  const probes = [];
  let reloads = 0;
  const page = {
    location: { href: 'https://relay/d/abc/', reload: () => reloads++ },
    document: {
      visibilityState: 'visible',
      addEventListener: (type, listener) => pageListeners.set(`document:${type}`, listener),
    },
    addEventListener: (type, listener) => pageListeners.set(type, listener),
    setTimeout: (callback, ms) => timers.push({ callback, ms }) && timers.length,
    clearTimeout: () => undefined,
    fetch: (url, init) => {
      probes.push({ url, init });
      return answers.shift()?.() ?? Promise.resolve({ ok: true, status: 200 });
    },
  };
  vm.runInNewContext(script, page);
  return { page, timers, pageListeners, probes, reloads: () => reloads };
}

test('the background frame reloads its document once it answers again', async () => {
  const { page, timers, pageListeners, probes, reloads } = await runOfflineFrame([
    () => Promise.reject(new TypeError('Failed to fetch')),
    () => Promise.resolve({ ok: false, status: 503 }),
  ]);

  assert.equal(probes.length, 0, 'nothing is fetched before the first wait');
  assert.equal(timers.at(-1).ms, 2_000);
  timers.at(-1).callback();
  await settle();
  assert.equal(probes[0].url, 'https://relay/d/abc/');
  assert.equal(probes[0].init.cache, 'no-store', 'the probe is never answered from a cache');
  assert.equal(reloads(), 0, 'still offline');
  assert.equal(timers.at(-1).ms, 4_000, 'the wait grows');
  // The network coming back is tried at once; a gateway that cannot reach the server is not its answer.
  pageListeners.get('online')();
  await settle();
  assert.equal(reloads(), 0);
  page.document.visibilityState = 'hidden';
  timers.at(-1).callback();
  await settle();
  assert.equal(probes.length, 2, 'a hidden page probes nothing');
  page.document.visibilityState = 'visible';
  pageListeners.get('document:visibilitychange')();
  await settle();
  assert.equal(reloads(), 1, 'the document answered: the page loads it');
});

test('the background frame shows a reachable server’s own answer; only an unreachable one keeps it waiting', async () => {
  const { timers, reloads } = await runOfflineFrame(
    [502, 503, 504, 404].map((status) => () => Promise.resolve({ ok: false, status }))
  );
  for (const status of [502, 503, 504]) {
    timers.at(-1).callback();
    await settle();
    assert.equal(reloads(), 0, `a ${status} gateway answer keeps waiting`);
  }
  timers.at(-1).callback();
  await settle();
  assert.equal(reloads(), 1, 'a removed device’s 404 is the server’s answer');
  // The reload's navigation then shows that answer, not the background again.
  const { shellFirst } = loadWorker({
    cache: stubCache(),
    fetchAsset: async () => new Response('gone', { status: 404 }),
  });
  const result = await shellFirst({ url: 'https://relay/d/abc/', mode: 'navigate' });
  assert.equal(result.response.status, 404);
  assert.equal(await result.response.text(), 'gone');
});

test('cache response is released before maintenance and burst trims coalesce', async () => {
  let releasePut;
  let keyScans = 0;
  const cache = {
    match: async () => null,
    put: async () =>
      new Promise((resolve) => {
        releasePut = resolve;
      }),
    keys: async () => {
      keyScans += 1;
      return [];
    },
    delete: async () => true,
  };
  const { cacheFirst, scheduleAssetCacheTrim } = loadWorker({ cache });
  const result = await cacheFirst({ url: 'https://relay/assets/bootstrap-hash.js' });

  assert.equal(result.response instanceof Response, true);
  assert.equal(typeof result.maintenance?.then, 'function');
  let maintained = false;
  void result.maintenance.then(() => {
    maintained = true;
  });
  await Promise.resolve();
  assert.equal(maintained, false);

  releasePut();
  const firstTrim = scheduleAssetCacheTrim(cache);
  const secondTrim = scheduleAssetCacheTrim(cache);
  assert.equal(firstTrim, secondTrim);
  await Promise.all([result.maintenance, firstTrim]);
  assert.equal(keyScans, 1);
});

function shellCache(cached) {
  return {
    match: async () => new Response(shellMarkup(cached)),
    put: async () => undefined,
    keys: async () => [],
    delete: async () => true,
  };
}

/** A same-origin (`basic`) network answer, as the worker stores only those. */
function basicResponse(body) {
  const response = new Response(body);
  Object.defineProperty(response, 'type', { value: 'basic' });
  return response;
}

function shellNetwork(body) {
  return async () => basicResponse(shellMarkup(body));
}

test('a no-store document is never kept as the shell and retires the cached one', async () => {
  const caches = memoryCacheStorage();
  const documents = await caches.open('mixdog-shell-v1');
  const update = async () => {
    const response = basicResponse('<h1>Update Mixdog on your PC</h1>');
    response.headers.set('cache-control', 'no-store');
    return response;
  };
  const worker = loadWorker({ caches, fetchAsset: update });

  // First visit: answered from the network, nothing kept.
  const first = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/a/` });
  await first.maintenance;
  assert.match(await first.response.text(), /Update Mixdog on your PC/);
  assert.equal(documents.size, 0);

  // A shell cached earlier would mask the page: it is dropped behind the first
  // paint, so the next launch shows the page.
  await documents.put(`${WORKER_ORIGIN}/d/a/`, new Response(shellMarkup('old shell')));
  const assets = await caches.open('mixdog-assets-v2');
  await assets.put(`${WORKER_ORIGIN}/assets/bootstrap-12345678.js`, new Response('asset'));
  const masked = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/a/` });
  await masked.maintenance;
  assert.equal(documents.size, 0);
  const next = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/a/` });
  assert.match(await next.response.text(), /Update Mixdog on your PC/);
});

test('a deploy found behind the paint is offered to the running app', async () => {
  const posted = [];
  const { shellFirst, SHELL_UPDATE_MESSAGE } = loadWorker({
    cache: shellCache('old shell'),
    windows: [{ url: `${WORKER_ORIGIN}/d/abc/`, postMessage: (message) => posted.push(message) }],
    fetchAsset: shellNetwork('new shell'),
  });
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/`, mode: 'navigate' });

  // The paint is unchanged: the previous document still answers immediately.
  assert.equal(await result.response.text(), shellMarkup('old shell'));
  await result.maintenance;
  // The worker builds its message inside its own realm, so compare values.
  assert.deepEqual(
    posted.map((message) => message.type),
    [SHELL_UPDATE_MESSAGE]
  );
});

test('explicit index navigation bypasses a still-bootable cached shell', async () => {
  const { shellFirst } = loadWorker({ cache: shellCache('old shell'), fetchAsset: shellNetwork('matching shell') });
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/index.html?sessionId=1`, mode: 'navigate' });
  assert.equal(await result.response.text(), shellMarkup('matching shell'));
});

test('an unchanged shell never disturbs the running app', async () => {
  const posted = [];
  const { shellFirst } = loadWorker({
    cache: shellCache('same shell'),
    windows: [{ url: `${WORKER_ORIGIN}/d/abc/`, postMessage: (message) => posted.push(message) }],
    fetchAsset: shellNetwork('same shell'),
  });
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/`, mode: 'navigate' });
  await result.maintenance;

  assert.deepEqual(posted, []);
});

test('a first launch has no previous document to compare against', async () => {
  const posted = [];
  const { shellFirst } = loadWorker({
    cache: stubCache(),
    windows: [{ url: `${WORKER_ORIGIN}/d/abc/`, postMessage: (message) => posted.push(message) }],
    fetchAsset: shellNetwork('first shell'),
  });
  const result = await shellFirst({ url: `${WORKER_ORIGIN}/d/abc/`, mode: 'navigate' });

  assert.equal(await result.response.text(), shellMarkup('first shell'));
  await result.maintenance;
  assert.deepEqual(posted, []);
});

test('an evicted bootstrap uses the fresh document instead of a broken cached release', async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/device/`;
  await (await caches.open('mixdog-shell-v1')).put(url, new Response(shellMarkup('old')));
  const worker = loadWorker({ caches, fetchAsset: shellNetwork('new') });
  const result = await worker.shellFirst({ url, mode: 'navigate' });
  assert.equal(await result.response.text(), shellMarkup('new'));
});

test('the assets of a cached shell are looked up side by side, and one missing entry means the network', async () => {
  const names = Array.from({ length: 5 }, (_, index) => `assets/chunk${index}-12345678.js`);
  const body =
    'cached<meta name="mixdog-shell-version" content="cached">' +
    `<meta name="mixdog-shell-assets" content="${names.join(',')}">`;
  const launch = async (missing) => {
    const caches = memoryCacheStorage();
    const url = `${WORKER_ORIGIN}/d/device/`;
    await (await caches.open('mixdog-shell-v1')).put(url, new Response(body));
    const answers = [];
    let everyLookupIsOut;
    const asked = new Promise((resolve) => {
      everyLookupIsOut = resolve;
    });
    const assets = {
      match: (key) =>
        new Promise((resolve) => {
          answers.push(() => resolve(key.includes(missing) ? undefined : new Response('asset')));
          if (answers.length === names.length) everyLookupIsOut();
        }),
    };
    const worker = loadWorker({
      caches: { ...caches, open: async (name) => (name === 'mixdog-assets-v2' ? assets : caches.open(name)) },
      fetchAsset: shellNetwork('network'),
    });
    const result = worker.shellFirst({ url, mode: 'navigate' });
    await asked; // before the first of them is answered
    for (const answer of answers) answer();
    return (await result).response.text();
  };
  assert.equal(await launch('none'), body);
  assert.equal(await launch('chunk3-'), shellMarkup('network'));
});

test('a late-starting page recovers a missed release notification by querying its version', async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/device/`;
  await (await caches.open('mixdog-shell-v1')).put(url, new Response(shellMarkup('new')));
  await (await caches.open('mixdog-assets-v2')).put(`${WORKER_ORIGIN}/assets/bootstrap-12345678.js`, new Response(''));
  const worker = loadWorker({ caches });
  const messages = [];
  let done;
  worker.listeners.get('message')({
    data: { type: 'mixdog:shell-check', version: 'old' },
    source: { url, postMessage: (message) => messages.push(message) },
    waitUntil: (promise) => {
      done = promise;
    },
  });
  await done;
  assert.equal(messages[0]?.type, worker.SHELL_UPDATE_MESSAGE);
  assert.equal(messages[0]?.version, 'new');
  assert.equal(messages[0]?.appVersion, '', 'a document of no known version names none');
  messages.length = 0;
  worker.listeners.get('message')({
    data: { type: 'mixdog:shell-check', version: 'new' },
    source: { url, postMessage: (message) => messages.push(message) },
    waitUntil: (promise) => {
      done = promise;
    },
  });
  await done;
  assert.equal(messages.length, 0);
});

test('a page kept open learns of a deploy when it returns to the foreground', async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/device/`;
  await (await caches.open('mixdog-shell-v1')).put(url, new Response(shellMarkup('old')));
  const messages = [];
  const client = { id: 'window-1', url, postMessage: (message) => messages.push(message) };
  const worker = loadWorker({ caches, windows: [client], fetchAsset: shellNetwork('new') });
  let done;
  worker.listeners.get('message')({
    data: { type: 'mixdog:shell-refresh' },
    source: client,
    waitUntil: (promise) => {
      done = promise;
    },
  });
  await done;
  assert.equal(messages[0]?.type, worker.SHELL_UPDATE_MESSAGE);
  assert.equal(messages[0]?.version, 'new');
  // The fresh document is retained, so the reload it prompts paints it.
  const stored = await (await caches.open('mixdog-shell-v1')).match(url);
  assert.equal(await stored.text(), shellMarkup('new'));
});

test('shell cache quota failure still returns the first successful network response', async () => {
  let requests = 0;
  const worker = loadWorker({
    cache: {
      match: async () => undefined,
      put: async () => {
        throw new Error('QuotaExceededError');
      },
    },
    fetchAsset: async () => {
      requests += 1;
      return shellNetwork('new')();
    },
  });
  const result = await worker.shellFirst({ url: `${WORKER_ORIGIN}/`, mode: 'navigate' });
  assert.equal(await result.response.text(), shellMarkup('new'));
  assert.equal(requests, 1);
});

test("a missing lazy chunk refreshes only its owner's shell and reports a recoverable release", async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/device/`;
  const messages = [];
  const worker = loadWorker({
    caches,
    windows: [{ id: 'page', url, postMessage: (message) => messages.push(message) }],
    fetchAsset: async (request) =>
      new URL(request.url).pathname.startsWith('/assets/')
        ? new Response('missing', { status: 404 })
        : shellNetwork('new')(),
  });
  let answer, done;
  worker.listeners.get('fetch')({
    clientId: 'page',
    request: new Request(`${WORKER_ORIGIN}/assets/lazy-12345678.js`),
    respondWith: (promise) => {
      answer = promise;
    },
    waitUntil: (promise) => {
      done = promise;
    },
  });
  assert.equal((await answer).status, 404);
  await done;
  assert.equal(messages[0]?.version, 'new');
  assert.equal(await (await (await caches.open('mixdog-shell-v1')).match(url)).text(), shellMarkup('new'));
});

function dispatchFetch(worker, url) {
  let answer;
  let done = Promise.resolve();
  worker.listeners.get('fetch')({
    clientId: 'page',
    request: new Request(url),
    respondWith: (promise) => {
      answer = promise;
    },
    waitUntil: (promise) => {
      done = promise;
    },
  });
  return { answer, done };
}

test('hashed assets under a device route are cached once and reused from any route', async () => {
  const caches = memoryCacheStorage();
  const requested = [];
  const worker = loadWorker({
    caches,
    fetchAsset: async (request) => {
      requested.push(new URL(request.url).pathname);
      return basicResponse('chunk');
    },
  });
  const first = dispatchFetch(worker, `${WORKER_ORIGIN}/d/device/assets/bootstrap-12345678.js`);
  assert.equal(await (await first.answer).text(), 'chunk');
  await first.done;
  assert.deepEqual(
    (await caches.peek('mixdog-assets-v2').keys()).map((key) => key.url),
    [`${WORKER_ORIGIN}/assets/bootstrap-12345678.js`]
  );
  for (const path of [
    '/d/device/assets/bootstrap-12345678.js',
    '/d/other/assets/bootstrap-12345678.js',
    '/assets/bootstrap-12345678.js',
  ]) {
    const again = dispatchFetch(worker, `${WORKER_ORIGIN}${path}`);
    assert.equal(await (await again.answer).text(), 'chunk');
    await again.done;
  }
  assert.deepEqual(requested, ['/d/device/assets/bootstrap-12345678.js']);
});

test('device-route live traffic and unhashed files never enter the asset cache', async () => {
  const caches = memoryCacheStorage();
  const worker = loadWorker({ caches });
  for (const path of [
    '/d/device/manifest.webmanifest',
    '/d/device/assets/boot.js',
    '/media/device/file-12345678.png',
  ]) {
    const result = dispatchFetch(worker, `${WORKER_ORIGIN}${path}`);
    await result.answer;
    await result.done;
  }
  assert.equal(caches.peek('mixdog-assets-v2'), undefined);
});

test('a device-route shell whose assets were cached through that route answers from cache', async () => {
  const caches = memoryCacheStorage();
  const url = `${WORKER_ORIGIN}/d/device/`;
  await (await caches.open('mixdog-shell-v1')).put(url, new Response(shellMarkup('cached')));
  const worker = loadWorker({ caches, fetchAsset: shellNetwork('new') });
  // The installed page requests its relative assets under its own route.
  const asset = dispatchFetch(worker, `${url}assets/bootstrap-12345678.js`);
  await asset.answer;
  await asset.done;
  const result = await worker.shellFirst({ url, mode: 'navigate' });
  assert.equal(await result.response.text(), shellMarkup('cached'));
  assert.equal(typeof result.maintenance?.then, 'function');
  await result.maintenance;
});

test('share and notification query variants reuse one document per device', async () => {
  const caches = memoryCacheStorage();
  const worker = loadWorker({ caches, fetchAsset: shellNetwork('new') });
  for (let index = 0; index < 30; index += 1) {
    const result = await worker.shellFirst({
      url: `${WORKER_ORIGIN}/d/a/?shared=${index}&sessionId=${index}`,
    });
    await result.maintenance;
  }
  const other = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/b/?sessionId=1` });
  await other.maintenance;
  const documents = caches.peek('mixdog-shell-v1');
  assert.deepEqual((await documents.keys()).map((key) => key.url).sort(), [
    `${WORKER_ORIGIN}/d/a/`,
    `${WORKER_ORIGIN}/d/b/`,
  ]);
});

test('document cache bounds both route count and retained bytes', async () => {
  for (const body of [shellMarkup('small'), shellMarkup('large') + 'x'.repeat(400_000)]) {
    const caches = memoryCacheStorage();
    const worker = loadWorker({ caches, fetchAsset: async () => basicResponse(body) });
    for (let index = 0; index < 20; index += 1) {
      const result = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/${index}/` });
      await result.maintenance;
    }
    const documents = caches.peek('mixdog-shell-v1');
    const keys = await documents.keys();
    let bytes = 0;
    for (const key of keys) bytes += (await (await documents.match(key)).arrayBuffer()).byteLength;
    assert.ok(keys.length <= 16);
    assert.ok(bytes <= 4 * 1024 * 1024);
    assert.ok(await documents.match(`${WORKER_ORIGIN}/d/19/`));
  }
});

test('oversized and non-shell responses remain usable without entering document storage', async () => {
  const caches = memoryCacheStorage();
  const body = 'x'.repeat(600_000);
  const worker = loadWorker({ caches, fetchAsset: async () => basicResponse(body) });
  for (const path of ['/d/a/', '/not-an-app-document']) {
    const result = await worker.shellFirst({ url: `${WORKER_ORIGIN}${path}` });
    assert.equal(await result.response.text(), body);
    await result.maintenance;
  }
  assert.equal(caches.peek('mixdog-shell-v1').size, 0);
});

test('the next successful refresh retires legacy query copies without deleting another cache', async () => {
  const caches = memoryCacheStorage();
  const documents = await caches.open('mixdog-shell-v1');
  await documents.put(`${WORKER_ORIGIN}/d/a/?shared=legacy`, new Response(shellMarkup('old')));
  const unrelated = await caches.open('mixdog-share-v1');
  await unrelated.put(`${WORKER_ORIGIN}/shared-file`, new Response('user image'));
  const worker = loadWorker({ caches, fetchAsset: shellNetwork('new') });
  const result = await worker.shellFirst({ url: `${WORKER_ORIGIN}/d/a/` });
  await result.maintenance;
  assert.equal(documents.size, 1);
  assert.equal(await documents.match(`${WORKER_ORIGIN}/d/a/?shared=legacy`), undefined);
  assert.equal(unrelated.size, 1);
});
