import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.DOMParser = window.DOMParser;
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
URL.createObjectURL = () => 'blob:test/pane';
URL.revokeObjectURL = () => {};

const { createRemotePageCache, createRemotePreviewApi, readRemoteVisualizePane } = await import(
  './remote-file-preview.ts'
);
const { buildPageSrcdoc } = await import('./remote-page-inliner.ts');
const { servePageFetches, PAGE_FETCH_REQUEST } = await import('./page-fetch-bridge.ts');
const {
  createRemoteByteBudget,
  readRemoteFile,
  REMOTE_PREVIEW_CHUNK_BYTES,
  REMOTE_PREVIEW_MAX_BYTES,
  RemoteFileChangedError,
} = await import('./remote-file-range.ts');
const { loadSandboxedPage, openSandboxedPagePreview } = await import('./sandboxed-page-preview.ts');
const { VisualizePane } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

function fakePaneHost(files, errors = {}, options = {}) {
  const rangeCalls = [];
  const call = async (method, params) => {
    if (method === 'visualizePaneFile') {
      const rel = options.rel ?? 'site/index.html';
      const entry = files[rel];
      const contentId = options.contentId
        ? `live:${createHash('sha256').update(entry.bytes).digest('hex')}`
        : undefined;
      return {
        kind: 'html',
        mime: entry.mime,
        size: entry.bytes.length,
        mtimeMs: entry.mtimeMs ?? 1,
        rel,
        ...(contentId ? { contentId } : {}),
      };
    }
    if (method === 'visualizePaneRange') {
      const [, , rel, offset, length] = params;
      rangeCalls.push({ rel, offset, length });
      if (options.onRange) await options.onRange({ rel, offset, length });
      if (errors[rel]) throw new Error(errors[rel]);
      const entry = files[rel];
      if (!entry) throw new Error(`ENOENT: no such file or directory '${rel}'`);
      const slice = entry.bytes.subarray(offset, offset + length);
      return {
        data: Buffer.from(slice).toString('base64'),
        mime: entry.mime,
        offset,
        size: entry.bytes.length,
        mtimeMs: entry.mtimeMs ?? 1,
      };
    }
    throw new Error(`unexpected method ${method}`);
  };
  return { call, rangeCalls };
}

function fakePreviewHost(files, errors = {}) {
  const rangeCalls = [];
  const call = async (method, params) => {
    if (method !== 'previewProjectFileRange') throw new Error(`unexpected method ${method}`);
    const [, rel, , offset, length] = params;
    rangeCalls.push({ rel, offset, length });
    if (errors[rel]) throw new Error(errors[rel]);
    const entry = files[rel];
    if (!entry) throw new Error(`ENOENT: no such file or directory '${rel}'`);
    const slice = entry.bytes.subarray(offset, offset + length);
    return {
      data: Buffer.from(slice).toString('base64'),
      mime: entry.mime,
      offset,
      size: entry.bytes.length,
      mtimeMs: entry.mtimeMs ?? 1,
    };
  };
  return { call, rangeCalls };
}

test('scriptless fallback shows images, srcset, poster, and CSS url() without relying on page scripts', async (t) => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="app.css"></head><body>' +
          '<img id="hero" src="hero.png" srcset="hero.png 1x, hero@2x.png 2x">' +
          '<video id="vid" poster="poster.jpg" src="clip.mp4"></video>' +
          '</body></html>'
      ),
      mime: 'text/html',
    },
    'site/app.css': { bytes: Buffer.from('.bg{background:url("photo (1).png")}'), mime: 'text/css' },
    'site/photo (1).png': { bytes: Buffer.from('PAREN'), mime: 'image/png' },
    'site/hero.png': { bytes: Buffer.from('P1'), mime: 'image/png' },
    'site/hero@2x.png': { bytes: Buffer.from('P2'), mime: 'image/png' },
    'site/poster.jpg': { bytes: Buffer.from('J1'), mime: 'image/jpeg' },
    'site/clip.mp4': { bytes: Buffer.from('M1'), mime: 'video/mp4' },
  };
  const host = fakePaneHost(files);
  const source = await readRemoteVisualizePane(host.call, 's1', 'tab-scriptless', 0);
  assert.deepEqual(source.resourceFailures ?? [], []);

  // Simulate /preview-frame never answering so loadSandboxedPage uses the scriptless srcdoc fallback.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const stop = loadSandboxedPage(frame, source.srcdoc);
  try {
    t.mock.timers.tick(3100);
    assert.ok(frame.srcdoc, 'fallback populated frame.srcdoc');
    const fallbackDoc = new DOMParser().parseFromString(frame.srcdoc, 'text/html');
    const hero = fallbackDoc.getElementById('hero');
    assert.equal(hero.getAttribute('src'), `data:image/png;base64,${Buffer.from('P1').toString('base64')}`);
    assert.equal(
      hero.getAttribute('srcset'),
      `data:image/png;base64,${Buffer.from('P1').toString('base64')} 1x, data:image/png;base64,${Buffer.from('P2').toString('base64')} 2x`
    );
    assert.equal(
      fallbackDoc.getElementById('vid').getAttribute('poster'),
      `data:image/jpeg;base64,${Buffer.from('J1').toString('base64')}`
    );
    assert.match(
      fallbackDoc.querySelector('style').textContent,
      new RegExp(`url\\("data:image/png;base64,${Buffer.from('PAREN').toString('base64')}"\\)`)
    );
    assert.doesNotMatch(frame.srcdoc, /data-mixdog-/);
  } finally {
    stop();
    frame.remove();
  }
});

test('nested iframes past depth 2 and @import chains past depth 4 inline cleanly while cycles stop', async () => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="s0.css"></head><body><iframe src="f1.html"></iframe></body></html>'
      ),
      mime: 'text/html',
    },
    'site/s0.css': { bytes: Buffer.from('@import "s1.css"; .s0{order:0}'), mime: 'text/css' },
    'site/s1.css': { bytes: Buffer.from('@import "s2.css"; .s1{order:1}'), mime: 'text/css' },
    'site/s2.css': { bytes: Buffer.from('@import "s3.css"; .s2{order:2}'), mime: 'text/css' },
    'site/s3.css': { bytes: Buffer.from('@import "s4.css"; .s3{order:3}'), mime: 'text/css' },
    'site/s4.css': { bytes: Buffer.from('@import "s5.css"; .s4{order:4}'), mime: 'text/css' },
    'site/s5.css': { bytes: Buffer.from('@import "s0.css"; .s5{order:5}'), mime: 'text/css' },
    'site/f1.html': { bytes: Buffer.from('<p>f1</p><iframe src="f2.html"></iframe>'), mime: 'text/html' },
    'site/f2.html': { bytes: Buffer.from('<p>f2</p><iframe src="f3.html"></iframe>'), mime: 'text/html' },
    'site/f3.html': { bytes: Buffer.from('<p>f3</p><iframe src="f4.html"></iframe>'), mime: 'text/html' },
    'site/f4.html': { bytes: Buffer.from('<p>f4</p><iframe src="index.html"></iframe>'), mime: 'text/html' },
  };
  const host = fakePreviewHost(files);
  const failures = [];
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => failures.push(failure),
  });
  assert.deepEqual(failures, []);
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const css = doc.querySelector('style').textContent;
  for (let i = 0; i <= 5; i += 1) assert.match(css, new RegExp(`\\.s${i}\\{order:${i}\\}`));
  let cursor = doc;
  for (let depth = 1; depth <= 4; depth += 1) {
    const iframe = cursor.querySelector('iframe');
    assert.ok(iframe.hasAttribute('srcdoc'), `expected depth ${depth} iframe to be inlined`);
    cursor = new DOMParser().parseFromString(iframe.getAttribute('srcdoc'), 'text/html');
    assert.match(cursor.body.textContent, new RegExp(`f${depth}`));
  }
  assert.equal(cursor.querySelector('iframe').getAttribute('src'), 'index.html', 'cyclic iframe stops cleanly');
});

test('non-HTML iframes are decided from the first range MIME without reading further chunks or reporting size failures', async () => {
  const fiveMiB = Buffer.alloc(REMOTE_PREVIEW_CHUNK_BYTES * 2 + 1024, 0x25);
  const rangeCalls = [];
  const call = async (method, params) => {
    if (method !== 'previewProjectFileRange') throw new Error(`unexpected method ${method}`);
    const [, rel, , offset, length] = params;
    rangeCalls.push({ rel, offset, length });
    if (rel === 'site/index.html') {
      const html = Buffer.from(
        '<!doctype html><html><body><iframe src="report.pdf"></iframe><iframe src="huge.pdf"></iframe></body></html>'
      );
      return {
        data: html.subarray(offset, offset + length).toString('base64'),
        mime: 'text/html',
        offset,
        size: html.length,
        mtimeMs: 1,
      };
    }
    if (rel === 'site/report.pdf') {
      return {
        data: fiveMiB.subarray(offset, offset + length).toString('base64'),
        mime: 'application/pdf',
        offset,
        size: fiveMiB.length,
        mtimeMs: 1,
      };
    }
    if (rel === 'site/huge.pdf') {
      return {
        data: Buffer.from('%PDF-1.7').toString('base64'),
        mime: 'application/pdf',
        offset,
        size: REMOTE_PREVIEW_MAX_BYTES * 2,
        mtimeMs: 1,
      };
    }
    throw new Error(`ENOENT: ${rel}`);
  };
  const failures = [];
  const html = await buildPageSrcdoc(call, 'p', 'site/index.html', null, {
    onFailure: (failure) => failures.push(failure),
  });
  assert.deepEqual(failures, []);
  assert.deepEqual(
    rangeCalls.filter((entry) => entry.rel === 'site/report.pdf').map((entry) => entry.offset),
    [0],
    'multi-chunk PDF iframe stops after the first range'
  );
  assert.deepEqual(
    rangeCalls.filter((entry) => entry.rel === 'site/huge.pdf').map((entry) => entry.offset),
    [0],
    'oversized PDF iframe stops on MIME check before size rejection'
  );
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const [report, huge] = doc.querySelectorAll('iframe');
  assert.equal(report.getAttribute('src'), 'report.pdf');
  assert.equal(report.hasAttribute('srcdoc'), false);
  assert.equal(huge.getAttribute('src'), 'huge.pdf');
  assert.equal(huge.hasAttribute('srcdoc'), false);
});

test('readRemoteFile with a shared RemoteByteBudget bounds concurrent reads together in FIFO order', async () => {
  const twoHalfMiB = Buffer.alloc(REMOTE_PREVIEW_CHUNK_BYTES + 512 * 1024, 0x31);
  const small = Buffer.from('small');
  const files = {
    'a.bin': { bytes: twoHalfMiB, mime: 'application/octet-stream' },
    'b.bin': { bytes: twoHalfMiB, mime: 'application/octet-stream' },
    'c.bin': { bytes: small, mime: 'application/octet-stream' },
  };
  let releaseAChunk1;
  let bChunk1Started = false;
  let cCompleted = false;
  const call = async (_method, params) => {
    const [, rel, , offset, length] = params;
    if (rel === 'a.bin' && offset > 0 && !releaseAChunk1) {
      await new Promise((resolve) => {
        releaseAChunk1 = resolve;
      });
    }
    if (rel === 'b.bin' && offset > 0) bChunk1Started = true;
    const entry = files[rel];
    return {
      data: entry.bytes.subarray(offset, offset + length).toString('base64'),
      mime: entry.mime,
      offset,
      size: entry.bytes.length,
      mtimeMs: 1,
    };
  };
  const budget = createRemoteByteBudget(3 * 1024 * 1024);
  const pA = readRemoteFile(call, ['p', 'a.bin', null], REMOTE_PREVIEW_MAX_BYTES, { byteBudget: budget });
  while (!releaseAChunk1) await tick(0);
  const pB = readRemoteFile(call, ['p', 'b.bin', null], REMOTE_PREVIEW_MAX_BYTES, { byteBudget: budget });
  await tick(5);
  const pC = readRemoteFile(call, ['p', 'c.bin', null], REMOTE_PREVIEW_MAX_BYTES, { byteBudget: budget }).then(
    (res) => {
      cCompleted = true;
      return res;
    }
  );
  await tick(10);
  assert.equal(bChunk1Started, false, 'b.bin waits until a.bin frees budget');
  assert.equal(cCompleted, false, 'FIFO budget prevents small reads from starving queued large reads');

  releaseAChunk1();
  const [resA, resB, resC] = await Promise.all([pA, pB, pC]);
  assert.equal(resA.size, twoHalfMiB.length);
  assert.equal(resB.size, twoHalfMiB.length);
  assert.equal(resC.size, small.length);
  assert.equal(bChunk1Started, true);
});

test('inliner and page fetch bridge report the same normalized reference so VisualizePane dedupes them', async () => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><html><body><img src="photo%20(1).png"></body></html>'),
      mime: 'text/html',
    },
  };
  const host = fakePreviewHost(files, {
    'site/photo (1).png': "ENOENT: no such file or directory 'site/photo (1).png'",
  });
  const inlinerFailures = [];
  await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => inlinerFailures.push(failure),
  });

  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const bridgeFailures = [];
  const stop = servePageFetches(
    frame,
    async () => {
      throw new Error("ENOENT: no such file or directory 'site/photo (1).png'");
    },
    (failure) => bridgeFailures.push(failure)
  );
  try {
    frame.contentWindow.postMessage = () => {};
    window.dispatchEvent(
      new window.MessageEvent('message', {
        data: { type: PAGE_FETCH_REQUEST, id: 1, reference: '/site/photo%20(1).png' },
        source: frame.contentWindow,
      })
    );
    await tick(5);
  } finally {
    stop();
    frame.remove();
  }

  assert.equal(inlinerFailures.length, 1);
  assert.equal(bridgeFailures.length, 1);
  assert.deepEqual(bridgeFailures[0], inlinerFailures[0]);
  assert.equal(bridgeFailures[0].reference, 'site/photo (1).png');
});

test('page cache keeps pages whose only failures are final and drops pages with transient failures or inlined siblings', async () => {
  // Case 1: over-budget video (final failure, no sibling inlined) -> kept in cache.
  const overBudgetFiles = {
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><html><body><video src="huge.mp4"></video></body></html>'),
      mime: 'text/html',
    },
  };
  const overBudgetCalls = [];
  const overBudgetCall = async (method, params) => {
    if (method === 'visualizePaneFile') {
      const entry = overBudgetFiles['site/index.html'];
      return {
        kind: 'html',
        mime: entry.mime,
        size: entry.bytes.length,
        mtimeMs: 1,
        rel: 'site/index.html',
        contentId: `live:${createHash('sha256').update(entry.bytes).digest('hex')}`,
      };
    }
    const [, , rel, offset, length] = params;
    overBudgetCalls.push(rel);
    if (rel === 'site/huge.mp4') {
      return {
        data: Buffer.from('MP4').toString('base64'),
        mime: 'video/mp4',
        offset,
        size: REMOTE_PREVIEW_MAX_BYTES + 1024,
        mtimeMs: 1,
      };
    }
    const entry = overBudgetFiles[rel];
    return {
      data: entry.bytes.subarray(offset, offset + length).toString('base64'),
      mime: entry.mime,
      offset,
      size: entry.bytes.length,
      mtimeMs: 1,
    };
  };
  const cache = createRemotePageCache(() => 'pairing-final');
  const firstOver = await readRemoteVisualizePane(overBudgetCall, 's1', 'tab-over', 0, undefined, cache);
  assert.equal(firstOver.resourceFailures?.length, 1);
  assert.equal(overBudgetCalls.length, 2);
  const secondOver = await readRemoteVisualizePane(overBudgetCall, 's1', 'tab-over', 0, undefined, cache);
  assert.equal(overBudgetCalls.length, 2, 'cached page with over-budget video is not rebuilt on remount');
  assert.deepEqual(secondOver.resourceFailures, firstOver.resourceFailures);

  // Case 2: missing stylesheet -> NOT kept in cache: the file may be written after the page.
  const missingHost = fakePaneHost(
    {
      'site/index.html': {
        bytes: Buffer.from('<!doctype html><html><head><link rel="stylesheet" href="missing.css"></head></html>'),
        mime: 'text/html',
      },
    },
    { 'site/missing.css': "ENOENT: no such file or directory 'site/missing.css'" },
    { contentId: true }
  );
  const firstMissing = await readRemoteVisualizePane(missingHost.call, 's1', 'tab-missing', 0, undefined, cache);
  assert.equal(firstMissing.resourceFailures?.length, 1);
  const callsAfterFirst = missingHost.rangeCalls.length;
  await readRemoteVisualizePane(missingHost.call, 's1', 'tab-missing', 0, undefined, cache);
  assert.ok(missingHost.rangeCalls.length > callsAfterFirst, 'page with a missing file is read again on remount');

  // Case 3: transient failure -> NOT kept in cache.
  const transientHost = fakePaneHost(
    {
      'site/index.html': {
        bytes: Buffer.from('<!doctype html><html><body><img src="flaky.png"></body></html>'),
        mime: 'text/html',
      },
    },
    { 'site/flaky.png': 'Relay disconnected mid-read' },
    { contentId: true }
  );
  await readRemoteVisualizePane(transientHost.call, 's1', 'tab-transient', 0, undefined, cache);
  const callsAfterTransient = transientHost.rangeCalls.length;
  await readRemoteVisualizePane(transientHost.call, 's1', 'tab-transient', 0, undefined, cache);
  assert.ok(
    transientHost.rangeCalls.length > callsAfterTransient,
    'page with transient resource failure must be rebuilt on remount'
  );

  // Case 4: final failure + inlined sibling -> NOT kept in cache (freshness depends on sibling).
  const mixedHost = fakePaneHost(
    {
      'site/index.html': {
        bytes: Buffer.from(
          '<!doctype html><html><head><link rel="stylesheet" href="ok.css"></head><body><img src="missing.png"></body></html>'
        ),
        mime: 'text/html',
      },
      'site/ok.css': { bytes: Buffer.from('body{color:red}'), mime: 'text/css' },
    },
    { 'site/missing.png': "ENOENT: no such file or directory 'site/missing.png'" },
    { contentId: true }
  );
  await readRemoteVisualizePane(mixedHost.call, 's1', 'tab-mixed', 0, undefined, cache);
  const callsAfterMixed = mixedHost.rangeCalls.length;
  await readRemoteVisualizePane(mixedHost.call, 's1', 'tab-mixed', 0, undefined, cache);
  assert.ok(mixedHost.rangeCalls.length > callsAfterMixed, 'page that inlined a sibling must not be kept in cache');
});

test('readRemoteFile restarts once when a file changes mid-read and rejects if it keeps changing instead of splicing', async () => {
  const chunkSize = 2 * 1024 * 1024;
  const v1 = Buffer.alloc(chunkSize + 1024, 0x11);
  const v2 = Buffer.alloc(chunkSize + 2048, 0x22);

  // Case 1: file changes between chunk 0 and chunk 1 once -> restarts cleanly and returns pure v2 bytes.
  let reads = 0;
  let version = 1;
  const restartCall = async (_method, params) => {
    const [, , , offset, length] = params;
    reads += 1;
    if (reads === 2) version = 2;
    const body = version === 1 ? v1 : v2;
    return {
      data: body.subarray(offset, offset + length).toString('base64'),
      mime: 'image/png',
      offset,
      size: body.length,
      mtimeMs: version === 1 ? 1000 : 2000,
    };
  };
  const clean = await readRemoteFile(restartCall, ['p', 'img.png', null], 16 * 1024 * 1024);
  const joined = Buffer.concat(clean.parts);
  assert.equal(joined.length, v2.length);
  assert.ok(joined.equals(v2), 'restarted read must contain pure v2 bytes, never spliced v1+v2');

  // Case 2: file keeps changing on every chunk -> fails with RemoteFileChangedError.
  let tickMtime = 1000;
  const flappingCall = async (_method, params) => {
    const [, , , offset, length] = params;
    tickMtime += 1000;
    return {
      data: v1.subarray(offset, offset + length).toString('base64'),
      mime: 'image/png',
      offset,
      size: v1.length,
      mtimeMs: tickMtime,
    };
  };
  await assert.rejects(readRemoteFile(flappingCall, ['p', 'img.png', null], 16 * 1024 * 1024), RemoteFileChangedError);
});

test('callers sharing one in-flight cached page load all receive its resourceFailures', async () => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="missing.css"></head><body><p>hi</p></body></html>'
      ),
      mime: 'text/html',
    },
  };
  let releaseFirst;
  let rangeStarted = false;
  const host = fakePaneHost(
    files,
    { 'site/missing.css': "ENOENT: no such file or directory 'site/missing.css'" },
    {
      contentId: true,
      onRange: async ({ rel }) => {
        if (rel === 'site/index.html' && !rangeStarted) {
          rangeStarted = true;
          await new Promise((resolve) => {
            releaseFirst = resolve;
          });
        }
      },
    }
  );
  const cache = createRemotePageCache(() => 'pairing-1');
  const first = readRemoteVisualizePane(host.call, 's1', 'tab-shared', 0, undefined, cache);
  while (!releaseFirst) await tick(0);
  const second = readRemoteVisualizePane(host.call, 's1', 'tab-shared', 0, undefined, cache);
  await tick(5);
  releaseFirst();

  const [a, b] = await Promise.all([first, second]);
  assert.equal(host.rangeCalls.filter((call) => call.rel === 'site/index.html').length, 1);
  assert.ok(
    (a.resourceFailures ?? []).some((item) => item.reference.includes('missing.css') && /ENOENT/i.test(item.reason))
  );
  assert.deepEqual(b.resourceFailures, a.resourceFailures);
});

test('VisualizePane reports undeliverable sibling resources and surfaces whole-page reload errors visibly', async () => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="missing.css"></head><body><img src="raw.tiff"></body></html>'
      ),
      mime: 'text/html',
    },
  };
  const host = fakePaneHost(files, {
    'site/missing.css': "ENOENT: no such file or directory 'site/missing.css'",
    'site/raw.tiff': 'This file type does not support an in-app preview.',
  });
  const source = await readRemoteVisualizePane(host.call, 's1', 'tab3', 0);

  assert.ok(
    (source.resourceFailures ?? []).some(
      (item) => item.reference.includes('missing.css') && /ENOENT/i.test(item.reason)
    ),
    `expected missing.css in source.resourceFailures, got: ${JSON.stringify(source.resourceFailures)}`
  );
  assert.ok(
    (source.resourceFailures ?? []).some(
      (item) => item.reference.includes('raw.tiff') && /does not support an in-app preview/i.test(item.reason)
    ),
    `expected raw.tiff in source.resourceFailures, got: ${JSON.stringify(source.resourceFailures)}`
  );

  let loadImpl = async () => source;
  window.mixdogDesktop = {
    visualizeCommand: async () => ({}),
    visualizePaneSource: (...args) => loadImpl(...args),
  };
  const tab = (revision) => ({
    id: 'tab3',
    label: 'index.html',
    revision,
    panes: [{ kind: 'html', label: 'index.html', target: 'site/index.html', url: '' }],
  });
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab(0)], active: 'tab3' } });
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
    );
    await act(async () => tick(20));

    const frame = document.querySelector('.visualize-pane-content iframe');
    assert.ok(frame, 'remote iframe mounted');
    const notice = document.querySelector('[role="status"]');
    assert.ok(notice, 'expected visible status notice for undeliverable resources');
    assert.match(notice.textContent ?? '', /missing\.css/);
    assert.match(notice.textContent ?? '', /ENOENT/i);
    assert.match(notice.textContent ?? '', /raw\.tiff/);
    assert.match(notice.textContent ?? '', /does not support an in-app preview/i);

    // Whole-page reload fails: keeps the shown iframe AND visibly displays the reload error.
    loadImpl = async () => {
      throw new Error('This file changed while it was being read.');
    };
    await act(async () =>
      applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab(1)], active: 'tab3' } })
    );
    await act(async () => tick(20));
    assert.equal(document.querySelector('.visualize-pane-content iframe'), frame);
    assert.equal(document.querySelector('.visualize-pane-content .visualize-empty'), null);
    assert.match(document.querySelector('[role="status"]')?.textContent ?? '', /changed while it was being read/i);
  } finally {
    await act(async () => root.unmount());
  }
});

test('localPageSource and openSandboxedPagePreview report undeliverable resources instead of dropping them', async () => {
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="missing.css"></head><body><img src="raw.tiff"></body></html>'
      ),
      mime: 'text/html',
    },
  };
  const host = fakePreviewHost(files, {
    'site/missing.css': "ENOENT: no such file or directory 'site/missing.css'",
    'site/raw.tiff': 'This file type does not support an in-app preview.',
  });
  const api = createRemotePreviewApi(host.call);
  const result = await api.localPageSource('/p', 'site/index.html');
  assert.equal(typeof result, 'object');
  assert.equal(result.resourceFailures?.length, 2);

  const close = openSandboxedPagePreview(result.html, 'site/index.html', result.resourceFailures);
  try {
    const dialog = document.querySelector('[role="dialog"]');
    const notice = dialog?.querySelector('[role="status"]');
    assert.ok(notice, 'expected visible resource failure notice inside sandboxed preview dialog');
    assert.match(notice.textContent ?? '', /missing\.css/);
    assert.match(notice.textContent ?? '', /ENOENT/i);
    assert.match(notice.textContent ?? '', /raw\.tiff/);
    assert.match(notice.textContent ?? '', /does not support an in-app preview/i);
  } finally {
    close();
  }
});
