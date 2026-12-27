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

const { buildPageSrcdoc } = await import('./remote-page-inliner.ts');
const { REMOTE_PREVIEW_MAX_BYTES } = await import('./remote-file-range.ts');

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
  assert.equal((repeatHtml.match(/<img src="data:,">/g) ?? []).length, 2);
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
    'data:,'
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
