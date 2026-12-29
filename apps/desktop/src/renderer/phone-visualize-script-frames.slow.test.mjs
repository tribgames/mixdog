import assert from 'node:assert/strict';
import test from 'node:test';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

// A paired PC that serves `window.files`; a path in `window.held` answers once it is let go.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { createRemotePageCache, createRemotePreviewApi, readRemoteVisualizePane } from './remote-file-preview';
  import { REMOTE_CONNECTION_READY_EVENT, remoteConnectionInterruptedError, setRemoteConnectionState } from './remote-connection-state';
  import { openSandboxedPagePreview } from './sandboxed-page-preview';
  import { VisualizePane } from './VisualizePane';
  import { applyVisualizeEvent } from './visualize-store';
  const PAGE = 'cmp/index.html';
  window.files = {};
  window.held = {};
  window.sent = [];
  let isCut = false;
  window.cut = (cut) => {
    isCut = cut;
    setRemoteConnectionState(cut ? 'reconnecting' : 'connected');
    if (!cut) window.dispatchEvent(new Event(REMOTE_CONNECTION_READY_EVENT));
  };
  const entry = (rel) => {
    const file = window.files[rel];
    return file && { mime: file.mime, ...(file.mime === 'image/png' ? { width: 3, height: 2 } : {}), version: rel + ':' + file.bytes.length, mtimeMs: 1, size: file.bytes.length, bytes: file.bytes };
  };
  const released = (rel) => new Promise((resolve) => { window.held[rel] ? window.held[rel].push(resolve) : resolve(); });
  const call = async (method, params) => {
    if (isCut) throw remoteConnectionInterruptedError();
    if (method === 'visualizePaneFile') {
      const { bytes, ...meta } = entry(PAGE);
      return { ...meta, kind: 'html', rel: PAGE, contentId: meta.version, assets: true, page: { token: 'mxp0n', parts: [] }, data: bytes };
    }
    if (method === 'visualizePaneAssets') {
      const data = [];
      let at = 0;
      const assets = [];
      for (const { rel, most, known } of params[3]) {
        await released(rel);
        const file = entry(rel);
        if (!file) { assets.push({ error: 'ENOENT: ' + rel }); continue; }
        const { bytes, ...meta } = file;
        if (bytes.length > most || known === meta.version) { assets.push(meta); continue; }
        window.sent.push(rel);
        assets.push({ ...meta, at });
        data.push(bytes);
        at += bytes.length;
      }
      return { assets, data: new Uint8Array(await new Blob(data).arrayBuffer()) };
    }
    const [, , rel, offset, length] = params;
    await released(rel);
    const file = entry(rel);
    if (!file) throw new Error('ENOENT: ' + rel);
    window.sent.push(rel);
    const { bytes, ...meta } = file;
    return { ...meta, data: bytes.slice(offset, offset + length), offset };
  };
  const viewer = (method, [project, rel, token, ...rest]) => {
    if (method === 'previewProjectPage') return call('visualizePaneFile', []);
    if (method === 'previewProjectPageFiles') return call('visualizePaneAssets', [0, 0, 0, ...rest]);
    return call('visualizePaneRange', [0, 0, rel, ...rest]);
  };
  const cache = createRemotePageCache(() => 'pairing');
  window.commands = [];
  window.mixdogDesktop = {
    visualizeCommand: async (command) => { window.commands.push(command.action); return {}; },
    visualizePaneSource: async (sessionId, tabId, index) => {
      const source = await readRemoteVisualizePane(call, sessionId, tabId, index, undefined, cache);
      window.loaded = (window.loaded ?? 0) + 1;
      return source;
    },
  };
  window.serve = (files) => {
    for (const [rel, [mime, text]] of Object.entries(files))
      window.files[rel] = { mime, bytes: mime.startsWith('image/png') ? Uint8Array.from(atob(text), (c) => c.charCodeAt(0)) : new TextEncoder().encode(text) };
    setRemoteConnectionState('connected');
  };
  window.tell = (networkAllowed, revision) =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', active: 't1', tabs: [{ id: 't1', label: 'page', networkAllowed,
      revision, panes: [{ kind: 'html', label: 'page', target: PAGE, url: '' }] }] } });
  window.showPanel = (networkAllowed) => {
    window.tell(networkAllowed, 0);
    createRoot(document.querySelector('.workbench-side-section-body')).render(<VisualizePane sessionId="s1" active onClose={() => {}} />);
  };
  window.showViewer = async () => {
    const { localPageSource } = createRemotePreviewApi(viewer, undefined, cache);
    openSandboxedPagePreview(await localPageSource('C:/p', PAGE), PAGE);
  };
`;

const DOT =
  'iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAFklEQVR4nGP8z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==';
const html = (text) => ['text/html', `<!doctype html>${text}`];
const js = (text) => ['text/javascript', text];

/** Shows `files` on a phone and keeps what its page asks the relay for. */
async function show(t, files, { networkAllowed = true, viewer = false } = {}) {
  const phone = await openPhone(t, HARNESS, 'phone-visualize-script-frames', { relay: true });
  const { page } = phone;
  const requested = [];
  page.on('request', (request) => {
    const url = request.url();
    if (/^https?:/.test(url) && new URL(url).pathname !== '/preview-frame') requested.push(url);
  });
  await page.evaluate(
    async (all, allowed, inViewer) => {
      window.serve(all);
      if (inViewer) await window.showViewer();
      else window.showPanel(allowed);
    },
    files,
    networkAllowed,
    viewer
  );
  const top = await until(
    async () => {
      const outer = page.mainFrame().childFrames().at(-1);
      return outer && (await outer.evaluate(() => document.readyState === 'complete' && !!window.ready)) ? outer : null;
    },
    `the page itself (${phone.messages.join('; ')})`
  );
  return { ...phone, requested, top };
}

/** The first true answer of `ask`; a document may go while it is asked. */
async function until(ask, what) {
  const end = Date.now() + 10_000;
  for (;;) {
    const value = await ask().catch(() => null);
    if (value) return value;
    assert.ok(Date.now() < end, `never came: ${what}`);
    await wait(20);
  }
}

/** What stands to be read in `frame`. */
const readable = (frame) =>
  // biome-ignore lint/performance/useDomNodeTextContent: the pages' scripts stand in their bodies too
  frame.evaluate(() => document.body?.innerText.trim() ?? '');

/** The text of each frame `frame` shows, in its order, once there are `count` and all of them are `whole`. */
const texts = (frame, count, whole = (text) => text !== '') =>
  until(async () => {
    const shown = await Promise.all(
      (await frame.$$('iframe')).map(async (element) => readable(await element.contentFrame()))
    );
    return shown.length === count && shown.every(whole) ? shown : null;
  }, `${count} frames`);

const CAST = (name) =>
  html(`<html lang="ko"><head><title>${name}</title><link rel="stylesheet" href="cast.css"></head><body><p id="out"></p>
<script src="gen/sea.js"></script><script>
if(location.hash==='#bare')document.documentElement.classList.add('bare');
const L=s=>new Promise((r,j)=>{const i=new Image;i.onload=()=>r(i);i.onerror=()=>j(s);i.src=s});
(async()=>{const mob=await L('img/mob.png');const c=document.createElement('canvas').getContext('2d');c.drawImage(mob,0,0);c.getImageData(0,0,1,1);
document.getElementById('out').textContent=['${name}',SEA,mob.naturalWidth,document.documentElement.className,getComputedStyle(document.body).color,performance.timeOrigin].join('|')})();
</script></body></html>`);

for (const networkAllowed of [true, false])
  test(`phone Visualize: a comparison page shows the four frames its script makes and starts them again, outside network ${networkAllowed ? 'allowed' : 'refused'}`, async (t) => {
    const files = {
      'cmp/index.html':
        html(`<html lang="ko"><style>iframe{display:block;background:#000}</style><main><div id="v"></div><div id="r"></div></main>
<script>
const V=[['b1','B1'],['b2','B2'],['b3','B3'],['b4','B4']],r=document.getElementById('r'),bar=document.getElementById('v'),S=[];window.loads=[0,0,0,0];
V.forEach(([k,n],at)=>{const s=document.createElement('section'),f=document.createElement('iframe');f.title=n;f.onload=()=>loads[at]++;f.src='cast-'+k+'.html#bare';s.append(f);r.append(s);S.push(s)});
const again=document.createElement('button');again.id='again';again.textContent='again';again.onclick=()=>S.forEach(s=>{const f=s.querySelector('iframe'),u=f.src;f.src='about:blank';setTimeout(()=>f.src=u,30)});bar.append(again);
window.ready=true;
</script></html>`),
      ...Object.fromEntries(['b1', 'b2', 'b3', 'b4'].map((name) => [`cmp/cast-${name}.html`, CAST(name)])),
      'cmp/cast.css': ['text/css', 'body{color:rgb(1,2,3)}'],
      'cmp/gen/sea.js': js(`const SEA='sea'/*${'x'.repeat(1_200_000)}*/`),
      'cmp/img/mob.png': ['image/png', DOT],
    };
    const { page, top, requested } = await show(t, files, { networkAllowed });
    const drawn = (text) => text.includes('|');
    const first = await texts(top, 4, drawn);
    assert.deepEqual(
      first.map((text) => text.split('|').slice(0, 5)),
      ['b1', 'b2', 'b3', 'b4'].map((name) => [name, 'sea', '3', 'bare', 'rgb(1, 2, 3)'])
    );
    await until(() => top.evaluate(() => window.loads.every((count) => count > 0)), 'every load');
    assert.deepEqual(await top.evaluate(() => window.loads), [1, 1, 1, 1], 'each frame has loaded once');
    const sent = await page.evaluate(() => window.sent);
    for (const shared of ['cmp/cast.css', 'cmp/img/mob.png'])
      assert.equal(sent.filter((rel) => rel === shared).length, 1, `${shared} is read once for all four`);
    assert.equal(sent.filter((rel) => rel === 'cmp/gen/sea.js').length, 2, 'the two ranges of a long file, once');

    const entries = await page.evaluate(() => window.history.length);
    await page.evaluate(() => (window.sent = []));
    await top.click('#again');
    const again = await texts(top, 4, (text) => drawn(text) && !first.includes(text));
    assert.deepEqual(
      again.map((text) => text.split('|').slice(0, 5)),
      first.map((text) => text.split('|').slice(0, 5))
    );
    assert.deepEqual(await page.evaluate(() => window.sent), [], 'nothing that did not change is sent again');
    assert.equal(await page.evaluate(() => window.history.length), entries, "the phone's Back still means the panel");
    assert.deepEqual(requested, []);
    assert.ok(!(await page.evaluate(() => window.commands)).includes('blocked'), 'nothing of it is outside network');
  });

const NAMED = (name) => html(`<body><p>${name} <script>document.write(location.hash)</script></p>`);

test('phone file viewer: a frame a script makes reads no file and tells nothing of it; one written in the page shows its own', async (t) => {
  const { page, top, requested } = await show(
    t,
    {
      'cmp/index.html': html(`<body><iframe src="a.html#written"></iframe><script>
for (const src of ['b.html#bare', 'gone.html', 'notes.txt']) document.body.append(Object.assign(document.createElement('iframe'), { src }));
fetch('notes.txt').then((r) => { window.status = r.status; });
window.ready = true;</script>`),
      'cmp/a.html': NAMED('a'),
      'cmp/b.html': NAMED('b'),
      'cmp/notes.txt': ['text/plain', 'private'],
    },
    { viewer: true }
  );
  const [written, ...made] = await texts(top, 4);
  assert.equal(written, 'a #written');
  assert.deepEqual(
    made,
    ['cmp/b.html', 'cmp/gone.html', 'cmp/notes.txt'].map((name) => `${name}\nResource failed to load.`)
  );
  assert.equal(await top.evaluate(() => window.status), '404');
  assert.deepEqual(await page.evaluate(() => window.sent), ['cmp/a.html']);
  assert.equal(await page.$('[role="dialog"] [role="status"]'), null);
  assert.deepEqual(requested, []);
});

test('phone Visualize: a frame and a style sheet a script adds after an edit that kept the page show their pictures', async (t) => {
  const large = Buffer.concat([Buffer.from(DOT, 'base64'), Buffer.alloc(40_000)]).toString('base64');
  const { page, top } = await show(t, {
    'cmp/index.html': html('<body><p id="p">page</p><script>window.ready = true;</script>'),
    'cmp/late.html': html('<body>old'),
    'cmp/dot.png': ['image/png', large],
  });
  await page.evaluate(
    async (files) => {
      window.serve(files);
      const before = window.loaded;
      window.tell(true, 1);
      while (window.loaded === before) await new Promise((resolve) => setTimeout(resolve, 20));
    },
    { 'cmp/late.html': html('<body><img src="dot.png">'), 'cmp/late.css': ['text/css', 'p{background:url(dot.png)}'] }
  );
  await wait(200);
  assert.equal(await top.evaluate(() => window.ready), true, 'the page was kept');
  await top.evaluate(() => {
    document.body.append(Object.assign(document.createElement('iframe'), { src: 'late.html' }));
    document.head.append(Object.assign(document.createElement('link'), { rel: 'stylesheet', href: 'late.css' }));
  });
  await until(async () => {
    const inner = await (await top.$('iframe')).contentFrame();
    return inner.evaluate(() => /^blob:/.test(document.images[0].src) && document.images[0].naturalWidth === 3);
  }, 'the picture of the frame');
  await until(
    () => top.evaluate(() => getComputedStyle(document.getElementById('p')).backgroundImage.includes('blob:')),
    'the picture of the style sheet'
  );
  assert.equal(await page.$('.visualize-resource-failures'), null);
});
