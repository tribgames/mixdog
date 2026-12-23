import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { cpuMsOf } from './test-support/cpu-time.mjs';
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
const { createRemoteByteBudget, readRemoteFile, REMOTE_PREVIEW_CHUNK_BYTES, REMOTE_PREVIEW_MAX_BYTES } = await import(
  './remote-file-range.ts'
);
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
  assert.equal(cursor.querySelector('iframe').getAttribute('src'), 'data:,', 'cyclic iframe stops cleanly');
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
  assert.equal(report.getAttribute('src'), 'data:,');
  assert.equal(report.hasAttribute('srcdoc'), false);
  assert.equal(huge.getAttribute('src'), 'data:,');
  assert.equal(huge.hasAttribute('srcdoc'), false);
});

test('readRemoteFile with a shared RemoteByteBudget bounds concurrent reads together in FIFO order', async () => {
  const twoHalfMiB = Buffer.alloc(2 * 1024 * 1024 + 512 * 1024, 0x31);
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

  const close = openSandboxedPagePreview(result, 'site/index.html');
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

test('the full-window viewer names what of a long page failed after its start was shown', async () => {
  const open = async (rest) => {
    const close = openSandboxedPagePreview({ html: '<p>its start</p>', rest }, 'site/index.html');
    const frame = document.querySelector('[role="dialog"] iframe');
    for (const type of ['mixdog-preview-ready', 'mixdog-preview-started'])
      window.dispatchEvent(new window.MessageEvent('message', { data: { type }, source: frame.contentWindow }));
    await new Promise((resolve) => setTimeout(resolve));
    const notice = document.querySelector('[role="dialog"] [role="status"]')?.textContent ?? '';
    close();
    return notice;
  };
  const missing = await open(async (onFailure) => {
    onFailure({ reference: 'site/end.png', reason: 'ENOENT: no such file' });
    return '<p>its start</p><p>its end</p>';
  });
  assert.match(missing, /site\/end\.png.*ENOENT/);
  const cut = await open(async () => {
    throw new Error('This file changed while it was being read.');
  });
  assert.match(cut, /site\/index\.html.*changed while it was being read/);
});

/** Every way a page names a file of its own, and the same with an outside address, which stays. */
const FILE_FORMS = {
  'img src': (url) => `<img src="${url}">`,
  srcset: (url) => `<img srcset="${url} 1x, ${url} 2x">`,
  'picture source': (url) => `<picture><source srcset="${url}"><img></picture>`,
  'video and source': (url) => `<video src="${url}"></video><audio><source src="${url}"></audio>`,
  'track and input': (url) => `<video><track src="${url}"></video><input type="image" src="${url}">`,
  poster: (url) => `<video poster="${url}"></video>`,
  background: (url) => `<table background="${url}"></table>`,
  'CSS url()': (url) => `<style>p{background:url(${url})}b{background:url( '${url}' )}</style>`,
  'style attribute': (url) => `<p style="background:url(&quot;${url}&quot;)">x</p>`,
  '@import': (url) => `<style>@import "${url}" print;@import url(${url});</style>`,
  '@font-face': (url) => `<style>@font-face{font-family:x;src:url("${url}2") format("woff2"),url("${url}")}</style>`,
  'SVG use': (url) => `<svg><use href="${url}#a"></use><use xlink:href="${url}#a"></use></svg>`,
  'SVG image and mask': (url) => `<svg><image href="${url}"></image><g mask="url(${url}#a)"></g></svg>`,
  stylesheet: (url) => `<link rel="stylesheet" href="${url}">`,
  preload: (url) => `<link rel="preload" as="image" href="${url}" imagesrcset="${url} 2x">`,
  script: (url) => `<script src="${url}"></script><script defer src="${url}"></script>`,
  'module import': (url) => `<script type="module">import '${url}'; import('${url}');</script>`,
  iframe: (url) => `<iframe src="${url}"></iframe>`,
  'iframe srcdoc': (url) => `<iframe srcdoc="<p style='background:url(${url})'><img src='${url}'></p>"></iframe>`,
};

for (const [form, markup] of Object.entries(FILE_FORMS))
  test(`a missing file named by ${form} is refused in the built page, never left as an address of the app's server`, async () => {
    const page = `<!doctype html><html><head></head><body>${markup('./gone.x')}<a href="next.html">next</a></body></html>`;
    const inner = '<!doctype html><html><head></head><body><iframe src="page.html"></iframe></body></html>';
    const host = fakePreviewHost({
      'site/index.html': { bytes: Buffer.from(inner), mime: 'text/html' },
      'site/page.html': { bytes: Buffer.from(page), mime: 'text/html' },
    });
    for (const path of ['site/page.html', 'site/index.html']) {
      const html = await buildPageSrcdoc(host.call, 'p', path, null);
      assert.doesNotMatch(html, /gone/);
      assert.match(html, /data:,/);
      assert.match(html, /href=(?:"|&quot;)next\.html/, 'a link stays as it is');
    }
    const outside = markup('https://cdn.test/a.x');
    const kept = await buildPageSrcdoc(
      fakePreviewHost({ 'o.html': { bytes: Buffer.from(`<!doctype html>${outside}`), mime: 'text/html' } }).call,
      'p',
      'o.html',
      null
    );
    const asParsed = new DOMParser().parseFromString(`<!doctype html>${outside}`, 'text/html');
    assert.equal(kept, `<!doctype html>${asParsed.documentElement.outerHTML}`, 'an outside address stays as it is');
  });

test('a file of a stylesheet, module map or import that is there is refused where that names one that is not', async () => {
  const host = fakePreviewHost({
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><link rel="stylesheet" href="css/a.css"><script type="importmap">{"imports":{"lib":"./gone.js"}}</script><script type="module" src="app.js"></script><img src="ok.png" srcset="ok.png 1x, gone.png 2x">'
      ),
      mime: 'text/html',
    },
    'site/css/a.css': { bytes: Buffer.from('@import "gone.css";p{background:url(../gone.png)}'), mime: 'text/css' },
    'site/app.js': { bytes: Buffer.from('import "lib"; import "./gone.js";'), mime: 'text/javascript' },
    'site/ok.png': { bytes: Buffer.from('OK'), mime: 'image/png' },
  });
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null);
  assert.doesNotMatch(html, /gone/);
  assert.match(html, /data:image\/png;base64,T0s= 1x, data:, 2x/);
});

test('a page whose frame has the fetch bridge leaves its own pictures and sounds to it, without an address of their own', async () => {
  const host = fakePaneHost({
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><img src="gone.png"><video src="gone.mp4"></video><img srcset="gone.png 1x">'),
      mime: 'text/html',
    },
  });
  const { srcdoc } = await readRemoteVisualizePane(host.call, 's1', 'tab-bridged', 0);
  const [image, video, set] = new DOMParser().parseFromString(srcdoc, 'text/html').querySelectorAll('img, video');
  assert.deepEqual(
    [image, video].map((element) => [element.getAttribute('src'), element.getAttribute('data-mixdog-late')]),
    [
      [null, 'gone.png'],
      [null, 'gone.mp4'],
    ]
  );
  assert.equal(set.getAttribute('srcset'), 'data:, 1x');
});

test('CSS names a file only outside its strings, comments and data: addresses, which stay as written', async () => {
  const asWritten = [
    `.a{background:url("data:image/svg+xml,<svg><path fill='url(#g)' filter='url(%23g)'/></svg>")}`,
    `.b{background:url( 'data:image/svg+xml,<svg><path fill="url(#g)" filter="url(%23g)"/></svg>' )}`,
    String.raw`.c{background:url("data:image/svg+xml,<svg fill=\"url(#g)\" filter=\"url(%23g)\"/>")}`,
    `.d{background:url(data:image/svg+xml,%3Csvg%20fill=%22url(#g)%22%20filter=%22url(%23g)%22/%3E)}`,
    `.e{background:url(data:image/svg+xml,<svg fill='url(#g)' filter='url(%23g)'/>)}`,
    `.f::before{content:"url(there.png)"}.f::after{content:'@import "there.css"; it\\'s url(there.png)'}`,
    `/* it's url(there.png), url(gone.png) and @import "there.css"; */`,
    `@font-face{font-family:x;src:url("data:font/woff2;base64,AAAA") format("woff2"),url(#x)}`,
  ];
  const png = (body) => ({ bytes: Buffer.from(body), mime: 'image/png' });
  const css = (existing, missing) => [...asWritten, `.x{background:${existing}}.y{background:${missing}}`].join('\n');
  const files = { '#g': png('G'), 'there.png': png('T'), 'there.css': { bytes: Buffer.from('i{}'), mime: 'text/css' } };
  const build = async (page, extra = {}) => {
    const failures = [];
    const all = { 'index.html': { bytes: Buffer.from(page), mime: 'text/html' }, ...files, ...extra };
    const host = fakePreviewHost(all);
    const html = await buildPageSrcdoc(host.call, 'p', 'index.html', null, {
      onFailure: ({ reference }) => failures.push(reference),
    });
    assert.deepEqual(failures, ['gone.png']);
    assert.deepEqual(
      host.rangeCalls.map(({ rel }) => rel).filter((rel) => rel === '#g' || rel === 'there.css'),
      []
    );
    return new DOMParser().parseFromString(html, 'text/html');
  };
  const sheet = css('url(there.png)', `url("gone.png")`);
  const built = css('url("data:image/png;base64,VA==")', 'url("data:,")');
  assert.equal((await build(`<style>${sheet}</style>`)).querySelector('style').textContent, built);
  const linked = await build('<link rel="stylesheet" href="a.css">', {
    'a.css': { bytes: Buffer.from(sheet), mime: 'text/css' },
  });
  assert.equal(linked.querySelector('style').textContent, built);
  const style = (existing, missing) =>
    `mask:url("data:image/svg+xml,<svg fill='url(%23g)'/>");background:${existing},${missing}`;
  const attribute = await build(
    `<p style="${style('url(there.png)', 'url(gone.png)').replaceAll('"', '&quot;')}">x</p>`
  );
  assert.equal(
    attribute.querySelector('p').getAttribute('style'),
    style('url("data:image/png;base64,VA==")', 'url("data:,")')
  );
});

test('an address with CSS escapes names its file like any other: inlined when there, refused when not', async () => {
  const png = (body) => ({ bytes: Buffer.from(body), mime: 'image/png' });
  const css = String.raw`@import "s\.css"; .a{background:url(a\ b.png)}.b{background:url( /favicon.ico?\(1\) )}
    .c{background:url("say \"hi\".png")}.d{background:url(\61\000020b.png)}.e{background:url(gone\ \31.png)}
    @import url(gone\.css);.f{background:url(https\:\/\/cdn.test/a\ b.png)}`;
  const host = fakePreviewHost({
    'site/index.html': { bytes: Buffer.from(`<!doctype html><style>${css}</style>`), mime: 'text/html' },
    'site/a b.png': png('AB'),
    'favicon.ico': png('ICO'),
    'site/say "hi".png': png('HI'),
    'site/s.css': { bytes: Buffer.from('i{order:1}'), mime: 'text/css' },
  });
  const failures = [];
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: ({ reference }) => failures.push(reference),
  });
  assert.deepEqual(failures.sort(), ['site/gone 1.png', 'site/gone.css']);
  const text = new DOMParser().parseFromString(html, 'text/html').querySelector('style').textContent;
  const inlined = (body) => `{background:url("data:image/png;base64,${Buffer.from(body).toString('base64')}")}`;
  assert.equal(
    text.replace(/\n\s*/g, ''),
    `i{order:1} .a${inlined('AB')}.b${inlined('ICO')}.c${inlined('HI')}.d${inlined('AB')}.e{background:url("data:,")}` +
      String.raw`@import url("data:,");.f{background:url(https\:\/\/cdn.test/a\ b.png)}`
  );
});

test('a font whose WOFF2 file is there carries none of the older formats after it, read as whole sources', async () => {
  const css = String.raw`@font-face{src:url("old.eot?#iefix") format("embedded-opentype"),url( f\.woff2 ) format('woff2') , url("f(1).woff") format("woff"),url(f.ttf)}
@font-face{src:url(gone.woff2),url(f.ttf)}
/* url(f.woff2),url(f.ttf) */p{background:url(p.png),url(p.png)}`;
  const file = (body, mime) => ({ bytes: Buffer.from(body), mime });
  const host = fakePreviewHost({
    'index.html': file(`<!doctype html><style>${css}</style>`, 'text/html'),
    'old.eot': file('E', 'font/eot'),
    'f.woff2': file('2', 'font/woff2'),
    'f.ttf': file('T', 'font/ttf'),
    'p.png': file('P', 'image/png'),
  });
  const html = await buildPageSrcdoc(host.call, 'p', 'index.html', null);
  assert.equal(
    new DOMParser().parseFromString(html, 'text/html').querySelector('style').textContent,
    `@font-face{src:url("data:font/eot;base64,RQ==") format("embedded-opentype"),url("data:font/woff2;base64,Mg==") format('woff2')}
@font-face{src:url("data:,"),url("data:font/ttf;base64,VA==")}
/* url(f.woff2),url(f.ttf) */p{background:url("data:image/png;base64,UA=="),url("data:image/png;base64,UA==")}`
  );
});

test('CSS left open anywhere is read in time that grows with its length', async () => {
  const { fileReferences } = await import('./remote-page-references.ts');
  const shapes = {
    'url(': (size) => 'a{b:url(x\n'.repeat(size / 10),
    'font sources': (size) => 'src:url(x.woff2,url(\n'.repeat(size / 21),
    'url( and spaces': (size) => `url(${' '.repeat(size)}`,
    'escaped quotes': (size) => `"${'\\"'.repeat(size / 2)}`,
    'hex escapes': (size) => `url(${'\\000041'.repeat(size / 7)}")`,
    comment: (size) => '/* url('.repeat(size / 7),
  };
  const read = async (css) => {
    fileReferences(css, 'a.css', 'text/css');
    const host = fakePreviewHost({
      'index.html': { bytes: Buffer.from('<link rel="stylesheet" href="a.css">'), mime: 'text/html' },
      'a.css': { bytes: Buffer.from(css), mime: 'text/css' },
    });
    await buildPageSrcdoc(host.call, 'p', 'index.html', null);
  };
  const work = async (css) => {
    let best = Number.POSITIVE_INFINITY;
    for (let run = 0; run < 3; run += 1) {
      const start = performance.now();
      await read(css);
      best = Math.min(best, performance.now() - start);
    }
    return best;
  };
  for (const [shape, css] of Object.entries(shapes)) {
    const texts = [css(40_000), css(320_000)];
    let [small, large] = [await work(texts[0]), await work(texts[1])];
    // Eight times the text: eight times the work, not sixty-four.
    const linear = () => large < 24 * Math.max(small, 5);
    // A busy machine stretches the long read's elapsed time: the CPU time decides then.
    if (!linear()) [small, large] = [await cpuMsOf(() => read(texts[0])), await cpuMsOf(() => read(texts[1]))];
    assert.ok(linear(), `${shape}: ${small.toFixed(1)} ms, then ${large.toFixed(1)} ms`);
  }
});
