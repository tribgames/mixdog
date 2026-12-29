import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>', jsdom: { url: 'https://relay.test/' } });
globalThis.DOMParser = window.DOMParser;

const { createRemotePageCache, readRemoteVisualizePane } = await import('./remote-file-preview.ts');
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
      const [head, ...bodies] = bytes.toString('latin1').split(';base64,');
      let outline = head;
      let from = head.length;
      for (const tail of bodies) {
        const end = tail.search(/[^A-Za-z0-9+/=]/);
        const body = end < 0 ? tail : tail.slice(0, end);
        const offset = from + 8;
        from = offset + tail.length;
        if (body.length < 16_384) {
          outline += `;base64,${tail}`;
          continue;
        }
        const size = body.startsWith('Af') ? {} : { width: 20, height: 10 };
        parts.push({ offset, length: body.length, id: sha(body), ...size });
        outline += `;base64,${token}${parts.length - 1}z${tail.slice(body.length)}`;
      }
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

const pieced = async ({ bytes, rest }) => {
  const pieces = [bytes];
  let at = bytes.length;
  while (rest && at < rest.size) {
    pieces.push(await rest.read(at, new AbortController().signal));
    at += pieces.at(-1).length;
  }
  return Buffer.concat(pieces);
};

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
  assert.equal(asked.params[3].first, PAGE_START_CHARS);
  assert.equal(asked.params[3].large, true, 'a page of more than 64 MiB can be taken');
  assert.equal(asked.params[3].known, undefined, 'no page of the other pairing is named');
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

const longPage = (paragraphs) =>
  text(
    `<!doctype html><html><head><link rel="stylesheet" href="a.css"></head><body><main>..${Array.from(
      { length: paragraphs },
      (_, index) => `<p class="a&amp;b">${index} ${'긴 글'.repeat(130)} &lt;long text&gt;</p>`
    ).join('')}</main><script>end()</script></body></html>`,
    'text/html'
  );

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

test('a large sound inside a page comes in pieces, and a page that cannot be built without more than it may hold says so', async () => {
  const sound = Buffer.from(Uint8Array.from({ length: 9_000_001 }, (_, index) => index % 251));
  const host = paneHost({
    'site/index.html': text(
      `<!doctype html><body><audio src="data:audio/wav;base64,${sound.toString('base64')}"></audio><p>${'x'.repeat(100)}</p></body>`,
      'text/html'
    ),
  });
  const { value: source } = await host.during(() => open(host));
  const [, id] = /mixdog-late:(\d+)/.exec(source.srcdoc);
  const first = await source.fetch(`mixdog-late:${id}`);
  assert.deepEqual([first.mime, first.rest.size, first.bytes.length < sound.length], ['audio/wav', sound.length, true]);
  assert.equal(Buffer.compare(await pieced(first), sound), 0);

  const script = Buffer.alloc(30_000, 120).toString('base64');
  host.files['site/index.html'] = text(`<body><script>var a='data:x/y;base64,${script}'</script></body>`, 'text/html');
  const call = async (method, params) => {
    const answer = await host.call(method, params);
    for (const part of answer.page?.parts ?? []) part.length = 65 * 1024 * 1024;
    return answer;
  };
  await assert.rejects(open({ call }), /too large/);
});

test('one of several sizes of a picture that is over what a page holds loads late, and one that is gone beside it is refused', async () => {
  const host = paneHost({
    'site/index.html': text('<!doctype html><body><img srcset="gone.png 1x, huge.png 2x"></body>', 'text/html'),
    'site/huge.png': { ...picture(3), bytes: Buffer.alloc(52 * 1024 * 1024, 3) },
  });
  const source = await open(host);
  assert.match(source.srcdoc.replaceAll('&quot;', '"'), /"srcset":"data:, 1x, mixdog-late:\d+ 2x"/);
  assert.doesNotMatch(source.srcdoc, /gone/);
  assert.deepEqual(
    source.resourceFailures.map(({ reference }) => reference),
    ['site/gone.png']
  );
});
