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
    return file && { mime: file.mime, version: rel + ':' + file.bytes.length, mtimeMs: 1, size: file.bytes.length, bytes: file.bytes };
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
    visualizePaneSource: (sessionId, tabId, index) => readRemoteVisualizePane(call, sessionId, tabId, index, undefined, cache),
  };
  window.serve = (files) => {
    for (const [rel, [mime, text]] of Object.entries(files))
      window.files[rel] = { mime, bytes: mime.startsWith('image/png') ? Uint8Array.from(atob(text), (c) => c.charCodeAt(0)) : new TextEncoder().encode(text) };
    setRemoteConnectionState('connected');
  };
  window.showPanel = (networkAllowed) => {
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', active: 't1', tabs: [{ id: 't1', label: 'page', networkAllowed,
      revision: 0, panes: [{ kind: 'html', label: 'page', target: PAGE, url: '' }] }] } });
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

test('phone Visualize: a frame shows its file however a script gives it the address, and keeps what is no file of the page', async (t) => {
  const { top, requested, page } = await show(t, {
    'cmp/index.html': html(`<body><p>the page</p><div id="box"></div>
<iframe id="written" src="a.html?in=markup#top"></iframe>
<template id="t"><section><iframe src="a.html#template"></iframe></section></template>
<script>
const box = document.getElementById('box');
const add = (make) => { const f = document.createElement('iframe'); make(f); box.append(f); return f; };
add((f) => f.setAttribute('src', 'a.html#attribute'));
box.insertAdjacentHTML('beforeend', '<b><iframe class="x" src="a.html?q=1&amp;r=2#adjacent"></iframe></b>');
const holder = box.appendChild(document.createElement('div'));
holder.innerHTML = '<iframe src=a.html#inner></iframe>';
box.append(document.getElementById('t').content.cloneNode(true));
const fragment = document.createDocumentFragment();
fragment.append(Object.assign(document.createElement('iframe'), { src: '../up/b.html' }));
box.append(fragment);
window.up = box.lastChild;
add((f) => { f.src = 'nest.html'; });
add((f) => { f.src = 'about:blank'; f.id = 'blank'; });
add((f) => { f.srcdoc = '<p>its own</p>'; f.src = 'a.html'; f.id = 'own'; });
add((f) => { f.src = 'dot.png'; f.id = 'picture'; });
add((f) => { f.src = 'notes.txt'; f.id = 'text'; });
add((f) => { f.src = 'index.html?again'; f.id = 'itself'; });
window.ready = true;
</script>`),
    'cmp/a.html': NAMED('a'),
    'up/b.html': html('<body><p>b</p><script src="b.js"></script>'),
    'up/b.js': js("document.body.append('beside')"),
    'cmp/nest.html': html(
      `<body><script>for(const src of ['deep/c.html?way=down#c','index.html'])document.body.append(Object.assign(document.createElement('iframe'),{src}))</script>`
    ),
    'cmp/deep/c.html': html(
      `<body><script>localStorage.setItem('k','kept');fetch('c.json').then((r)=>r.json()).then((c)=>document.body.append([c.c,location.hash,localStorage.getItem('k')].join(' ')))</script>`
    ),
    'cmp/deep/c.json': ['application/json', '{"c":"c"}'],
    'cmp/dot.png': ['image/png', DOT],
    'cmp/notes.txt': ['text/plain', 'a <b> & c'],
  });
  const text = async (selector) => readable(await (await top.$(selector)).contentFrame());
  await until(async () => (await text('#box > iframe:first-child')) !== '', 'the first frame');
  const shown = async (index) => {
    const frames = await top.$$('iframe');
    return until(async () => readable(await frames[index].contentFrame()), index);
  };
  assert.deepEqual(
    [await shown(0), await shown(1), await shown(2), await shown(3), await shown(4)],
    ['a #attribute', 'a #adjacent', 'a #inner', 'a #template', 'b\n\nbeside']
  );
  assert.equal(await until(() => text('#written'), 'the written one'), 'a #top');
  const nest = await (await top.$$('iframe'))[5].contentFrame();
  assert.deepEqual(await texts(nest, 2, (shown, index) => index === 1 || shown !== ''), ['c #c kept', '']);
  assert.equal(await text('#own'), 'its own');
  assert.equal(await text('#blank'), '');
  const picture = await (await top.$('#picture')).contentFrame();
  assert.equal(await until(() => picture.evaluate(() => document.images[0].naturalWidth), 'the picture'), 3);
  assert.equal(await until(() => text('#text'), 'the text'), 'a <b> & c');

  // The address read back is set again, on another frame, and the frame moved.
  await top.evaluate(() => {
    const other = document.createElement('iframe');
    other.id = 'again';
    other.src = window.up.src;
    document.body.append(other);
    window.up.id = 'moved';
    document.body.prepend(window.up);
  });
  assert.equal(await until(() => text('#again'), 'the address read back'), 'b\n\nbeside');
  assert.equal(await until(() => text('#moved'), 'the moved frame'), 'b\n\nbeside');
  // Another fragment of the shown file is gone to in place.
  await top.evaluate(() => {
    const frame = document.getElementById('written');
    frame.src = 'a.html?in=markup#end';
  });
  const written = await (await top.$('#written')).contentFrame();
  assert.equal(
    await until(() => written.evaluate(() => location.hash === '#end').then((is) => is && readable(written)), 'hash'),
    'a #top'
  );
  // One written in the page starts again like one its script made.
  const entries = await page.evaluate(() => window.history.length);
  await written.evaluate(() => document.body.append('old'));
  await top.evaluate(() => {
    const frame = document.getElementById('written');
    frame.src = 'about:blank';
    setTimeout(() => {
      frame.src = 'a.html?in=markup#top';
    }, 30);
  });
  await until(async () => (await text('#written')) === 'a #top', 'the written one again');
  assert.equal(await page.evaluate(() => window.history.length), entries);
  for (const [address, shown] of [
    ['nest.html', ''],
    ['a.html?in=markup#top', 'a #top'],
  ]) {
    await top.evaluate((src) => {
      document.getElementById('written').src = src;
    }, address);
    await until(async () => (await text('#written')) === shown, address);
  }
  assert.equal(await text('#itself'), '', 'no page is shown inside itself');
  assert.equal(await readable(await (await nest.$$('iframe'))[1].contentFrame()), '', 'nor further in');
  assert.deepEqual(requested, []);
  assert.deepEqual(await page.$$eval('.visualize-resource-failures li', (items) => items.length), 0);
});

test('phone Visualize: a later address wins, a removed frame stops its read, and a file that cannot be read says so in its frame', async (t) => {
  const { page, top, requested } = await show(t, {
    'cmp/index.html': html(`<body><iframe id="written" src="gone.html"></iframe><script>
window.add = (id, src) => { const f = document.createElement('iframe'); f.id = id; f.src = src; f.onload = () => { f.dataset.loads = Number(f.dataset.loads || 0) + 1; }; document.body.append(f); };
window.ready = true;</script>`),
    'cmp/slow.html': html('<body>slow<script src="slow.js"></script>'),
    'cmp/slow.js': js(''),
    'cmp/quick.html': html('<body>quick'),
  });
  const text = async (id) => readable(await (await top.$(`#${id}`)).contentFrame());
  await page.evaluate(() => (window.held = { 'cmp/slow.html': [] }));
  const isHeld = (count) => page.waitForFunction((n) => window.held['cmp/slow.html'].length === n, {}, count);
  await top.evaluate(() => window.add('later', 'slow.html'));
  await isHeld(1);
  await top.evaluate(() => (document.getElementById('later').src = 'quick.html'));
  assert.equal(await until(() => text('later'), 'the later address'), 'quick');
  await top.evaluate(() => window.add('removed', 'slow.html'));
  await isHeld(2);
  await top.evaluate(() => document.getElementById('removed').remove());
  await wait(100);
  await page.evaluate(() => {
    for (const release of window.held['cmp/slow.html'].splice(0)) release();
  });
  await wait(200);
  assert.equal(await text('later'), 'quick');
  assert.equal(await top.$eval('#later', (frame) => frame.dataset.loads), '1');
  assert.ok(!(await page.evaluate(() => window.sent)).includes('cmp/slow.js'), 'nothing more is read for them');

  await top.evaluate(() => {
    window.add('missing', 'gone.html#x');
    window.add('outside', '../../secret.html');
  });
  for (const [id, name] of [
    ['written', 'cmp/gone.html'],
    ['missing', 'cmp/gone.html'],
    ['outside', 'secret.html'],
  ])
    assert.equal(await until(() => text(id), id), `${name}\nResource failed to load.`);
  const reported = () =>
    page.$$eval('.visualize-resource-failures code', (names) => names.map((name) => name.textContent));
  await until(async () => (await reported()).length === 2, 'the report');
  assert.deepEqual((await reported()).sort(), ['cmp/gone.html', 'secret.html']);

  await page.evaluate(() => window.cut(true));
  await top.evaluate(() => window.add('cut', 'quick.html'));
  await wait(200);
  assert.equal(await text('cut'), '');
  await page.evaluate(() => window.cut(false));
  assert.equal(await until(() => text('cut'), 'the frame cut off'), 'quick', 'it is read once the PC is back');
  assert.equal((await reported()).length, 2);
  assert.deepEqual(requested, []);
});

test('phone Visualize: scripts, modules and stylesheets a page adds by address are read from the PC', async (t) => {
  const { top, requested } = await show(
    t,
    {
      'cmp/index.html': html(`<body><p id="p">text</p><script>
window.ran = [];
const add = (tag, set) => { const e = document.createElement(tag); e.onload = () => ran.push('load ' + (e.src || e.href).split('/').pop()); e.onerror = () => ran.push('error'); set(e); document.head.append(e); };
add('script', (s) => { s.async = false; s.src = 'one.js'; });
add('script', (s) => { s.async = false; s.setAttribute('src', 'sub/two.js'); });
add('script', (s) => { s.src = 'sub/mod.js'; s.type = 'module'; });
add('link', (l) => { l.href = 'sub/theme.css'; l.rel = 'stylesheet'; });
add('script', (s) => { s.src = 'gone.js'; });
window.ready = true;</script>`),
      'cmp/one.js': js("ran.push('one')"),
      'cmp/sub/two.js': js("ran.push('two')"),
      'cmp/sub/mod.js': js("import { name } from './dep.js'; ran.push(name)"),
      'cmp/sub/dep.js': js("export const name = 'module'"),
      'cmp/sub/theme.css': ['text/css', '@import "base.css"; p{background:url(../dot.png)}'],
      'cmp/sub/base.css': ['text/css', 'p{color:rgb(4,5,6)}'],
      'cmp/dot.png': ['image/png', DOT],
    },
    { networkAllowed: false }
  );
  await until(() => top.evaluate(() => window.ran.length === 8), 'all of them');
  const ran = await top.evaluate(() => window.ran);
  assert.deepEqual([...ran].sort(), [
    'error',
    'load mod.js',
    'load one.js',
    'load theme.css',
    'load two.js',
    'module',
    'one',
    'two',
  ]);
  assert.ok(ran.indexOf('one') < ran.indexOf('two'), 'in the order they stand');
  const style = await top.$eval('#p', (p) => [getComputedStyle(p).color, getComputedStyle(p).backgroundImage]);
  assert.equal(style[0], 'rgb(4, 5, 6)');
  assert.match(style[1], /^url\("data:image\/png/);
  assert.deepEqual(requested, []);
});

test('phone Visualize: markup a script writes stands as it was written, its frames showing their files', async (t) => {
  const { top, requested } = await show(t, {
    'cmp/index.html': html(`<body><table><tbody id="rows"></tbody></table><div id="box"></div><script>
const written = \`<input value="<iframe src=a.html>"><p data-x='<iframe src="a.html">'></p><noscript><iframe src="a.html"></iframe></noscript><!--<iframe src=a.html>--><textarea><iframe src=a.html></textarea>\`;
window.differ = (make) => {
  const plain = document.implementation.createHTMLDocument('').createElement('div');
  plain.append(...document.importNode(new DOMParser().parseFromString('<body>' + written, 'text/html').body, true).childNodes);
  const read = (root) => ['value', 'data-x'].map((name) => root.querySelector('[' + name + ']').getAttribute(name)).concat(root.querySelector('textarea').textContent, root.querySelector('noscript').textContent.includes('srcdoc'));
  const element = document.body.appendChild(document.createElement('div'));
  make(element, written);
  return JSON.stringify(read(element)) === JSON.stringify(read(plain)) ? '' : element.innerHTML.slice(0, 600);
};
document.getElementById('rows').innerHTML = '<tr><td><iframe src=a.html#cell></iframe></td></tr>';
document.getElementById('box').innerHTML = '<template><iframe src="a.html#template"></iframe></template>';
document.getElementById('box').append(document.querySelector('#box template').content.cloneNode(true));
document.getElementById('box').insertAdjacentHTML('afterend', '<iframe src=a.html#after></iframe>');
window.ready = true;
</script>`),
    'cmp/a.html': NAMED('a'),
  });
  assert.deepEqual(await texts(top, 3), ['a #cell', 'a #template', 'a #after']);
  const differ = await top.evaluate(() => {
    const frame = '<iframe src="a.html#beside"></iframe>';
    return [
      window.differ((element, written) => {
        element.innerHTML = written;
      }),
      window.differ((element, written) => element.insertAdjacentHTML('beforeend', written)),
      window.differ((element, written) => {
        element.innerHTML = written + frame;
      }),
      window.differ((element, written) => element.insertAdjacentHTML('afterbegin', frame + written)),
    ];
  });
  assert.deepEqual(differ, ['', '', '', '']);
  assert.deepEqual((await texts(top, 5)).slice(3), ['a #beside', 'a #beside']);
  assert.deepEqual(requested, []);
});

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
