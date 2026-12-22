import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>', jsdom: { url: 'https://relay.test/' } });
globalThis.DOMParser = window.DOMParser;

const { createRemotePageCache, createRemotePreviewApi, readRemoteVisualizePane } = await import(
  './remote-file-preview.ts'
);
const { REMOTE_CONNECTION_READY_EVENT, remoteConnectionInterruptedError, setRemoteConnectionState } = await import(
  './remote-connection-state.ts'
);
const { REMOTE_PREVIEW_MAX_BYTES } = await import('./remote-file-range.ts');
const { PAGE_START_CHARS } = await import('./sandboxed-page-preview.ts');

const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const b64 = (text) => Buffer.from(text).toString('base64');
const text = (body, mime) => ({ bytes: Buffer.from(body), mime });
const picture = (seed, width = 800, height = 600) => ({
  bytes: Buffer.alloc(40_000, seed),
  mime: 'image/png',
  width,
  height,
});

/** Where the start of a page's text ends (visualize_pane.rs `start_of`). */
const startOf = (bytes, first, answerBytes) => {
  const body = Math.max(0, bytes.toString('latin1').search(/<body[\s>]/i));
  const end = Math.min(body + first, answerBytes);
  return bytes.length <= Math.min(end + first, answerBytes) ? bytes.length : end;
};

/** A PC that answers as mixdog-workspace visualize_pane.rs does, at most `answerBytes` of a page's text at once; `old`: one
 *  that knows neither the page nor `paneAssets`. */
function paneHost(files, { shown = { rel: 'site/index.html' }, old = false, answerBytes = 8 * 1024 * 1024 } = {}) {
  const calls = [];
  let round = 0;
  let sent = 0;
  const version = (file) => `v:${sha(file.bytes)}`;
  const answer = (method, params) => {
    if (method === 'visualizePaneFile') {
      const { rel } = shown;
      const { bytes, mime } = files[rel];
      const meta = { kind: 'html', mime, size: bytes.length, mtimeMs: 1, rel, contentId: `live:${sha(bytes)}` };
      const { page, known, first, ranges } = params[3];
      if (old || !page) return meta;
      Object.assign(meta, { version: version(files[rel]), assets: true });
      if (ranges) {
        const data = Buffer.concat(ranges.map(([offset, length]) => bytes.subarray(offset, offset + length)));
        sent += data.length;
        return { ...meta, contentId: undefined, data: new Uint8Array(data) };
      }
      if (known === meta.contentId) return meta;
      const token = `mxp${sha(bytes).slice(0, 24)}n`;
      const parts = [];
      // Offsets are bytes.
      const outline = bytes.toString('latin1').replace(/;base64,([A-Za-z0-9+/]{16384,}=*)/g, (_, body, offset) => {
        parts.push({
          offset: offset + 8,
          length: body.length,
          id: sha(body),
          ...(body.startsWith('Af') ? {} : { width: 20, height: 10 }),
        });
        return `;base64,${token}${parts.length - 1}z`;
      });
      const whole = Buffer.from(outline, 'latin1');

      let end = first === undefined ? whole.length : startOf(whole, first, answerBytes);
      if (end > answerBytes) return meta;
      // No answer ends within a token, and `next` is where the file goes on after it.
      let next = end;
      parts.forEach((part, index) => {
        const mark = `${token}${index}z`;
        const at = outline.indexOf(mark);
        if (at > end) return;
        end = Math.max(end, at + mark.length);
        next = part.offset + part.length + end - at - mark.length;
      });
      sent += end;
      const data = new Uint8Array(whole.subarray(0, end));
      return { ...meta, page: { token, parts, ...(next < bytes.length ? { next } : {}) }, data };
    }
    if (method === 'visualizePaneAssets' && !old) {
      const data = [];
      let at = 0;
      const assets = params[3].map((ask) => {
        const file = files[ask.rel];
        if (!file) return { error: `ENOENT: no such file or directory '${ask.rel}'` };
        const { bytes, mime, width, height } = file;
        const entry = {
          mime,
          size: bytes.length,
          mtimeMs: 1,
          version: version(file),
          ...(width ? { width, height } : {}),
        };
        if (bytes.length > ask.most || ask.known === entry.version || at + bytes.length > params[4]) return entry;
        data.push(bytes);
        at += bytes.length;
        return { ...entry, at: at - bytes.length };
      });
      sent += at;
      return { assets, data: new Uint8Array(Buffer.concat(data)) };
    }
    if (method === 'visualizePaneRange') {
      const [, , path, offset, length] = params;
      const file = files[path];
      if (!file) throw new Error(`ENOENT: no such file or directory '${path}'`);
      const data = new Uint8Array(file.bytes.subarray(offset, offset + length));
      sent += data.length;
      return { data, mime: file.mime, offset, size: file.bytes.length, mtimeMs: 1, version: version(file) };
    }
    throw new Error('visualize command action is invalid.');
  };
  // Calls made in one turn are one round trip: all are answered together, a macrotask later.
  let due = null;
  const call = async (method, params) => {
    due ??= new Promise((resolve) =>
      setTimeout(() => {
        round += 1;
        due = null;
        resolve();
      }, 1)
    );
    calls.push({ method, path: params[2], params, round: round + 1 });
    await due;
    return answer(method, params);
  };
  const during = async (work) => {
    const before = { calls: calls.length, round, sent };
    const value = await work();
    return { value, calls: calls.slice(before.calls), rounds: round - before.round, sent: sent - before.sent };
  };
  return { call, during, files, calls };
}
const open = (host, cache, pane = 0) => readRemoteVisualizePane(host.call, 's1', 't1', pane, undefined, cache);

const lateReferenceIn = (srcdoc) => `mixdog-late:${/mixdog-late=(\d+),/.exec(srcdoc)[1]}`;

const nestedPage = () => ({
  'site/index.html': text(
    '<!doctype html><head><link rel="stylesheet" href="a.css"><script src="app.js"></script></head><body><img src="big.png"><img src="big2.png"></body>',
    'text/html'
  ),
  'site/a.css': text('@import "b.css"; @import "c.css"; p{color:red}', 'text/css'),
  'site/b.css': text('@font-face{src:url("f.woff2") format("woff2"),url("f.woff")}', 'text/css'),
  'site/c.css': text('i{color:blue}', 'text/css'),
  'site/f.woff2': text('WOFF2', 'font/woff2'),
  'site/f.woff': text('WOFF', 'font/woff'),
  'site/app.js': text('run()', 'text/javascript'),
  'site/big.png': picture(1),
  'site/big2.png': picture(2, 300, 200),
});

test('a page is built in as many round trips as its files are nested, and its pictures are left for after it is shown', async () => {
  const host = paneHost(nestedPage());
  const { value: source, calls, rounds } = await host.during(() => open(host));
  const ranged = calls.filter(({ method }) => method === 'visualizePaneRange').map(({ path }) => path);
  // The page; its stylesheet and script; the imported sheets; the font.
  assert.equal(rounds, 4);
  assert.deepEqual(
    ranged,
    ['site/big.png', 'site/big2.png'],
    'pictures alone are read by range, as the page is handed over'
  );
  assert.match(source.srcdoc, /color:\s*blue/);
  assert.match(source.srcdoc, new RegExp(`data:font/woff2;base64,${b64('WOFF2')}`));
  assert.doesNotMatch(source.srcdoc, /woff"|f\.woff\)/, 'no older format of a font that is there');
  assert.ok(source.srcdoc.length < 5_000, 'no picture is inside');
  const doc = new DOMParser().parseFromString(source.srcdoc, 'text/html');
  const blank = decodeURIComponent(doc.querySelector('img').getAttribute('src'));
  assert.match(blank, /^data:image\/svg\+xml;.*width="800" height="600"/, 'its place is kept at its size');

  assert.doesNotMatch(source.srcdoc, /big|v:/, 'nor what it is');
  const reference = lateReferenceIn(source.srcdoc);
  assert.equal(source.lateName(reference), 'site/big.png');
  const read = await source.fetch(reference);
  assert.deepEqual([read.mime, Buffer.compare(read.bytes, host.files['site/big.png'].bytes)], ['image/png', 0]);
  const whole = await source.whole();
  assert.ok(whole.includes(b64(host.files['site/big.png'].bytes)), 'a frame that runs no script gets them inside');
  delete host.files['site/big2.png'];
  const [, gone] = new DOMParser().parseFromString(await source.whole(), 'text/html').querySelectorAll('img');
  assert.equal(gone.getAttribute('src'), 'data:,', 'one gone since is broken, its name asked of no server');
});

test('a page opened again sends nothing that did not change; a saved file sends that file alone', async () => {
  const host = paneHost(nestedPage());
  const cache = createRemotePageCache(() => 'pairing-a');
  const first = await open(host, cache);
  await first.fetch('/unrelated.png').catch(() => undefined);
  const again = await host.during(() => open(host, cache));
  assert.deepEqual([again.value.srcdoc === first.srcdoc, again.sent, again.rounds], [true, 0, 1]);

  host.files['site/c.css'] = text('i{color:green}', 'text/css');
  const saved = await host.during(() => open(host, cache));
  assert.match(saved.value.srcdoc, /color:\s*green/);
  assert.equal(saved.sent, 'i{color:green}'.length);

  host.files['site/index.html'] = text(`${host.files['site/index.html'].bytes}<p>one more line</p>`, 'text/html');
  const edited = await host.during(() => open(host, cache));
  assert.match(edited.value.srcdoc, /one more line/);
  assert.equal(edited.sent, host.files['site/index.html'].bytes.length, 'the page text alone');

  host.files['site/big.png'] = picture(9);
  const redrawn = await host.during(() => open(host, cache));
  assert.notEqual(redrawn.value.srcdoc, edited.value.srcdoc, 'a changed picture is another page');
});

test('nothing kept is used for another pairing, or for a file its host no longer serves', async () => {
  let pairing = 'pairing-a';
  const cache = createRemotePageCache(() => pairing);
  const host = paneHost(nestedPage());
  await open(host, cache);
  delete host.files['site/app.js'];
  const gone = await host.during(() => open(host, cache));
  assert.deepEqual(gone.value.resourceFailures, [
    { reference: 'site/app.js', reason: "ENOENT: no such file or directory 'site/app.js'" },
  ]);
  pairing = 'pairing-b';
  const other = await host.during(() => open(host, cache));
  const [asked] = other.calls;
  assert.deepEqual(asked.params[3], { page: true, first: PAGE_START_CHARS }, 'no page of the other pairing is named');
  assert.ok(other.sent > host.files['site/index.html'].bytes.length, 'everything is read again');
});

test("a pane that now shows an identical page of another folder shows that folder's files", async () => {
  const page = text('<link rel="stylesheet" href="a.css"><p>same</p><img src="shot.png">', 'text/html');
  const shown = { rel: 'b/index.html' };
  const host = paneHost(
    {
      'a/index.html': page,
      'b/index.html': page,
      'a/a.css': text('p{color:red}', 'text/css'),
      'b/a.css': text('p{color:blue}', 'text/css'),
      'a/shot.png': picture(1, 300, 200),
      'b/shot.png': picture(2, 500, 400),
    },
    { shown }
  );
  const cache = createRemotePageCache(() => 'pairing-a');
  const first = await open(host, cache);
  assert.match(first.srcdoc, /blue/);
  await first.fetch(lateReferenceIn(first.srcdoc));
  shown.rel = 'a/index.html';
  const moved = await host.during(() => open(host, cache));
  assert.match(moved.value.srcdoc, /red/);
  assert.match(decodeURIComponent(moved.value.srcdoc), /width="300" height="200"/);
  assert.equal(moved.value.page, 'a/index.html');
  assert.ok((await moved.value.whole()).includes(b64(host.files['a/shot.png'].bytes)));
  assert.equal(moved.sent, 'p{color:red}'.length, 'the same text is not sent again');
  const again = await host.during(() => open(host, cache));
  assert.deepEqual([again.value.srcdoc === moved.value.srcdoc, again.sent, again.rounds], [true, 0, 1]);
  assert.ok(
    again.calls.every(({ params }) => !JSON.stringify(params).includes('b/')),
    "the other folder's files are asked for no more"
  );
});

test("a page's own large pictures come after it; what its styles and scripts hold is put back in one piece", async () => {
  const shot = Buffer.alloc(30_000, 5).toString('base64');
  const font = `Af${Buffer.alloc(24_000, 6).toString('base64')}`;
  const icon = `Af${Buffer.alloc(24_000, 7).toString('base64')}`;
  const page = (line) =>
    text(
      `<style>@font-face{src:url("data:font/woff2;base64,${font}")}</style><script>var icon="data:image/png;base64,${icon}"</script><p>${line}</p><img src="data:image/png;base64,${shot}">`,
      'text/html'
    );
  const host = paneHost({ 'site/index.html': page('안녕') });
  const cache = createRemotePageCache(() => 'pairing-a');
  const first = await host.during(() => open(host, cache));
  const { srcdoc } = first.value;
  assert.ok(srcdoc.includes(font) && srcdoc.includes(icon) && srcdoc.includes('안녕'));
  assert.ok(!srcdoc.includes(shot), 'the picture is not inside');
  assert.equal(first.rounds, 2);
  assert.equal(first.calls.length, 3, 'the page, the font and script data together, the picture');
  const read = await first.value.fetch(lateReferenceIn(srcdoc));
  assert.deepEqual([read.mime, Buffer.from(read.bytes).toString('base64') === shot], ['image/png', true]);
  assert.ok((await first.value.whole()).includes(shot));

  host.files['site/index.html'] = page('another line');
  const saved = await host.during(() => open(host, cache));
  assert.match(saved.value.srcdoc, /another line/);
  assert.ok(saved.value.srcdoc.includes(font));
  assert.ok(saved.sent < 1_000, `only the text crosses again, not ${saved.sent} bytes`);
});

test('an older PC still gets the same page, its files read side by side instead of one after another', async () => {
  const files = nestedPage();
  const host = paneHost(files, { old: true });
  const { value: source, calls, rounds } = await host.during(() => open(host));
  assert.equal(source.whole, undefined, 'its pictures are inside, as before');
  assert.ok(source.srcdoc.includes(b64(files['site/big.png'].bytes)));
  assert.ok(source.srcdoc.includes(b64(files['site/big2.png'].bytes)));
  assert.deepEqual(source.resourceFailures ?? [], []);
  const paths = calls.filter(({ method }) => method === 'visualizePaneRange').map(({ path }) => path);
  assert.equal(new Set(paths).size, paths.length, 'each file once');
  assert.ok(rounds <= 5, `${rounds} round trips for ${paths.length} files`);
});

test('files a page asks for itself come together, and again only when they changed', async () => {
  const names = ['data/1.json', 'data/2.json', 'data/3.json'];
  const host = paneHost({
    'site/index.html': text('<p>text</p>', 'text/html'),
    ...Object.fromEntries(names.map((name) => [`site/${name}`, text(`{"file":"${name}"}`, 'application/json')])),
  });
  const cache = createRemotePageCache(() => 'pairing-a');
  const load = async () => {
    const source = await open(host, cache);
    const files = await Promise.all(names.map((name) => source.fetch(name)));
    return { source, texts: files.map(({ bytes }) => Buffer.from(bytes).toString()) };
  };
  const first = await host.during(load);
  assert.deepEqual([first.rounds, first.calls.length], [2, 2], 'the page, then all of them in one call');
  assert.deepEqual(
    first.value.texts,
    names.map((name) => `{"file":"${name}"}`)
  );
  const again = await host.during(load);
  assert.deepEqual([again.rounds, again.sent, again.value.texts], [1, 0, first.value.texts]);

  host.files['site/data/2.json'] = text('{"new":1}', 'application/json');
  const changed = await host.during(load);
  assert.deepEqual([changed.value.texts[1], changed.sent], ['{"new":1}', '{"new":1}'.length]);
  host.files['site/data/2.json'] = text('{"newer":1}', 'application/json');
  const polled = await changed.value.source.fetch(names[1]);
  assert.equal(Buffer.from(polled.bytes).toString(), '{"newer":1}', 'a page that asks again gets what is there now');
  await assert.rejects(changed.value.source.fetch('data/none.json'), /ENOENT/);
});

test('files a page asks for itself that need another answer start no reads of what they name', async () => {
  const css = text(`@import "deep.css";/*${'x'.repeat(700_000)}*/`, 'text/css');
  const host = paneHost({
    'site/index.html': text('<p>text</p>', 'text/html'),
    'site/one.css': css,
    'site/two.css': css,
    'site/deep.css': text('p{color:red}', 'text/css'),
  });
  const source = await open(host);
  const { calls } = await host.during(async () => {
    await Promise.all(['one.css', 'two.css'].map((name) => source.fetch(name)));
    await later();
  });
  assert.deepEqual(
    calls.map(({ params }) => params[3].map(({ rel }) => rel)),
    [['site/one.css', 'site/two.css'], ['site/two.css']]
  );
});

const longPage = (paragraphs) =>
  text(
    `<!doctype html><html><head><link rel="stylesheet" href="a.css"></head><body><main>..${Array.from(
      { length: paragraphs },
      (_, index) => `<p class="a&amp;b">${index} ${'긴 글'.repeat(130)} &lt;long text&gt;</p>`
    ).join('')}</main><script>end()</script></body></html>`,
    'text/html'
  );

test('a long page is shown from its start, and the whole of it is the page built at once', async () => {
  const files = { 'site/index.html': longPage(400), 'site/a.css': text('p{color:red}', 'text/css') };
  const host = paneHost(files);
  const cache = createRemotePageCache(() => 'pairing-a');
  const { value: source, rounds, calls } = await host.during(() => open(host, cache));
  assert.equal(rounds, 2, 'its start, then its stylesheet beside more of its text');
  assert.ok(source.srcdoc.length < 2 * PAGE_START_CHARS, `${source.srcdoc.length} characters`);
  assert.match(source.srcdoc, /color:\s*red[\s\S]*<\/p><p class="a&amp;b">$/, 'styled, and what goes on is left open');
  assert.equal(source.drawn(), null);
  const { value: html, calls: later } = await host.during(() => source.rest());
  const { bytes } = files['site/index.html'];
  assert.ok(
    [...calls, ...later].some(({ params }) => (bytes[params[3].ranges?.[0][0]] & 0xc0) === 0x80),
    'a letter is cut between two answers'
  );
  assert.ok(html.startsWith(source.srcdoc));
  const atOnce = await open(paneHost(files, { old: true }));
  assert.ok(html === atOnce.srcdoc, 'every letter is whole, and nothing is missing or twice');
  assert.equal(source.drawn(), html);

  const again = await host.during(() => open(host, cache));
  assert.deepEqual([again.value.srcdoc === html, again.value.rest, again.sent], [true, undefined, 0]);
});

test('a built page is kept as long as it fits what may be kept at all', async () => {
  for (const [size, isKept] of [
    [4_500_000, true],
    [6_500_000, false],
  ]) {
    const host = paneHost({
      'site/index.html': text('<link rel="stylesheet" href="a.css"><p>text</p>', 'text/html'),
      'site/a.css': text(`p{background:url(a.woff2)}`, 'text/css'),
      'site/a.woff2': { bytes: Buffer.alloc(size, 1), mime: 'font/woff2' },
    });
    const cache = createRemotePageCache(() => 'pairing-a');
    const first = await open(host, cache);
    assert.ok(first.srcdoc.length > (size * 4) / 3);
    const reopened = await host.during(() => open(host, cache));
    assert.ok(reopened.value.srcdoc === first.srcdoc);
    assert.equal(reopened.rounds === 1, isKept, `a font of ${size} bytes`);
  }
});

test('a long page saved while the rest of it is read says so instead of joining two versions', async () => {
  const host = paneHost({ 'site/index.html': longPage(400), 'site/a.css': text('p{color:red}', 'text/css') });
  const call = (method, params) => {
    if (params[3]?.ranges) host.files['site/index.html'] = longPage(390);
    return host.call(method, params);
  };
  const cache = createRemotePageCache(() => 'pairing-a');
  const source = await open({ call }, cache);
  await assert.rejects(source.rest(), /changed while it was being read/);
  assert.equal(source.drawn(), null);
  const next = await open(host, cache);
  assert.match(await next.rest(), /389 긴 글/);
});

test('the rest of a long page is asked for again once the connection is back', async () => {
  const host = paneHost({ 'site/index.html': longPage(400), 'site/a.css': text('p{color:red}', 'text/css') });
  let lost = 0;
  const call = async (method, params) => {
    if (params[3]?.ranges && !lost++) throw remoteConnectionInterruptedError();
    return host.call(method, params);
  };
  const source = await open({ call });
  const rest = source.rest();
  await new Promise((resolve) => setTimeout(resolve, 5));
  window.dispatchEvent(new window.CustomEvent('mixdog:remote-connection-ready'));
  assert.match(await rest, /399 긴 글/);
  assert.equal(lost, 2);
});

/** A page of `bytes` in few elements, long enough that its rest takes several answers. */
const plainPage = (bytes) => text(`<body><p>${'plain text '.repeat(bytes / 11)}</p><p>its end</p>`, 'text/html');
const later = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms));

test('the rest of a long page is read around its large inline data, which is named where it lies', async () => {
  const body = (seed) => Buffer.alloc(24_000, seed).toString('base64');
  const words = '긴 글 '.repeat(60_000);
  const files = {
    'site/index.html': text(
      `<p>${words}</p><img src="data:image/png;base64,${body(1)}"><p>${words}</p><script>var icon="data:image/png;base64,${body(2)}"</script><img src="data:image/png;base64,${body(3)}">`,
      'text/html'
    ),
  };
  const host = paneHost(files);
  const { value: source, calls } = await host.during(async () => {
    const opened = await open(host);
    assert.ok((await opened.rest()).startsWith(opened.srcdoc));
    return opened;
  });
  const asked = calls.flatMap(({ params }) => params[3].ranges ?? []);
  assert.ok(asked.length > 3, 'more than one answer, some of several pieces');
  assert.ok(asked.reduce((sum, [, length]) => sum + length, 0) < words.length * 6, 'none of its pictures');
  const atOnce = await open(paneHost(files, { old: true }));
  assert.ok((await source.whole()) === atOnce.srcdoc);
});

test('a page closed or given up while it is read asks for nothing more', async () => {
  const host = paneHost({ 'site/index.html': plainPage(6_000_000) }, { answerBytes: 1024 * 1024 });
  const source = await open(host);
  const rest = source.rest();
  await later(3);
  const asked = host.calls.length;
  source.close();
  await assert.rejects(rest, { name: 'AbortError' });
  await later();
  assert.equal(host.calls.length, asked);
  assert.equal(source.drawn(), null);
  await assert.rejects(source.rest(), { name: 'AbortError' });

  const load = new AbortController();
  const given = readRemoteVisualizePane(host.call, 's1', 't1', 0, undefined, undefined, { signal: load.signal });
  load.abort();
  await assert.rejects(given, { name: 'AbortError' });
  const before = host.calls.length;
  await later();
  assert.equal(host.calls.length, before);
});

test('a page closed while the connection is away does not wait for it', async () => {
  const host = paneHost({ 'site/index.html': longPage(400), 'site/a.css': text('p{color:red}', 'text/css') });
  let asked = 0;
  const call = async (method, params) => {
    if (!params[3]?.ranges) return host.call(method, params);
    asked += 1;
    throw remoteConnectionInterruptedError();
  };
  const source = await open({ call });
  const rest = source.rest();
  await later();
  assert.equal(asked, 1);
  source.close();
  await assert.rejects(rest, { name: 'AbortError' });
  window.dispatchEvent(new window.CustomEvent('mixdog:remote-connection-ready'));
  await later();
  assert.equal(asked, 1);
});

test('a page read to its end is held once, and not at all once it is closed', async () => {
  setFlagsFromString('--expose-gc');
  const collect = runInNewContext('gc');
  const used = async () => {
    // The engine holds the text its last expression matched.
    assert.ok(/a/.test('a'));
    for (let round = 0; round < 3; round += 1) {
      await later(5);
      collect();
    }
    return process.memoryUsage().heapUsed;
  };
  const size = 6_000_000;
  const host = paneHost({ 'site/index.html': plainPage(size) });
  const source = await open(host);
  await source.rest();
  const shown = await used();
  source.close();
  const held = shown - (await used());
  assert.ok(held > 0.9 * size && held < 1.3 * size, `${held} bytes for a page of ${size}`);
  assert.equal(source.drawn(), null);
});

/** A PC whose page is `head` and one picture of `length` bytes inside it, which is never read. */
function pageWithHugePicture(head, length, files) {
  const inner = paneHost(files);
  const bytes = Buffer.from(`${head}<img src="data:image/png;base64,`);
  const tail = Buffer.from('">');
  const outline = Buffer.concat([bytes, Buffer.from('mxp0n0z'), tail]);
  const part = { offset: bytes.length, length, id: 'huge', width: 20, height: 10 };
  const at = ([offset, count]) =>
    offset < bytes.length ? bytes.subarray(offset, offset + count) : tail.subarray(offset - bytes.length - length);
  const call = async (method, params) => {
    if (method === 'visualizePaneRange') throw new Error('Not read here.');
    if (method !== 'visualizePaneFile') return inner.call(method, params);
    const { first, ranges } = params[3];
    const meta = { kind: 'html', mime: 'text/html', mtimeMs: 1, rel: 'site/index.html', version: 'v', assets: true };
    Object.assign(meta, { size: bytes.length + length + tail.length, contentId: 'live:huge' });
    if (ranges) return { ...meta, data: new Uint8Array(Buffer.concat(ranges.map(at))) };
    const page = { token: 'mxp0n', parts: [part], next: first };
    return { ...meta, page, data: new Uint8Array(outline.subarray(0, first)) };
  };
  return { call };
}

const comparison = () => {
  const cast = (name) =>
    text(`<link rel="stylesheet" href="cast.css"><script src="gen/sea.js"></script><p>${name}</p>`, 'text/html');
  return {
    'site/index.html': text('<p>frames come by script</p>', 'text/html'),
    'site/a.html': cast('a'),
    'site/b.html': cast('b'),
    'site/cast.css': text('p{background:url(dot.png)}', 'text/css'),
    'site/dot.png': text('DOT', 'image/png'),
    'site/gen/sea.js': text(`sea()/*${'x'.repeat(1_100_000)}*/`, 'text/javascript'),
  };
};
const buildFrame = async (source, address, signal = new AbortController().signal) => {
  const { bytes, failures } = await source.build(address, 'frame', signal);
  return { html: Buffer.from(bytes).toString(), failures };
};

test('the frames a page makes by script are built side by side from files read once, and again only from what changed', async () => {
  const host = paneHost(comparison());
  const cache = createRemotePageCache(() => 'pairing-a');
  const source = await open(host, cache);
  const both = () => Promise.all(['a.html#bare', '/site/b.html?x=1'].map((address) => buildFrame(source, address)));
  const first = await host.during(both);
  const [a, b] = first.value;
  for (const [{ html, failures }, name] of [
    [a, 'a'],
    [b, 'b'],
  ]) {
    assert.match(
      html,
      new RegExp(`url\\("data:image/png;base64,${b64('DOT')}"\\)[\\s\\S]*sea\\(\\)[\\s\\S]*<p>${name}</p>`)
    );
    assert.deepEqual(failures, []);
  }
  const all = Object.entries(host.files).filter(([path]) => path !== 'site/index.html');
  assert.equal(
    first.sent,
    all.reduce((sum, [, { bytes }]) => sum + bytes.length, 0)
  );
  const again = await host.during(both);
  assert.deepEqual([again.sent, again.value], [0, first.value]);

  host.files['site/cast.css'] = text('p{color:red}', 'text/css');
  const changed = await host.during(() => buildFrame(source, 'a.html#bare'));
  assert.match(changed.value.html, /color:red/);
  assert.equal(changed.sent, 'p{color:red}'.length);
});

test('a frame whose page is gone reads nothing more, and one cut off with the connection is read on once that is back', async () => {
  const host = paneHost(comparison());
  let lost = false;
  let cuts = 0;
  const call = async (method, params) => {
    if (!lost) return host.call(method, params);
    cuts += 1;
    throw remoteConnectionInterruptedError();
  };
  const lose = (value) => {
    lost = value;
    setRemoteConnectionState(value ? 'reconnecting' : 'connected');
    if (!value) window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
  };
  const source = await open({ call });
  const gone = new AbortController();
  const building = buildFrame(source, 'a.html', gone.signal);
  await later(3);
  gone.abort();
  await assert.rejects(building, { name: 'AbortError' });
  const asked = host.calls.length;
  await later();
  assert.equal(host.calls.length, asked);

  // Cut off before its own page is read, and while its files are.
  for (const isBegun of [false, true]) {
    cuts = 0;
    lose(!isBegun);
    const cut = buildFrame(source, 'a.html');
    await later(3);
    lose(true);
    await later();
    assert.ok(cuts > 0);
    lose(false);
    const { html, failures } = await cut;
    assert.match(html, /sea\(\)[\s\S]*<p>a<\/p>/);
    assert.deepEqual(failures, []);
  }
  await assert.rejects(buildFrame(source, 'none.html'), /ENOENT/);
  delete host.files['site/dot.png'];
  assert.deepEqual(
    (await buildFrame(source, 'b.html')).failures.map(({ reference }) => reference),
    ['site/dot.png']
  );
});

test('frames built together hold no more than a page may', async () => {
  const big = { bytes: Buffer.alloc(30 * 1024 * 1024, 'x'), mime: 'text/javascript' };
  const files = {
    'site/index.html': text('<p>x</p>', 'text/html'),
    ...Object.fromEntries(
      ['a', 'b', 'c'].map((name) => [`site/${name}.html`, text(`<script src="${name}.js"></script>`, 'text/html')])
    ),
    ...Object.fromEntries(['a', 'b', 'c'].map((name) => [`site/${name}.js`, big])),
  };
  const source = await open(paneHost(files));
  const built = await Promise.all(['a.html', 'b.html', 'c.html'].map((address) => buildFrame(source, address)));
  assert.deepEqual(
    built.flatMap(({ failures }) => failures).map(({ reason }) => reason),
    ['The page and its files exceed the 64 MiB a remote view can hold.']
  );
  assert.deepEqual((await buildFrame(source, 'c.html')).failures, [], 'one built after them has the room again');
});

test('near what a page may hold, its start takes no file the whole page has no room for', async () => {
  const css = text(`p{color:red}/*${'x'.repeat(200_000)}*/`, 'text/css');
  const head = `<head><link rel="stylesheet" href="a.css"></head><body><p>${'text '.repeat(70_000)}</p>`;
  const host = pageWithHugePicture(head, REMOTE_PREVIEW_MAX_BYTES - 450_000, { 'site/a.css': css });
  const source = await open(host);
  const html = source.rest ? await source.rest() : source.srcdoc;
  assert.ok(html.startsWith(source.srcdoc), 'what was shown is what the page begins with');
  assert.ok(!html.includes('color:red'));
  assert.deepEqual(
    (source.resourceFailures ?? []).map(({ reference }) => reference),
    ['site/a.css']
  );
});

test('near what a page may hold, a file its start was given is not given to a later one', async () => {
  const files = {
    'site/a.js': text(`start()/*${'x'.repeat(200_000)}*/`, 'text/javascript'),
    'site/b.css': text(`p{color:red}/*${'x'.repeat(200_000)}*/`, 'text/css'),
  };
  const head = `<body><script src="a.js"></script><p>${'text '.repeat(70_000)}</p><link rel="stylesheet" href="b.css">`;
  const host = pageWithHugePicture(head, REMOTE_PREVIEW_MAX_BYTES - 650_000, files);
  const source = await open(host);
  assert.match(source.srcdoc, /start\(\)/);
  const failures = [];
  const html = await source.rest((failure) => failures.push(failure.reference));
  assert.ok(html.startsWith(source.srcdoc), 'what was shown is what the page begins with');
  assert.deepEqual(failures, ['site/b.css']);
});
test('what later text may change is not shown before it: an import map, a page still in its head', async () => {
  const filler = `<p>${'text '.repeat(200)}</p>`.repeat(350);
  for (const start of [
    '<script type="importmap">{"imports":{}}</script>',
    `<style>${'p{color:red}'.repeat(20_000)}</style>`,
  ]) {
    const host = paneHost({ 'site/index.html': text(`${start}${filler}`, 'text/html') });
    const source = await open(host);
    assert.equal(source.rest, undefined, start.slice(0, 30));
    assert.ok(source.srcdoc.length > filler.length);
  }
});

/** A PC's files asked for as a project's, by the calls of the full-window viewer. */
const projectCalls = (host) => async (method, params) => {
  const [project, rel, token, ...rest] = params;
  if (method === 'previewProjectPage' && host.old)
    throw new Error('This file type does not support an in-app preview.');
  if (method === 'previewProjectPage')
    return host.call('visualizePaneFile', [project, token, 0, { page: true, ...rest[0] }]);
  if (method === 'previewProjectPageFiles') return host.call('visualizePaneAssets', [project, rel, 0, ...rest]);
  assert.equal(method, 'previewProjectFileRange');
  return host.call('visualizePaneRange', [project, token, rel, ...rest]);
};
const openFile = (host, cache) =>
  createRemotePreviewApi(projectCalls(host), undefined, cache).localPageSource('C:/p', 'site/index.html');

test('an HTML file opened from the file explorer is built as a pane is, with its pictures after it', async () => {
  const host = paneHost(nestedPage());
  const cache = createRemotePageCache(() => 'pairing-a');
  const { value: page, rounds } = await host.during(() => openFile(host, cache));
  assert.equal(rounds, 4);
  assert.equal(page.html, (await open(host)).srcdoc);
  const read = await page.fetch(lateReferenceIn(page.html));
  assert.equal(Buffer.compare(read.bytes, host.files['site/big.png'].bytes), 0);
  assert.ok((await page.whole()).includes(b64(host.files['site/big2.png'].bytes)));

  const own = await host.during(() => page.fetch('a.css').catch((error) => error.message));
  assert.match(own.value, /may only read its own project files/);
  assert.equal(own.calls.length, 0, 'a file the page asks for itself is not served here, as before');

  assert.equal(page.build, undefined, 'nor by a frame or a stylesheet');

  const again = await host.during(() => openFile(host, cache));
  assert.deepEqual([again.value.html === page.html, again.sent, again.rounds], [true, 0, 1]);
  const pane = await host.during(() => open(host, cache));
  assert.ok(pane.sent > 0, "a pane does not take the viewer's page for its own");
});

test('an older PC, which hands out no page of a project, still opens the file with everything inside', async () => {
  const files = nestedPage();
  const host = { ...paneHost(files, { old: true }), old: true };
  const page = await openFile(
    host,
    createRemotePageCache(() => 'pairing-a')
  );
  assert.ok(page.html.includes(b64(files['site/big.png'].bytes)));
  assert.deepEqual([page.fetch, page.rest, page.resourceFailures], [undefined, undefined, undefined]);

  const cut = createRemotePreviewApi(async () => {
    throw remoteConnectionInterruptedError();
  });
  await assert.rejects(cut.localPageSource('C:/p', 'site/index.html'), {
    code: remoteConnectionInterruptedError().code,
  });
});
