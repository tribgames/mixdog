import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window'],
  actEnvironment: false,
});
globalThis.DOMParser = window.DOMParser;

const { readRemoteVisualizePane } = await import('./remote-file-preview.ts');
const { buildPageSrcdoc } = await import('./remote-page-inliner.ts');
const { REMOTE_PREVIEW_MAX_BYTES } = await import('./remote-file-range.ts');

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

function fakePaneHost(files, errors = {}, options = {}) {
  const rangeCalls = [];
  const call = async (method, params) => {
    if (method === 'visualizePaneFile') {
      const rel = options.rel ?? 'site/index.html';
      const entry = files[rel];
      return {
        kind: 'html',
        mime: entry.mime,
        size: entry.bytes.length,
        mtimeMs: entry.mtimeMs ?? 1,
        rel,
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

// Chromium 138+ (including Android WebView) escapes `<` and `>` inside attribute
// values; jsdom does not. Serialize independently of jsdom's attribute escaping.
const RAW_TEXT_TAGS = new Set(['STYLE', 'SCRIPT', 'XMP', 'IFRAME', 'NOEMBED', 'NOFRAMES', 'PLAINTEXT']);
const VOID_TAGS = new Set([
  'AREA',
  'BASE',
  'BR',
  'COL',
  'EMBED',
  'HR',
  'IMG',
  'INPUT',
  'LINK',
  'META',
  'PARAM',
  'SOURCE',
  'TRACK',
  'WBR',
]);

function escapeChromiumAttr(value) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/\u00a0/g, '&nbsp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

function escapeChromiumText(value) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/\u00a0/g, '&nbsp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

function serializeChromiumNode(node) {
  if (node.nodeType === 3) {
    const parentTag = node.parentNode?.tagName?.toUpperCase() ?? '';
    return RAW_TEXT_TAGS.has(parentTag) ? node.nodeValue : escapeChromiumText(node.nodeValue);
  }
  if (node.nodeType === 8) return `<!--${node.nodeValue}-->`;
  if (node.nodeType !== 1) return '';
  const tag = node.tagName.toLowerCase();
  let out = `<${tag}`;
  for (const attr of Array.from(node.attributes)) {
    let value = attr.value;
    if (tag === 'iframe' && attr.name === 'srcdoc') {
      value = serializeChromiumDoc(new DOMParser().parseFromString(value, 'text/html'));
    }
    out += ` ${attr.name}="${escapeChromiumAttr(value)}"`;
  }
  out += '>';
  if (VOID_TAGS.has(node.tagName.toUpperCase())) return out;
  for (const child of Array.from(node.childNodes)) out += serializeChromiumNode(child);
  return `${out}</${tag}>`;
}

function serializeChromiumDoc(doc) {
  return `<!doctype html>${serializeChromiumNode(doc.documentElement)}`;
}

test('a remote visualize page embeds images above 2 MiB each and more than 64 sibling images directly', async () => {
  const over2MiB = Buffer.alloc(2 * 1024 * 1024 + 512 * 1024, 0x42);
  const small = Buffer.from('small-png');
  const files = {
    'site/shot-small.png': { bytes: small, mime: 'image/png' },
    'site/shot-big-1.png': { bytes: over2MiB, mime: 'image/png' },
    'site/shot-big-2.png': { bytes: over2MiB, mime: 'image/png' },
    'site/shot-big-3.png': { bytes: over2MiB, mime: 'image/png' },
  };
  const tags = [
    '<img id="s" src="shot-small.png">',
    '<img id="b1" src="shot-big-1.png">',
    '<img id="b2" src="shot-big-2.png">',
    '<img id="b3" src="shot-big-3.png">',
  ];
  for (let i = 0; i < 70; i += 1) {
    files[`site/tile-${i}.png`] = { bytes: Buffer.from(`tile-${i}`), mime: 'image/png' };
    tags.push(`<img class="tile" src="tile-${i}.png">`);
  }
  files['site/index.html'] = {
    bytes: Buffer.from(`<!doctype html><html><head></head><body>${tags.join('')}</body></html>`),
    mime: 'text/html',
  };

  const host = fakePaneHost(files);
  const source = await readRemoteVisualizePane(host.call, 's1', 'tab1', 0);

  assert.deepEqual(source.resourceFailures ?? [], []);
  const doc = new DOMParser().parseFromString(source.srcdoc, 'text/html');
  const loadedImages = [...doc.querySelectorAll('img')];
  assert.equal(loadedImages.length, 74);
  for (const img of loadedImages) {
    const src = img.getAttribute('src') ?? '';
    assert.ok(src.startsWith('data:image/png;base64,'), `expected inlined data: src, got: ${src}`);
    assert.equal(img.hasAttribute('data-mixdog-src'), false);
  }
  for (const id of ['b1', 'b2', 'b3']) {
    const src = doc.getElementById(id).getAttribute('src');
    const decoded = Buffer.from(src.replace(/^data:image\/png;base64,/, ''), 'base64');
    assert.equal(decoded.length, over2MiB.length);
  }
});

test('a file a page refers to many times shows at every reference, and distinct files past the bound are reported', async () => {
  const twelveMiB = Buffer.alloc(12 * 1024 * 1024, 0x33);
  const files = {
    'site/logo.png': { bytes: Buffer.from('LOGO'), mime: 'image/png' },
    ...Object.fromEntries(
      Array.from({ length: 6 }, (_, i) => [`site/big-${i}.png`, { bytes: twelveMiB, mime: 'image/png' }])
    ),
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head></head><body>' +
          Array.from({ length: 40 }, () => '<img class="logo" src="logo.png">').join('') +
          Array.from({ length: 6 }, (_, i) => `<img class="big" src="big-${i}.png">`).join('') +
          '<svg><image href="logo.png"></image></svg>' +
          '<style>@import "theme dark.css";</style>' +
          '</body></html>'
      ),
      mime: 'text/html',
    },
    'site/theme dark.css': { bytes: Buffer.from('.dark{color:#000}'), mime: 'text/css' },
  };
  const host = fakePreviewHost(files);
  const failures = [];
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => failures.push(failure),
  });
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const logo = `data:image/png;base64,${Buffer.from('LOGO').toString('base64')}`;
  assert.equal([...doc.querySelectorAll('img.logo')].filter((img) => img.getAttribute('src') === logo).length, 40);
  assert.equal(doc.querySelector('svg image').getAttribute('href'), logo);
  assert.match(doc.querySelector('style').textContent, /\.dark\{color:#000\}/);
  assert.equal(host.rangeCalls.filter((call) => call.rel === 'site/logo.png').length, 1, 'read once');
  // Each 12 MiB image is 16 MiB in base64: three fit inside the 64 MiB built document,
  // and the rest exceed the bound and are reported.
  assert.ok(Buffer.byteLength(html, 'utf8') <= REMOTE_PREVIEW_MAX_BYTES);
  const big = [...doc.querySelectorAll('img.big')].map((img) => img.getAttribute('src'));
  assert.equal(big.filter((src) => src.startsWith('data:image/png;base64,')).length, 3);
  assert.deepEqual(
    failures.map((item) => item.reference),
    ['site/big-3.png', 'site/big-4.png', 'site/big-5.png']
  );
  assert.match(failures[0].reason, /64 MiB/);
});

test('built srcdoc stays within 64 MiB when a large asset is repeated or expands past 64 MiB in base64', async () => {
  const fifteenMiB = Buffer.alloc(15 * 1024 * 1024, 0x55);
  const repeatedFiles = {
    'site/repeat.png': { bytes: fifteenMiB, mime: 'image/png' },
    'site/index.html': {
      bytes: Buffer.from(
        `<!doctype html><html><head></head><body>${Array.from({ length: 5 }, () => '<img src="repeat.png">').join('')}</body></html>`
      ),
      mime: 'text/html',
    },
  };
  const repeatHost = fakePreviewHost(repeatedFiles);
  const repeatFailures = [];
  const repeatHtml = await buildPageSrcdoc(repeatHost.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => repeatFailures.push(failure),
  });
  assert.ok(
    Buffer.byteLength(repeatHtml, 'utf8') <= REMOTE_PREVIEW_MAX_BYTES,
    `expected built srcdoc <= 64 MiB, got ${Buffer.byteLength(repeatHtml, 'utf8')}`
  );
  assert.equal((repeatHtml.match(/<img src="data:image\/png;base64,/g) ?? []).length, 3);
  assert.equal((repeatHtml.match(/<img src="repeat\.png">/g) ?? []).length, 2);
  assert.equal(
    repeatHost.rangeCalls.filter((call) => call.rel === 'site/repeat.png' && call.offset === 0).length,
    1,
    'repeated file is fetched once'
  );
  assert.deepEqual(
    repeatFailures.map((item) => item.reference),
    ['site/repeat.png']
  );
  assert.match(repeatFailures[0].reason, /64 MiB/);

  const fiftyMiB = Buffer.alloc(50 * 1024 * 1024, 0x66);
  const expandHost = fakePreviewHost({
    'site/expand.png': { bytes: fiftyMiB, mime: 'image/png' },
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><html><head></head><body><img src="expand.png"></body></html>'),
      mime: 'text/html',
    },
  });
  const expandFailures = [];
  const expandHtml = await buildPageSrcdoc(expandHost.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => expandFailures.push(failure),
  });
  assert.ok(Buffer.byteLength(expandHtml, 'utf8') <= REMOTE_PREVIEW_MAX_BYTES);
  assert.equal(
    new DOMParser().parseFromString(expandHtml, 'text/html').querySelector('img').getAttribute('src'),
    'expand.png'
  );
  assert.equal(
    expandHost.rangeCalls.filter((call) => call.rel === 'site/expand.png').length,
    1,
    'oversized base64 asset is rejected on the first range'
  );
  assert.deepEqual(
    expandFailures.map((item) => item.reference),
    ['site/expand.png']
  );
  assert.match(expandFailures[0].reason, /64 MiB/);
});

test('nested frame srcdoc respects the 64 MiB bound under Chromium 138+ angle-bracket escaping', async () => {
  // Depth 1: a 20 MiB script of `<` becomes 80 MiB (`&lt;` * 20 MiB) inside srcdoc
  // under Chromium 138+, even though jsdom leaves `<` unescaped (~20 MiB).
  const twentyMiBAngles = Buffer.from(`/* ${'<'.repeat(20 * 1024 * 1024)} */`);
  const d1Host = fakePreviewHost({
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><html><head></head><body><iframe src="inner.html"></iframe></body></html>'),
      mime: 'text/html',
    },
    'site/inner.html': {
      bytes: Buffer.from('<!doctype html><html><head></head><body><script src="angles.js"></script></body></html>'),
      mime: 'text/html',
    },
    'site/angles.js': { bytes: twentyMiBAngles, mime: 'text/javascript' },
  });
  const d1Failures = [];
  const d1Html = await buildPageSrcdoc(d1Host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => d1Failures.push(failure),
  });
  const d1Doc = new DOMParser().parseFromString(d1Html, 'text/html');
  const d1ChromiumBytes = Buffer.byteLength(serializeChromiumDoc(d1Doc), 'utf8');
  assert.ok(
    d1ChromiumBytes <= REMOTE_PREVIEW_MAX_BYTES,
    `expected Chromium-serialized srcdoc <= 64 MiB, got ${d1ChromiumBytes}`
  );
  assert.deepEqual(
    d1Failures.map((item) => item.reference),
    ['site/angles.js']
  );
  assert.match(d1Failures[0].reason, /64 MiB/);

  // Depth 2: each `<` costs 8 bytes (`&amp;lt;`), so a 9 MiB script (~72 MiB) is rejected
  // while a 5 MiB script (~40 MiB) fits within the 64 MiB Chromium-serialized bound.
  const nineMiBAngles = Buffer.from(`/* ${'>'.repeat(9 * 1024 * 1024)} */`);
  const fiveMiBAngles = Buffer.from(`/* ${'<'.repeat(5 * 1024 * 1024)} */`);
  const d2Host = fakePreviewHost({
    'site/index.html': {
      bytes: Buffer.from('<!doctype html><html><head></head><body><iframe src="mid.html"></iframe></body></html>'),
      mime: 'text/html',
    },
    'site/mid.html': {
      bytes: Buffer.from('<!doctype html><html><head></head><body><iframe src="leaf.html"></iframe></body></html>'),
      mime: 'text/html',
    },
    'site/leaf.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head></head><body><script src="fits.js"></script><script src="too-big.js"></script></body></html>'
      ),
      mime: 'text/html',
    },
    'site/fits.js': { bytes: fiveMiBAngles, mime: 'text/javascript' },
    'site/too-big.js': { bytes: nineMiBAngles, mime: 'text/javascript' },
  });
  const d2Failures = [];
  const d2Html = await buildPageSrcdoc(d2Host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => d2Failures.push(failure),
  });
  const d2Doc = new DOMParser().parseFromString(d2Html, 'text/html');
  const d2ChromiumBytes = Buffer.byteLength(serializeChromiumDoc(d2Doc), 'utf8');
  assert.ok(
    d2ChromiumBytes <= REMOTE_PREVIEW_MAX_BYTES,
    `expected depth-2 Chromium-serialized srcdoc <= 64 MiB, got ${d2ChromiumBytes}`
  );
  const midDoc = new DOMParser().parseFromString(d2Doc.querySelector('iframe').getAttribute('srcdoc'), 'text/html');
  const leafDoc = new DOMParser().parseFromString(midDoc.querySelector('iframe').getAttribute('srcdoc'), 'text/html');
  const [fitsScript, bigScript] = leafDoc.querySelectorAll('script');
  assert.equal(fitsScript.hasAttribute('src'), false, '5 MiB script at depth 2 (~40 MiB escaped) fits');
  assert.equal(bigScript.getAttribute('src'), 'too-big.js', '9 MiB script at depth 2 (~72 MiB escaped) is refused');
  assert.deepEqual(
    d2Failures.map((item) => item.reference),
    ['site/too-big.js']
  );
});

test('CSS and scripts take the byte budget before media, including CSS url() images and nested frames', async () => {
  const fortyFiveMiB = Buffer.alloc(45 * 1024 * 1024, 0x77);
  const fiveMiBCss = Buffer.from(`/* ${'c'.repeat(5 * 1024 * 1024)} */ .theme{color:teal}`);
  const oneMiBJs = Buffer.from(`/* ${'j'.repeat(1 * 1024 * 1024)} */ window.__appReady = true;`);
  const files = {
    'site/index.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head>' +
          '<link rel="stylesheet" href="bg.css">' +
          '</head><body>' +
          '<video id="hero" src="movie.mp4"></video>' +
          '<link rel="stylesheet" href="theme.css">' +
          '<script src="app.js"></script>' +
          '<iframe src="panel.html"></iframe>' +
          '</body></html>'
      ),
      mime: 'text/html',
    },
    'site/bg.css': { bytes: Buffer.from('.bg{background:url("huge-bg.png")}'), mime: 'text/css' },
    'site/huge-bg.png': { bytes: fortyFiveMiB, mime: 'image/png' },
    'site/movie.mp4': { bytes: fortyFiveMiB, mime: 'video/mp4' },
    'site/theme.css': { bytes: fiveMiBCss, mime: 'text/css' },
    'site/app.js': { bytes: oneMiBJs, mime: 'text/javascript' },
    'site/panel.html': {
      bytes: Buffer.from(
        '<!doctype html><html><head><link rel="stylesheet" href="panel.css"></head><body><script src="panel.js"></script></body></html>'
      ),
      mime: 'text/html',
    },
    'site/panel.css': { bytes: Buffer.from('.panel{display:grid}'), mime: 'text/css' },
    'site/panel.js': { bytes: Buffer.from('window.__panelReady = true;'), mime: 'text/javascript' },
  };
  const host = fakePreviewHost(files);
  const failures = [];
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => failures.push(failure),
  });
  assert.ok(Buffer.byteLength(html, 'utf8') <= REMOTE_PREVIEW_MAX_BYTES);
  const doc = new DOMParser().parseFromString(html, 'text/html');
  assert.equal(doc.querySelectorAll('link[rel="stylesheet"]').length, 0);
  const styles = [...doc.querySelectorAll('style')].map((s) => s.textContent);
  assert.ok(
    styles.some((css) => css.includes('.theme{color:teal}')),
    'theme.css must not be starved by media'
  );
  assert.match(doc.querySelector('script').textContent, /window\.__appReady = true;/);
  const innerDoc = new DOMParser().parseFromString(doc.querySelector('iframe').getAttribute('srcdoc'), 'text/html');
  assert.match(innerDoc.querySelector('style').textContent, /\.panel\{display:grid\}/);
  assert.match(innerDoc.querySelector('script').textContent, /window\.__panelReady = true;/);
  assert.equal(doc.getElementById('hero').getAttribute('src'), 'movie.mp4');
  assert.deepEqual(
    failures.map((item) => item.reference),
    ['site/huge-bg.png', 'site/movie.mp4']
  );
  assert.ok(failures.every((item) => /64 MiB/.test(item.reason)));
});

test('standalone buildPageSrcdoc opens main HTML above 4 MiB without the removed 4 MiB load cap', async () => {
  const padding = `<!-- ${'x'.repeat(4 * 1024 * 1024 + 1024)} -->`;
  const files = {
    'site/pic.png': { bytes: Buffer.from('OK'), mime: 'image/png' },
    'site/index.html': {
      bytes: Buffer.from(`<!doctype html><html><head></head><body>${padding}<img src="pic.png"></body></html>`),
      mime: 'text/html',
    },
  };
  const host = fakePreviewHost(files);
  const failures = [];
  const html = await buildPageSrcdoc(host.call, 'p', 'site/index.html', null, {
    onFailure: (failure) => failures.push(failure),
  });
  assert.deepEqual(failures, []);
  const doc = new DOMParser().parseFromString(html, 'text/html');
  assert.equal(
    doc.querySelector('img').getAttribute('src'),
    `data:image/png;base64,${Buffer.from('OK').toString('base64')}`
  );
});

test('concurrent page fetches share one 64 MiB in-flight byte budget instead of allocating per request', async () => {
  const fortyMiB = Buffer.alloc(40 * 1024 * 1024, 0x2a);
  const files = {
    'site/index.html': { bytes: Buffer.from('<!doctype html><html><body></body></html>'), mime: 'text/html' },
    'site/a.bin': { bytes: fortyMiB, mime: 'application/octet-stream' },
    'site/b.bin': { bytes: fortyMiB, mime: 'application/octet-stream' },
  };
  let releaseFirstChunk1;
  let bChunk1Started = false;
  const host = fakePaneHost(
    files,
    {},
    {
      onRange: async ({ rel, offset }) => {
        if (rel === 'site/a.bin' && offset > 0 && !releaseFirstChunk1) {
          await new Promise((resolve) => {
            releaseFirstChunk1 = resolve;
          });
        }
        if (rel === 'site/b.bin' && offset > 0) bChunk1Started = true;
      },
    }
  );

  const source = await readRemoteVisualizePane(host.call, 's1', 'tab-budget', 0);
  const fetchA = source.fetch('a.bin');
  while (!releaseFirstChunk1) await tick(0);
  const fetchB = source.fetch('b.bin');
  await tick(10);
  assert.equal(
    bChunk1Started,
    false,
    'second 40 MiB fetch must wait for the first to finish so in-flight bytes stay within 64 MiB'
  );

  releaseFirstChunk1();
  const [resA, resB] = await Promise.all([fetchA, fetchB]);
  assert.equal(resA.bytes.byteLength, fortyMiB.length);
  assert.equal(resB.bytes.byteLength, fortyMiB.length);
  assert.equal(bChunk1Started, true);
});
