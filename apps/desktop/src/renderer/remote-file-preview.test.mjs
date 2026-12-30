import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { FrameSizeObserver } from './test-support/test-dom.mjs';

const dom = new JSDOM('<!doctype html><body></body>');
globalThis.DOMParser = dom.window.DOMParser;
globalThis.document = dom.window.document;
globalThis.window = dom.window;
globalThis.ResizeObserver = FrameSizeObserver;

const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
const { enforceRendererCacheBudget, totalBudgetedChars } = await import('./renderer-cache-budget.ts');
const { createRemotePreviewApi, getMediaSessionEpoch, retainBlobPreviewUrl, subscribeMediaSession } = await import(
  './remote-file-preview.ts'
);
const { buildPageSrcdoc, resolvePageReference } = await import('./remote-page-inliner.ts');
const { openSandboxedPagePreview, PREVIEW_LINK, sandboxedPageDocument } = await import('./sandboxed-page-preview.ts');
const { sandboxStorageShimScript } = await import('../shared/sandbox-storage-shim.ts');

// Fake host serving `files` through the same two methods as the real one.
function fakeHost(files) {
  const calls = [];
  const call = async (method, params) => {
    calls.push([method, ...params]);
    const [, rel] = params;
    const file = files[rel];
    if (!file) throw new Error('missing');
    if (method === 'previewProjectFile') return { kind: 'video', mime: file.mime, mtimeMs: 1, size: file.bytes.length };
    const [, , , offset, length] = params;
    const slice = file.bytes.subarray(offset, offset + length);
    return {
      data: Buffer.from(slice).toString('base64'),
      mime: file.mime,
      offset,
      size: file.bytes.length,
      mtimeMs: 1,
    };
  };
  return { call, calls };
}
const file = (text, mime) => ({ bytes: Buffer.from(text), mime });

async function withFetch(fetchImpl, body) {
  const original = globalThis.fetch;
  globalThis.fetch = fetchImpl;
  try {
    await body();
  } finally {
    globalThis.fetch = original;
  }
}

test('a host with the media lane is previewed by streaming, with no RPC range reads', async () => {
  const calls = [];
  const probes = [];
  const call = async (method) => {
    calls.push(method);
    return { kind: 'video', mime: 'video/mp4', mtimeMs: 3, size: 1e12, mediaAssetId: 'aaaaaaaa-1111' };
  };
  await withFetch(
    async (url, init) => {
      probes.push([url, init.headers.Range]);
      return new Response(null, { status: 206 });
    },
    async () => {
      const api = createRemotePreviewApi(
        call,
        (assetId, variant) => `https://relay.test/media/${assetId}?variant=${variant}&sid=s`
      );
      const preview = await api.previewProjectFile('p', 'big.mp4');
      assert.equal(preview.url, 'https://relay.test/media/aaaaaaaa-1111?variant=original&sid=s');
      assert.equal(preview.kind, 'video');
      assert.equal(preview.size, 1e12);
      assert.deepEqual(calls, ['previewProjectFile']);
      assert.deepEqual(probes, [[preview.url, 'bytes=0-0']]);
    }
  );
});

test('an older host, a missing lane, or a lane that does not answer keeps the RPC blob path', async () => {
  globalThis.URL.createObjectURL = () => 'blob:test/fallback';
  globalThis.URL.revokeObjectURL = () => {};
  const bytes = Buffer.from('hello');
  const hostCall = (extra) => async (method, params) => {
    if (method === 'previewProjectFile')
      return { kind: 'video', mime: 'video/mp4', mtimeMs: 1, size: bytes.length, ...extra };
    const [, , , offset, length] = params;
    return {
      data: bytes.subarray(offset, offset + length).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: bytes.length,
      mtimeMs: 1,
    };
  };
  const laneUrl = (id) => `https://relay.test/media/${id}`;
  await withFetch(
    async () => new Response(null, { status: 503 }),
    async () => {
      // Old host: no lease in its answer.
      const old = createRemotePreviewApi(hostCall({}), laneUrl);
      assert.equal((await old.previewProjectFile('p', 'a.mp4')).url, 'blob:test/fallback');
      // New host, but this browser has no lane (no worker / old host handshake).
      const noLane = createRemotePreviewApi(hostCall({ mediaAssetId: 'aaaaaaaa-1111' }), () => '');
      assert.equal((await noLane.previewProjectFile('p', 'a.mp4')).url, 'blob:test/fallback');
      // Lane advertised but the relay or host refuses it (version skew).
      const refused = createRemotePreviewApi(hostCall({ mediaAssetId: 'aaaaaaaa-1111' }), laneUrl);
      assert.equal((await refused.previewProjectFile('p', 'a.mp4')).url, 'blob:test/fallback');
    }
  );
  await withFetch(
    async () => {
      throw new TypeError('network');
    },
    async () => {
      const failing = createRemotePreviewApi(hostCall({ mediaAssetId: 'aaaaaaaa-1111' }), laneUrl);
      assert.equal((await failing.previewProjectFile('p', 'b.mp4')).url, 'blob:test/fallback');
    }
  );
});

test('a file of any size no lane serves is read whole in pieces, never of two versions', async () => {
  let made = null;
  globalThis.URL.createObjectURL = (blob) => {
    made = blob;
    return 'blob:test/large';
  };
  const size = 70 * 1024 * 1024 + 5;
  const marks = [0, 9 * 1024 * 1024, size - 1];
  let changesAt = Number.POSITIVE_INFINITY;
  const host = async (method, [, , , offset, length]) => {
    const meta = { mime: 'application/pdf', mtimeMs: offset >= changesAt ? 2 : 1, size };
    if (method === 'previewProjectFile') return { kind: 'pdf', ...meta, mtimeMs: 1 };
    const data = new Uint8Array(Math.min(length, size - offset));
    for (const mark of marks) if (mark >= offset && mark < offset + data.length) data[mark - offset] = 7;
    return { ...meta, offset, data };
  };
  const progress = [];
  const { url } = await createRemotePreviewApi(host).previewProjectFile('p', 'x.pdf', null, {
    onProgress: (received, total) => progress.push([received, total]),
  });
  assert.deepEqual(
    [url, made.size, made.type, progress.at(-1)],
    ['blob:test/large', size, 'application/pdf', [size, size]]
  );
  for (const mark of marks) assert.deepEqual([...new Uint8Array(await made.slice(mark, mark + 1).arrayBuffer())], [7]);
  changesAt = 30 * 1024 * 1024;
  await assert.rejects(createRemotePreviewApi(host).previewProjectFile('p', 'x.pdf'), /changed while/);
});

test('a picture comes as the screen fits it, once per version, and its original only when it is asked for', async () => {
  const { createRemotePageCache } = await import('./remote-file-preview.ts');
  const { naturalSize, pictureOriginal } = await import('./fitted-picture.ts');
  const { blobFromUrl } = await import('./file-download-transfer.ts');
  let made = 0;
  globalThis.URL.createObjectURL = () => `blob:test/fitted-${++made}`;
  globalThis.URL.revokeObjectURL = () => {};
  const original = Buffer.from('the original');
  const asked = [];
  const host = async (method, params) => {
    asked.push(method);
    if (method === 'previewProjectFileRange')
      return { data: original, mime: 'image/png', offset: 0, size: original.length, mtimeMs: 1, version: 'v1' };
    const { fit } = params[3];
    assert.deepEqual([fit.width, fit.height], [window.innerWidth, window.innerHeight]);
    const meta = { kind: 'image', mime: 'image/png', mtimeMs: 1, size: original.length, version: 'v1' };
    return fit.known === 'v1'
      ? meta
      : { ...meta, width: 4000, height: 2000, fitted: 'image/webp', data: Buffer.from('small') };
  };
  const cache = createRemotePageCache(() => 'pairing');
  const first = await createRemotePreviewApi(host, undefined, cache).previewProjectFile('p', 'shot.png');
  assert.deepEqual(asked, ['previewProjectFile']);
  assert.equal(pictureOriginal(first.url).fitted, window.innerWidth);
  assert.deepEqual(naturalSize({ src: first.url, naturalWidth: 1024 }), { width: 4000, height: 2000 });
  // Another surface: the version is held, so the answer carries no picture and the shown one is still the fitted one.
  const second = await createRemotePreviewApi(host, undefined, cache).previewProjectFile('p', 'shot.png');
  assert.equal(pictureOriginal(second.url).width, 4000);
  assert.deepEqual(asked, ['previewProjectFile', 'previewProjectFile']);
  assert.equal(await (await blobFromUrl(first.url)).text(), 'the original');
  assert.equal(asked.at(-1), 'previewProjectFileRange');
});

test('page references resolve inside the project only', () => {
  assert.equal(resolvePageReference('site/index.html', 'css/a.css?v=1'), 'site/css/a.css');
  assert.equal(resolvePageReference('site/index.html', '../shared/a.js'), 'shared/a.js');
  assert.equal(resolvePageReference('site/index.html', '/root.png'), 'root.png');
  assert.equal(resolvePageReference('index.html', '../escape.png'), '');
  assert.equal(resolvePageReference('index.html', 'https://x.test/a.js'), '');
  assert.equal(resolvePageReference('index.html', '//x.test/a.js'), '');
  assert.equal(resolvePageReference('index.html', 'data:image/png;base64,AA'), '');
});

test('a page is inlined with its relative assets; a missing one is broken, an outside one kept', async () => {
  const host = fakeHost({
    'site/index.html': file(
      '<link rel="stylesheet" href="a.css"><script src="app.js"></script><img src="p.png"><img src="gone.png"><script src="https://cdn.test/x.js"></script>',
      'text/html'
    ),
    'site/a.css': file('body{color:red}', 'text/css'),
    'site/app.js': file('var s="</script>";', 'text/javascript'),
    'site/p.png': file('PNG', 'image/png'),
  });
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null);
  assert.match(html, /<style>body\{color:red\}<\/style>/);
  assert.match(html, /<script>var s="<\\\/script>";<\/script>/);
  assert.match(html, /src="data:image\/png;base64,UE5H"/);
  assert.match(html, /<img src="data:,">/);
  assert.match(html, /src="https:\/\/cdn\.test\/x\.js"/);
});

test('a remote visualize page carries a fetch for its own files only, read through the pane range', async () => {
  const { readRemoteVisualizePane } = await import('./remote-file-preview.ts');
  const calls = [];
  const files = { 'site/index.html': 'page', 'site/data/x.json': '{"n":1}' };
  const call = async (method, params) => {
    calls.push([method, ...params]);
    if (method === 'visualizePaneFile')
      return { kind: 'html', mime: 'text/html', size: 4, mtimeMs: 1, rel: 'site/index.html' };
    const [, , rel, offset, length] = params;
    if (!(rel in files)) throw new Error('This file is not part of the visualize tab.');
    const bytes = Buffer.from(files[rel]).subarray(offset, offset + length);
    return { data: bytes.toString('base64'), mime: 'application/json', offset, size: files[rel].length, mtimeMs: 1 };
  };
  const source = await readRemoteVisualizePane(call, 's1', 'v1', 1);
  assert.equal(source.page, 'site/index.html');
  const reply = await source.fetch('/site/data/x.json');
  assert.equal(Buffer.from(reply.bytes).toString(), '{"n":1}');
  assert.equal(reply.mime, 'application/json');
  // The range call names the tab, the resolved path and this pane's index.
  assert.deepEqual(calls.at(-1).slice(0, 4), ['visualizePaneRange', 's1', 'v1', 'site/data/x.json']);
  assert.equal(calls.at(-1)[6], 1);
  // Outside URLs and climbs out of the root never reach the host.
  const before = calls.length;
  await assert.rejects(source.fetch('https://x.test/a.json'), /own project files/);
  await assert.rejects(source.fetch('/../secret.txt'), /own project files/);
  assert.equal(calls.length, before);
  // The host's own refusal (an unlisted file) surfaces as a failure.
  await assert.rejects(source.fetch('/site/other.bin'), /not part of the visualize tab/);
});

test('a pane read to be saved is asked for as the file itself, its ranges too; one read to be shown is not', async () => {
  const { readRemoteVisualizePane } = await import('./remote-file-preview.ts');
  const calls = [];
  const call = async (method, params) => {
    calls.push([method, params]);
    if (method === 'visualizePaneFile')
      return { kind: 'document', mime: 'application/octet-stream', size: 2, mtimeMs: 1, rel: 'a.docx', version: '1' };
    return { data: 'UEs=', mime: 'application/octet-stream', offset: 0, size: 2, mtimeMs: 1, version: '1' };
  };
  const { file } = await readRemoteVisualizePane(call, 's1', 'v1', 0, undefined, undefined, { asFile: true });
  await file.range(0, 2);
  assert.equal(calls[0][1][3].original, true);
  assert.deepEqual(calls[1], ['visualizePaneRange', ['s1', 'v1', 'a.docx', 0, 2, 0, true]]);
  calls.length = 0;
  URL.revokeObjectURL((await readRemoteVisualizePane(call, 's1', 'v1', 0)).url);
  assert.equal(calls[0][1][3].original, undefined);
  assert.equal(calls[1][1].length, 6);
});

test('the viewer frame is sandboxed to scripts only, hands the document over on ready, and closes', async () => {
  const close = openSandboxedPagePreview('<p>x</p>', 'index.html');
  const frame = document.querySelector('iframe');
  assert.equal(frame.getAttribute('sandbox'), 'allow-scripts');
  await Promise.resolve();
  assert.equal(frame.getAttribute('src'), '/preview-frame');
  const posted = [];
  const frameWindow = frame.contentWindow;
  frameWindow.postMessage = (message, target) => posted.push([message, target]);
  const ready = { type: 'mixdog-preview-ready' };
  // A message from anything but the frame is ignored.
  dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data: ready, source: dom.window }));
  assert.equal(posted.length, 0);
  dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data: ready, source: frameWindow }));
  // Only one document is ever delivered.
  dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data: ready, source: frameWindow }));
  // The document arrives with the storage shim ahead of the page's own markup.
  assert.deepEqual(posted, [[{ type: 'mixdog-preview-document', html: sandboxedPageDocument('<p>x</p>') }, '*']]);
  assert.ok(posted[0][0].html.startsWith(`<script>${sandboxStorageShimScript()}</script>`));
  assert.ok(posted[0][0].html.endsWith('<p>x</p>'));
  close();
  assert.equal(document.querySelector('iframe'), null);
});

test('the app opens only outside web links the framed page hands over, every time', async () => {
  const opened = [];
  dom.window.open = (...args) => opened.push(args);
  const activation = { isActive: false };
  Object.defineProperty(dom.window.navigator, 'userActivation', { configurable: true, value: activation });
  const close = openSandboxedPagePreview('<p>z</p>', 'index.html');
  await Promise.resolve();
  const frameWindow = document.querySelector('iframe').contentWindow;
  const link = (href, source = frameWindow) =>
    dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data: { type: PREVIEW_LINK, href }, source }));
  // A page posting the message with no click behind it opens nothing.
  link('https://example.com/?leak=1');
  assert.deepEqual(opened, []);
  activation.isActive = true;
  for (let cycle = 0; cycle < 3; cycle += 1) link('https://example.com/');
  // The app's own origin (where a relative link lands), other schemes and
  // anything not from the frame are ignored.
  link(`${dom.window.location.origin}/secret`);
  link('javascript:alert(1)');
  link('file:///C:/Users/me/.ssh/id_rsa');
  link('https://evil.example/', dom.window);
  assert.deepEqual(opened, [
    ['https://example.com/', '_blank', 'noopener,noreferrer'],
    ['https://example.com/', '_blank', 'noopener,noreferrer'],
    ['https://example.com/', '_blank', 'noopener,noreferrer'],
  ]);
  close();
});

test('remote preview blob URLs pin while leased, revoke on trim/reclaim once unleased, and refresh mounted previews after backgrounding', async () => {
  _runIdleReclaimForTest();
  await Promise.resolve();
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  let seq = 0;
  const revoked = [];
  URL.createObjectURL = () => `blob:test-${++seq}`;
  URL.revokeObjectURL = (value) => {
    revoked.push(value);
  };
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => visibility,
  });
  let epochBumps = 0;
  const stopMedia = subscribeMediaSession(() => {
    epochBumps += 1;
  });
  try {
    const bytes = new Uint8Array(400_000);
    const host = fakeHost({
      'a.bin': { mime: 'application/octet-stream', bytes },
      'b.bin': { mime: 'application/octet-stream', bytes },
      'c.bin': { mime: 'application/octet-stream', bytes },
      'd.bin': { mime: 'application/octet-stream', bytes },
      'inflight.bin': { mime: 'application/octet-stream', bytes },
    });
    const api = createRemotePreviewApi(host.call);

    const before = totalBudgetedChars();
    const first = await api.previewProjectFile('/p', 'a.bin');
    assert.ok(totalBudgetedChars() - before >= 200_000, 'blob URL bytes are accounted in the shared cache budget');

    // A leased (mounted/active) preview URL must survive budget trim and idle reclaim.
    const releaseFirst = retainBlobPreviewUrl(first.url);
    assert.ok(releaseFirst, 'live blob URL can be leased');
    enforceRendererCacheBudget(0);
    _runIdleReclaimForTest();
    await Promise.resolve();
    assert.deepEqual(revoked, [], 'leased blob URL is not revoked while displayed');

    // Releasing the lease allows budget trim to evict and revoke it.
    releaseFirst();
    enforceRendererCacheBudget(0);
    await Promise.resolve();
    assert.deepEqual(revoked, [first.url], 'budget trim revokes unleased blob URLs');
    assert.equal(retainBlobPreviewUrl(first.url), null, 'revoked blob URL cannot be leased again');

    const second = await api.previewProjectFile('/p', 'b.bin');
    _runIdleReclaimForTest();
    await Promise.resolve();
    assert.deepEqual(revoked, [first.url, second.url], 'idle reclaim revokes unleased blob URLs');

    // Backgrounding respects isPinned: leased and in-flight blob URLs stay alive, unleased ones are revoked,
    // and active in-flight fetches mark visibility return to bump mediaSessionEpoch.
    const third = await api.previewProjectFile('/p', 'c.bin');
    const releaseThird = retainBlobPreviewUrl(third.url);
    assert.ok(releaseThird);
    const fourth = await api.previewProjectFile('/p', 'd.bin');
    const epochBefore = getMediaSessionEpoch();
    visibility = 'hidden';
    document.dispatchEvent(new dom.window.Event('visibilitychange'));
    await Promise.resolve();
    assert.deepEqual(
      revoked,
      [first.url, second.url, fourth.url],
      'backgrounding revokes unleased blob URLs while keeping leased (pinned) URLs intact'
    );
    assert.equal(epochBumps, 0, 'hiding does not bump media session epoch yet');

    visibility = 'visible';
    document.dispatchEvent(new dom.window.Event('visibilitychange'));
    assert.equal(getMediaSessionEpoch(), epochBefore + 1, 'returning visible refreshes after unpinned eviction');
    assert.equal(epochBumps, 1);
    releaseThird();
    enforceRendererCacheBudget(0);

    // Active in-flight fetch during hidden stays unrevoked and triggers refresh on visibility return.
    let releaseInflight;
    const inflightStarted = new Promise((resolve) => {
      const origCall = host.call;
      host.callWithGate = async (method, params) => {
        if (method !== 'previewProjectFile' && params?.[1] === 'inflight.bin' && params?.[3] === 0) {
          resolve();
          await new Promise((done) => {
            releaseInflight = done;
          });
        }
        return origCall(method, params);
      };
    });
    const inflightApi = createRemotePreviewApi(host.callWithGate);
    const inflightPromise = inflightApi.previewProjectFile('/p', 'inflight.bin');
    await inflightStarted;
    const epochBeforeInflight = getMediaSessionEpoch();
    visibility = 'hidden';
    document.dispatchEvent(new dom.window.Event('visibilitychange'));
    releaseInflight();
    const inflight = await inflightPromise;
    assert.ok(!revoked.includes(inflight.url), 'in-flight blob URL is not silently revoked on hide');
    visibility = 'visible';
    document.dispatchEvent(new dom.window.Event('visibilitychange'));
    assert.equal(
      getMediaSessionEpoch(),
      epochBeforeInflight + 1,
      'active in-flight fetch during hide marks visibility return for refresh'
    );
  } finally {
    stopMedia();
    visibility = 'visible';
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  }
});
