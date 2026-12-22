import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>', jsdom: { url: 'https://relay.test/' } });
globalThis.DOMParser = window.DOMParser;

const { createRemotePageCache, readRemoteVisualizePane } = await import('./remote-file-preview.ts');

const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const b64 = (text) => Buffer.from(text).toString('base64');
const text = (body, mime) => ({ bytes: Buffer.from(body), mime });
const picture = (seed, width = 800, height = 600) => ({
  bytes: Buffer.alloc(40_000, seed),
  mime: 'image/png',
  width,
  height,
});

/** A PC that answers as mixdog-workspace visualize_pane.rs does; `old`: one that knows neither the page nor `paneAssets`. */
function paneHost(files, { shown = { rel: 'site/index.html' }, old = false } = {}) {
  const calls = [];
  let round = 0;
  let sent = 0;
  const version = (file) => `v:${sha(file.bytes)}`;
  const answer = (method, params) => {
    if (method === 'visualizePaneFile') {
      const { rel } = shown;
      const { bytes, mime } = files[rel];
      const meta = { kind: 'html', mime, size: bytes.length, mtimeMs: 1, rel, contentId: `live:${sha(bytes)}` };
      const { page, known } = params[3];
      if (old || !page) return meta;
      Object.assign(meta, { version: version(files[rel]), assets: true });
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
      sent += outline.length;
      return { ...meta, page: { token, parts }, data: new Uint8Array(Buffer.from(outline, 'latin1')) };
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
  return { call, during, files };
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
  assert.deepEqual(asked.params[3], { page: true }, 'no page of the other pairing is named');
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
