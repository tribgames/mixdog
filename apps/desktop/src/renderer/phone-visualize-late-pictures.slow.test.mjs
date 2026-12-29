import assert from 'node:assert/strict';
import test from 'node:test';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

// A paired PC whose picture and sound reads, and the rest of a long page, wait until the test lets them go.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { createRemotePageCache, readRemoteVisualizePane } from './remote-file-preview';
  import { remoteConnectionInterruptedError, REMOTE_CONNECTION_READY_EVENT, setRemoteConnectionState } from './remote-connection-state';
  import { VisualizePane } from './VisualizePane';
  import { applyVisualizeEvent } from './visualize-store';
  const encode = (text) => new TextEncoder().encode(text);
  const noise = async (width, height) => {
    const canvas = Object.assign(document.createElement('canvas'), { width, height });
    const context = canvas.getContext('2d');
    const image = context.createImageData(width, height);
    for (let at = 0; at < image.data.length; at += 65536) crypto.getRandomValues(image.data.subarray(at, at + 65536));
    context.putImageData(image, 0, 0);
    const blob = await new Promise((resolve) => canvas.toBlob(resolve));
    return { mime: 'image/png', width, height, bytes: new Uint8Array(await blob.arrayBuffer()) };
  };
  window.files = {};
  window.reads = [];
  window.held = [];
  window.reports = [];
  window.commands = [];
  window.addEventListener('message', (event) => { if (event.data?.report) window.reports.push(event.data); });
  const call = async (method, params) => {
    const page = window.files['page.html'];
    if (method === 'visualizePaneFile') {
      const { known, first, ranges } = params[3];
      const meta = { kind: 'html', mime: 'text/html', size: page.bytes.length, mtimeMs: 1, rel: 'page.html', contentId: page.version,
        version: page.version, assets: true };
      if (ranges) {
        const [[from, length]] = ranges;
        await new Promise((resolve) => window.held.push({ rel: 'rest', resolve }));
        return { ...meta, data: page.bytes.slice(from, from + length) };
      }
      if (known === page.version) return meta;
      const isLong = page.outline.length > 3 * first;
      return { ...meta, page: { token: 'mxp0n', parts: page.parts, ...(isLong ? { next: first } : {}) },
        data: isLong ? page.outline.slice(0, first) : page.outline };
    }
    if (method === 'visualizePaneAssets')
      return { data: new Uint8Array(), assets: params[3].map(({ rel }) => {
        if (!window.files[rel]) return { error: 'ENOENT' };
        const { bytes, ...file } = window.files[rel];
        return { ...file, size: bytes.length, mtimeMs: 1 };
      }) };
    const [, , rel, offset, length] = params;
    window.reads.push(rel);
    await new Promise((resolve, reject) => window.held.push({ rel, resolve, cut: () => reject(remoteConnectionInterruptedError()) }));
    if (!window.files[rel]) throw new Error('ENOENT');
    const { bytes, mime, version } = window.files[rel];
    return { data: bytes.slice(offset, offset + length), mime, offset, size: bytes.length, mtimeMs: 1, version };
  };
  window.settle = (rel, how) => {
    const [found] = window.held.splice(window.held.findIndex((read) => read.rel === rel), 1);
    found[how]();
  };
  window.connection = (state) => {
    setRemoteConnectionState(state);
    if (state === 'connected') window.dispatchEvent(new Event(REMOTE_CONNECTION_READY_EVENT));
  };
  const cache = createRemotePageCache(() => 'pairing');
  window.mixdogDesktop = {
    visualizeCommand: async (command) => { window.commands.push(command.action); return {}; },
    visualizePaneSource: (sessionId, tabId, index) => readRemoteVisualizePane(call, sessionId, tabId, index, undefined, cache),
  };
  // PART in the page is a large picture of its own, which the host leaves out of the text it sends.
  window.save = async (revision, html, pictures, networkAllowed = false) => {
    const [before, after] = html.split('PART');
    const { bytes: own } = await noise(120, 80);
    const body = after === undefined ? '' : btoa(Array.from(own, (byte) => String.fromCharCode(byte)).join(''));
    const parts = body ? [{ offset: encode(before).length, length: body.length, id: 'part' + revision, width: 120, height: 80 }] : [];
    window.files['page.html'] = { mime: 'text/html', version: 'live:' + revision, parts,
      bytes: encode(html.replace('PART', body)), outline: encode(html.replace('PART', 'mxp0n0z')) };
    for (const [name, width, height] of pictures) window.files[name] = { ...(await noise(width, height)), version: name + revision };
    window.files['tone.wav'] ??= { mime: 'audio/wav', bytes: new Uint8Array(20000), version: 'tone' };
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', active: 't1', tabs: [{ id: 't1', label: 'page.html', networkAllowed,
      revision, panes: [{ kind: 'html', label: 'page.html', target: 'page.html', url: '' }] }] } });
  };
  window.showPanel = () => {
    window.root = createRoot(document.querySelector('.workbench-side-section-body'));
    window.root.render(<VisualizePane sessionId="s1" active onClose={() => {}} />);
  };
`;

const pageHtml = (label) => `<!doctype html><body style="margin:0">
  <img id="one" src="one.png" style="display:block"><img id="two" src="two.png" style="display:block"><audio src="tone.wav"></audio>
  <p id="after" style="margin:0">${label}</p>
  <script>
    var one = document.getElementById('one');
    var loads = 0;
    one.onload = function () { loads += 1; };
    function report(when) {
      parent.postMessage({ report: when, label: '${label}', top: document.getElementById('after').getBoundingClientRect().top,
        complete: one.complete, width: one.naturalWidth, blob: /^blob:/.test(one.src), loads: loads }, '*');
    }
    document.addEventListener('DOMContentLoaded', function () {
      requestAnimationFrame(function () { requestAnimationFrame(function () { report('painted'); }); });
    });
    window.addEventListener('load', function () { report('load'); });
    one.decode().then(function () { report('decoded'); });
  </script>`;
const shownFrame = '.visualize-pane-content iframe:not(.visualize-frame-pending)';
const reports = (page) => page.evaluate(() => window.reports);
const reportOf = async (page, when, label) => {
  await page.waitForFunction(
    (name, text) => window.reports.some((item) => item.report === name && item.label === text),
    { timeout: 10_000 },
    when,
    label
  );
  return (await reports(page)).find((item) => item.report === when && item.label === label);
};

test('phone Visualize: a page is shown before its pictures arrive, holds their place, and a saved one replaces it with them in it', async (t) => {
  const { page } = await openPhone(t, HARNESS, 'phone-visualize-late-pictures', { relay: true });
  await page.evaluate(async (html) => {
    window.connection('connected');
    await window.save(0, html, [
      ['one.png', 300, 200],
      ['two.png', 200, 100],
    ]);
    window.showPanel();
  }, pageHtml('first'));
  const painted = await reportOf(page, 'painted', 'first');
  await page.waitForFunction((selector) => document.querySelector(selector)?.style.visibility === '', {}, shownFrame);
  assert.ok(painted.top >= 300, `the text stands below the pictures' place (${painted.top})`);
  assert.deepEqual(
    [painted.complete, painted.blob, painted.loads],
    [false, false, 0],
    'its script sees a picture still loading'
  );
  await wait(200);
  assert.deepEqual(
    (await reports(page)).map((item) => item.report),
    ['painted'],
    'neither the page nor the picture has loaded'
  );

  // The connection drops with a picture half way: it is read again once that is back.
  await page.evaluate(() => {
    window.connection('reconnecting');
    window.settle('one.png', 'cut');
  });
  await wait(50);
  assert.deepEqual((await page.evaluate(() => window.reads)).filter((rel) => rel === 'one.png').length, 1);
  await page.evaluate(() => window.connection('connected'));
  await page.waitForFunction(() => window.reads.filter((rel) => rel === 'one.png').length === 2);
  await page.evaluate(() => {
    for (const rel of ['one.png', 'two.png', 'tone.wav']) window.settle(rel, 'resolve');
  });
  const decoded = await reportOf(page, 'decoded', 'first');
  const loaded = await reportOf(page, 'load', 'first');
  assert.deepEqual([decoded.width, decoded.blob], [300, true]);
  assert.deepEqual([loaded.width, loaded.complete, loaded.loads, loaded.top], [300, true, 1, painted.top]);
  assert.deepEqual((await page.evaluate(() => window.reads)).sort(), ['one.png', 'one.png', 'tone.wav', 'two.png']);

  // Saved with another line and another second picture: the shown page stays until that picture is in the new one.
  await page.evaluate(async (html) => {
    window.reads = [];
    window.first = document.querySelector('.visualize-pane-content iframe');
    const one = window.files['one.png'];
    await window.save(1, html, [['two.png', 200, 100]]);
    window.files['one.png'] = one;
  }, pageHtml('second'));
  await reportOf(page, 'painted', 'second');
  await wait(300);
  assert.equal(await page.evaluate((selector) => document.querySelector(selector) === window.first, shownFrame), true);
  assert.deepEqual(await page.evaluate(() => window.reads), ['two.png'], 'what did not change is not read again');
  await page.evaluate(() => window.settle('two.png', 'resolve'));
  await page.waitForFunction(
    () => {
      const frames = document.querySelectorAll('.visualize-pane-content iframe');
      return frames.length === 1 && frames[0] !== window.first;
    },
    { timeout: 10_000 }
  );
  assert.equal((await reportOf(page, 'load', 'second')).width, 300);
});

const heavyPage = `<!doctype html><head><style>.a { background: url(back.png) } .b { background: center url("back.png") }</style></head>
  <body style="margin:0"><p class="a">a</p><p class="b">b</p><video poster="poster.png"></video>
  ${[1, 2, 3, 4, 5, 6].map((n) => `<img id="p${n}" src="p${n}.png" style="display:block;height:4000px">`).join('')}
  ${['complete', 'decode', 'onload', 'canvas'].map((n) => `<img id="${n}" src="${n}.png" style="display:block;height:4000px">`).join('')}
  <script>
    var asked = {};
    var by = function (id) { return document.getElementById(id); };
    addEventListener('load', function () { asked.load = true; });
    function askAll() {
      (function poll() { if (by('complete').complete) asked.complete = by('complete').naturalWidth; else setTimeout(poll, 20); })();
      by('decode').decode().then(function () { asked.decode = by('decode').naturalWidth; });
      by('onload').onload = function () { asked.onload = (asked.onload || 0) + this.naturalWidth; };
      (function draw() {
        var context = document.createElement('canvas').getContext('2d');
        context.drawImage(by('canvas'), 0, 0);
        if (context.getImageData(5, 5, 1, 1).data[3]) asked.canvas = by('canvas').naturalWidth; else setTimeout(draw, 20);
      })();
    }
    addEventListener('message', function (event) {
      if (event.data.go) document.getElementById(event.data.go).scrollIntoView();
      if (event.data.askAll) askAll();
      if (!event.data.ask) return;
      var back = ['.a', '.b'].map(function (one) { return /^url\\("blob:/.test(getComputedStyle(document.querySelector(one)).backgroundImage); });
      parent.postMessage({ report: 'state', label: event.data.ask, back: back, poster: /^blob:/.test(document.querySelector('video').poster),
        asked: asked, here: Array.from(document.images, function (one) { return /^blob:/.test(one.src) && one.naturalWidth > 0; }) }, '*');
    });
    (async function () {
      var reply = await fetch('model.glb');
      var body = new Uint8Array(await reply.arrayBuffer());
      parent.postMessage({ report: 'model', label: reply.headers.get('content-length'), marks: [body.length, body[0], body[9000000], body[body.length - 1]] }, '*');
    })();
  </script>`;

test('phone Visualize: a page larger than the phone may hold shows all of it, a picture once it is near the screen or a script asks for it, and keeps it', async (t) => {
  const { page } = await openPhone(t, HARNESS, 'phone-visualize-late-pictures', { relay: true });
  await page.evaluate(async (html) => {
    window.connection('connected');
    setInterval(() => {
      for (const { resolve } of window.held.splice(0)) resolve();
    }, 10);
    const model = new Uint8Array(12_000_000);
    model[0] = model[9_000_000] = model[11_999_999] = 7;
    window.files['model.glb'] = { mime: 'model/gltf-binary', bytes: model, version: 'model' };
    const large = [1, 2, 3, 4, 5, 6].map((n) => [`p${n}.png`, 1300, 1000]);
    await window.save(0, html, [
      ['back.png', 120, 80],
      ['poster.png', 120, 80],
      ...large,
      ...['complete', 'decode', 'onload', 'canvas'].map((name) => [`${name}.png`, 200, 100]),
    ]);
    window.showPanel();
  }, heavyPage);
  const model = await reportOf(page, 'model', '12000000');
  assert.deepEqual(model.marks, [12_000_000, 7, 7, 7]);
  const state = async (label, isReady) => {
    for (let tries = 0; ; tries += 1) {
      await page.evaluate(
        (name, selector) => document.querySelector(selector).contentWindow.postMessage({ ask: name }, '*'),
        `${label}${tries}`,
        shownFrame
      );
      const found = await reportOf(page, 'state', `${label}${tries}`);
      if (isReady(found) || tries === 50) return found;
      await wait(100);
    }
  };
  const first = await state('first', ({ here, poster, back }) => here[2] && poster && back[1]);
  assert.deepEqual([first.back, first.poster], [[true, true], true]);
  assert.deepEqual(first.here, [...Array(3).fill(true), ...Array(7).fill(false)], 'those read at once, and no other');
  assert.equal(first.asked.load, true, 'the page has loaded without the others');
  assert.equal((await page.evaluate(() => window.reads)).filter((rel) => rel === 'back.png').length, 1);

  const tell = (message) =>
    page.evaluate(
      (told, selector) => document.querySelector(selector).contentWindow.postMessage(told, '*'),
      message,
      shownFrame
    );
  const go = (id) => tell({ go: id });
  await go('p6');
  assert.equal((await state('last', ({ here }) => here[5])).here[5], true);
  await go('p1');
  await tell({ askAll: true });
  const all = await state('asked', ({ asked }) =>
    ['complete', 'decode', 'onload', 'canvas'].every((way) => asked[way])
  );
  assert.deepEqual(all.asked, { load: true, complete: 200, decode: 200, onload: 200, canvas: 200 });
  await wait(300);
  assert.deepEqual(
    (await state('kept', () => true)).here.slice(5),
    Array(5).fill(true),
    'they stay far from the screen'
  );
});

// Its script hands every address it can read to every place a picture is shown from, while the read is out and once it failed.
const spreadingPage = `<!doctype html><body><img id="one" src="shots/one.png"><img id="part" src="data:image/png;base64,PART">
  <audio id="tone" src="tone.wav"></audio>
  <script>
    function spread(at) {
      if (!at) return;
      new Image().src = at;
      new Audio(at);
      var box = document.body.appendChild(document.createElement('div'));
      box.style.background = 'url("' + at + '")';
      box.innerHTML = '<img src="' + at + '"><img srcset="' + at + ' 1x"><video src="' + at + '" poster="' + at + '"></video>';
    }
    function watch(element) {
      element.addEventListener('error', function () {
        parent.postMessage({ report: 'error', label: element.id, width: element.naturalWidth }, '*');
        spread(element.src);
        spread(element.currentSrc);
      });
      spread(element.src);
    }
    ['one', 'part', 'tone'].forEach(function (id) { watch(document.getElementById(id)); });
    var scripted = document.body.appendChild(new Image());
    scripted.id = 'scripted';
    watch(scripted);
    scripted.src = 'shots/gone.png';
  </script>`;

/** The addresses `page` asks a server for from now on, its frame's document aside. */
function serverRequests(page) {
  const requested = new Set();
  page.on('request', (request) => {
    const url = request.url();
    if (/^https?:/.test(url) && new URL(url).pathname !== '/preview-frame') requested.add(url);
  });
  return requested;
}

for (const networkAllowed of [false, true])
  test(`phone Visualize: a picture or sound that cannot be read shows broken and asks no server, outside network ${networkAllowed ? 'allowed' : 'refused'}`, async (t) => {
    const { page } = await openPhone(t, HARNESS, 'phone-visualize-late-pictures', { relay: true });
    const requested = serverRequests(page);
    const save = (revision, label) =>
      page.evaluate(
        async (number, html, allowed) => {
          window.reads = [];
          const pictures = [
            ['shots/one.png', 300, 200],
            ['shots/gone.png', 60, 40],
          ];
          await window.save(number, html, pictures, allowed);
        },
        revision,
        `${spreadingPage}<p>${label}</p>`,
        networkAllowed
      );
    const asked = () =>
      page.waitForFunction(() =>
        ['shots/one.png', 'page.html', 'tone.wav', 'shots/gone.png'].every((rel) => window.reads.includes(rel))
      );
    await page.evaluate(() => window.connection('connected'));
    await save(0, 'first');
    await page.evaluate(() => window.showPanel());
    await asked();
    // Deleted, or saved again, while its reads are out.
    await page.evaluate(() => {
      delete window.files['shots/one.png'];
      delete window.files['shots/gone.png'];
      delete window.files['tone.wav'];
      window.files['page.html'] = { ...window.files['page.html'], version: 'edited' };
      for (const { resolve } of window.held.splice(0)) resolve();
    });
    for (const label of ['one', 'part', 'tone', 'scripted'])
      assert.ok(!(await reportOf(page, 'error', label)).width, `${label} is a broken picture`);
    await wait(300);
    assert.deepEqual([...requested], []);
    await page.waitForFunction(() => document.querySelectorAll('.visualize-resource-failures li').length === 4);
    assert.deepEqual(
      (await page.$$eval('.visualize-resource-failures code', (names) => names.map((name) => name.textContent))).sort(),
      ['page.html', 'shots/gone.png', 'shots/one.png', 'tone.wav'],
      'the panel names what is missing'
    );

    // The connection goes with its reads out, then the tab.
    await save(1, 'second');
    await asked();
    await page.evaluate(() => {
      window.connection('reconnecting');
      for (const { cut } of window.held.splice(0)) cut();
    });
    await wait(300);
    await page.evaluate(() => window.root.unmount());
    await wait(300);
    assert.deepEqual([...requested], []);
    assert.deepEqual(await page.evaluate(() => window.commands.filter((action) => action === 'blocked')), []);
  });

// Every form names a file that is not there (`gone-<form>`), and most of them an outside address too.
const missingPage = `<!doctype html><head>
  <style>@import "gone-import-string.css"; @import url(gone-import-url.css);
    @font-face { font-family: gone; src: url(gone-font.woff2) format('woff2'), url("gone-font.woff"); }
    body { font-family: gone; } #a { background: url(gone-css.png), url(https://cdn.test/css.png); }</style>
  <link rel="stylesheet" href="gone-link.css"><link rel="preload" as="image" href="gone-preload.png">
  </head><body><p id="a" style="border-image-source: url('gone-style.png')">text</p>
  <img src="gone-src.png"><img src="https://cdn.test/src.png">
  <img srcset="gone-srcset.png 1x"><picture><source srcset="gone-picture.png"><img></picture>
  <video src="gone-video.mp4" poster="gone-poster.png"></video><audio preload="auto"><source src="gone-source.wav"></audio>
  <input type="image" src="gone-input.png"><table background="gone-background.png"><tr><td>x</table>
  <svg width="9" height="9"><use href="gone-use.svg#x"/><use xlink:href="gone-xlink.svg#x"/><image href="gone-image.png" width="5" height="5"/>
    <rect width="5" height="5" mask="url(gone-mask.svg#x)"/></svg>
  <script src="gone-script.js" onerror="window.refused = 1"></script><script defer src="gone-defer.js"></script>
  <script type="module">import './gone-module.js';</script>
  <iframe src="gone-frame.html"></iframe><iframe srcdoc="<img src='gone-srcdoc.png'>"></iframe>
  <a id="link" href="next.html">next</a>
  <script>addEventListener('load', function () { setTimeout(function () {
    parent.postMessage({ report: 'links', label: document.getElementById('link').getAttribute('href') + ' ' + window.refused }, '*');
  }, 500); });</script>`;

for (const networkAllowed of [false, true])
  test(`phone Visualize: a file missing from a page is asked of no server in any form, outside network ${networkAllowed ? 'allowed' : 'refused'}`, async (t) => {
    const { page } = await openPhone(t, HARNESS, 'phone-visualize-late-pictures', { relay: true });
    const requested = serverRequests(page);
    await page.evaluate(
      async (html, allowed) => {
        window.connection('connected');
        setInterval(() => {
          for (const { resolve } of window.held.splice(0)) resolve();
        }, 10);
        await window.save(0, html, [], allowed);
        window.showPanel();
      },
      missingPage,
      networkAllowed
    );
    await page.waitForFunction(() => window.reports.some((item) => item.report === 'links'), { timeout: 10_000 });
    assert.deepEqual(
      [...requested].sort(),
      networkAllowed ? ['https://cdn.test/css.png', 'https://cdn.test/src.png'] : []
    );
    assert.equal((await reports(page)).at(-1).label, 'next.html 1', 'a link stays; a missing script says it failed');
  });
