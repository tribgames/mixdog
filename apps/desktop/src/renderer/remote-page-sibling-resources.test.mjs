import assert from 'node:assert/strict';
import test from 'node:test';
import { cpuMsEach } from './test-support/cpu-time.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.DOMParser = window.DOMParser;
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
URL.createObjectURL = () => 'blob:test/pane';
URL.revokeObjectURL = () => {};

const { buildPageSrcdoc } = await import('./remote-page-inliner.ts');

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
    if (!linear()) [small, large] = await cpuMsEach(texts.map((text) => () => read(text)));
    assert.ok(linear(), `${shape}: ${small.toFixed(1)} ms, then ${large.toFixed(1)} ms`);
  }
});
