import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import {
  PAGE_FETCH_MAX_INFLIGHT,
  PAGE_FETCH_REQUEST,
  PAGE_FETCH_RESPONSE,
  PAGE_OBJECT_URL_LIMIT,
  pageFetchBridgeScript,
  servePageFetches,
  withPageFetchBridge,
} from './page-fetch-bridge.ts';
import { PAGE_FETCH_CANCEL } from './page-frame-bridge.ts';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

function page() {
  const dom = new JSDOM('<!doctype html><body><iframe></iframe></body>', { runScripts: 'outside-only' });
  const frame = dom.window.document.querySelector('iframe');
  return { dom, frame, inner: frame.contentWindow };
}

test("the parent answers the frame's requests with the fetcher, transferring the bytes", async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const posted = [];
  inner.postMessage = (message, target, transfer) => posted.push([message, target, transfer]);
  const asked = [];
  const stop = servePageFetches(frame, async (reference) => {
    asked.push(reference);
    if (reference === '/site/data.json')
      return { bytes: new TextEncoder().encode('{"n":1}'), mime: 'application/json' };
    throw new Error('The page may only read its own project files.');
  });
  const send = (data, source = inner) =>
    dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source }));
  send({ type: PAGE_FETCH_REQUEST, id: 1, reference: '/site/data.json' });
  // A request from anything but the frame (another window, the app) is ignored.
  send({ type: PAGE_FETCH_REQUEST, id: 2, reference: '/site/data.json' }, dom.window);
  await tick();
  assert.deepEqual(asked, ['/site/data.json']);
  const [[reply, target, transfer]] = posted;
  assert.equal(target, '*');
  assert.deepEqual(
    { ...reply, body: undefined },
    { type: PAGE_FETCH_RESPONSE, id: 1, ok: true, status: 200, mime: 'application/json', body: undefined }
  );
  assert.equal(new TextDecoder().decode(reply.body), '{"n":1}');
  assert.deepEqual(transfer, [reply.body]);

  // A path the fetcher refuses (escape, outside URL, host refusal) answers 404;
  // a malformed request 400; nothing reaches the fetcher for those.
  send({ type: PAGE_FETCH_REQUEST, id: 3, reference: '/../secret.txt' });
  send({ type: PAGE_FETCH_REQUEST, id: 4, reference: 7 });
  send({ type: PAGE_FETCH_REQUEST, id: 5, reference: 'x'.repeat(5000) });
  send({ type: PAGE_FETCH_REQUEST, id: '6', reference: '/a' });
  await tick();
  assert.deepEqual(
    posted.slice(1).map(([message]) => [message.id, message.ok, message.status]),
    [
      [4, false, 400],
      [5, false, 400],
      [3, false, 404],
    ]
  );
  assert.deepEqual(asked, ['/site/data.json', '/../secret.txt']);

  // After cleanup nothing is served.
  stop();
  send({ type: PAGE_FETCH_REQUEST, id: 7, reference: '/site/data.json' });
  await tick();
  assert.equal(posted.length, 4);
});

test('a request past the cap waits for a slot and is then served, never refused', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const posted = [];
  const failures = [];
  inner.postMessage = (message) => posted.push(message);
  const waiting = [];
  servePageFetches(
    frame,
    () => new Promise((resolve) => waiting.push(resolve)),
    (failure) => failures.push(failure)
  );
  const send = (data) => dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source: inner }));
  for (let id = 1; id <= PAGE_FETCH_MAX_INFLIGHT + 1; id += 1)
    send({ type: PAGE_FETCH_REQUEST, id, reference: `/f${id}` });
  assert.deepEqual(posted, []);
  assert.equal(waiting.length, PAGE_FETCH_MAX_INFLIGHT);
  waiting[0]({ bytes: new Uint8Array([1]), mime: 'text/plain' });
  await tick();
  assert.equal(waiting.length, PAGE_FETCH_MAX_INFLIGHT + 1, 'the waiting request starts when a slot frees');
  waiting[PAGE_FETCH_MAX_INFLIGHT]({ bytes: new Uint8Array([2]), mime: 'text/plain' });
  await tick();
  assert.deepEqual(
    posted.map((message) => [message.id, message.status]),
    [
      [1, 200],
      [PAGE_FETCH_MAX_INFLIGHT + 1, 200],
    ]
  );
  assert.deepEqual(failures, []);
});

test('servePageFetches deduplicates identical (reference, reason) failures at the source', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  inner.postMessage = () => {};
  const failures = [];
  let calls = 0;
  const stop = servePageFetches(
    frame,
    async (reference) => {
      calls += 1;
      if (reference === '/empty') throw '';
      if (calls <= 2) throw new Error('ENOENT');
      throw new Error('EACCES');
    },
    (failure) => failures.push(failure)
  );
  const send = (data) => dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source: inner }));
  send({ type: PAGE_FETCH_REQUEST, id: 1, reference: '/site/missing.json' });
  send({ type: PAGE_FETCH_REQUEST, id: 2, reference: '/site/missing.json' });
  send({ type: PAGE_FETCH_REQUEST, id: 3, reference: '/site/missing.json' });
  send({ type: PAGE_FETCH_REQUEST, id: 4, reference: '/empty' });
  send({ type: PAGE_FETCH_REQUEST, id: 5, reference: '/empty' });
  await tick();
  stop();
  assert.deepEqual(failures, [
    { reference: 'site/missing.json', reason: 'ENOENT' },
    { reference: 'site/missing.json', reason: 'EACCES' },
    { reference: 'empty', reason: 'Resource failed to load.' },
  ]);
});

test('servePageFetches normalizes percent-encoded and leading-slash references for dedupe', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  inner.postMessage = () => {};
  const failures = [];
  const stop = servePageFetches(
    frame,
    async () => {
      throw new Error('ENOENT');
    },
    (failure) => failures.push(failure)
  );
  const send = (data) => dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source: inner }));
  send({ type: PAGE_FETCH_REQUEST, id: 1, reference: '/site/photo%20(1).png' });
  send({ type: PAGE_FETCH_REQUEST, id: 2, reference: 'site/photo (1).png' });
  await tick();
  stop();
  assert.deepEqual(failures, [{ reference: 'site/photo (1).png', reason: 'ENOENT' }]);
});

test('a frame of the page is built for it; one that cannot be says so itself, one gone ends its build', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const posted = [];
  inner.postMessage = (message) => posted.push(message);
  const asked = [];
  const own = [];
  const failures = [];
  let answer;
  const stop = servePageFetches(
    frame,
    async () => {
      throw new Error('Not a build.');
    },
    (failure) => own.push(failure),
    {
      build: (reference, as, signal) => {
        asked.push([reference, as, signal]);
        return answer(signal);
      },
      onFrameFailure: (failure) => failures.push(failure),
    }
  );
  const send = (data) => dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source: inner }));
  const ask = async (id, reference, as = 'frame') => {
    send({ type: PAGE_FETCH_REQUEST, id, reference, as });
    await tick();
    return posted.find((message) => message.id === id);
  };
  const text = (message) => new TextDecoder().decode(message.body);

  const gone = { reference: 'site/gone.css', reason: 'ENOENT' };
  answer = async () => ({ bytes: new TextEncoder().encode('<p>built'), mime: 'text/html', failures: [gone] });
  const built = await ask(1, '/site/a.html?x=1#y');
  assert.deepEqual([built.ok, built.mime, text(built)], [true, 'text/html', '<p>built']);
  assert.deepEqual(asked[0].slice(0, 2), ['/site/a.html?x=1#y', 'frame']);

  answer = async () => {
    throw new Error('No <b> here & now');
  };
  const refused = await ask(2, '/site/b%20c.html#y');
  assert.equal(refused.ok, false);
  assert.match(text(refused), /<b>site\/b c\.html<\/b><br>Resource failed to load\.$/, 'the page hears no reason');
  assert.equal((await ask(3, '/site/theme.css', 'style')).body, undefined);
  assert.deepEqual(failures, [gone, { reference: 'site/b c.html', reason: 'No <b> here & now' }]);
  assert.deepEqual(own, [{ reference: 'site/theme.css', reason: 'No <b> here & now' }]);

  answer = (signal) => new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
  assert.equal(await ask(4, '/site/slow.html'), undefined);
  send({ type: PAGE_FETCH_CANCEL, id: 4 });
  await tick();
  assert.equal(posted.at(-1).id, 4, 'its place is free again');
  assert.equal(failures.length, 2, 'and nobody is told');

  answer = () => new Promise(() => {});
  await ask(5, '/site/open.html');
  stop();
  assert.equal(asked.at(-1)[2].aborted, true, 'a page that is gone ends what is built for it');
});

test('in the page, media queued behind max in-flight fetches waits for a slot and ends in load or reported failure', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const blobs = [];
  inner.URL.createObjectURL = (blob) => {
    blobs.push(blob.type);
    return `blob:page/${blobs.length}`;
  };
  inner.fetch = async () => new Response('live', { status: 200 });
  inner.Response = Response;
  // Wire page <-> parent postMessage in both directions.
  const replies = [];
  inner.postMessage = (message) => {
    replies.push(message);
    inner.dispatchEvent(new inner.MessageEvent('message', { data: message, source: dom.window }));
  };
  dom.window.postMessage = (message) => {
    dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data: message, source: inner }));
  };
  const pendingFetches = [];
  const failures = [];
  const stop = servePageFetches(
    frame,
    (reference) => {
      if (reference === '/site/ok.png') {
        return Promise.resolve({ bytes: new Uint8Array([1, 2, 3]), mime: 'image/png' });
      }
      if (reference === '/site/missing.png') {
        return Promise.reject(new Error('ENOENT'));
      }
      return new Promise((resolve) => {
        pendingFetches.push(() => resolve({ bytes: new TextEncoder().encode('ok'), mime: 'text/plain' }));
      });
    },
    (failure) => failures.push(failure)
  );
  inner.eval(pageFetchBridgeScript('site/index.html'));

  try {
    const fetchPromises = Array.from({ length: PAGE_FETCH_MAX_INFLIGHT }, (_, i) => inner.fetch(`f${i}.txt`));
    assert.equal(pendingFetches.length, PAGE_FETCH_MAX_INFLIGHT);

    const okImg = new inner.Image();
    okImg.src = 'ok.png';
    const missingImg = new inner.Image();
    missingImg.src = 'missing.png';
    await tick();

    assert.equal(
      replies.some((reply) => reply.status === 429),
      false,
      'queued media must wait for a slot instead of receiving 429'
    );
    assert.deepEqual(failures, []);

    for (const resolve of pendingFetches) resolve();
    const responses = await Promise.all(fetchPromises);
    await tick();
    await tick();

    assert.ok(responses.every((res) => res.status === 200));
    assert.equal(okImg.getAttribute('src'), 'blob:page/1', 'queued media loads once a slot opens');
    assert.equal(missingImg.getAttribute('src'), 'data:,', 'its own address would be asked of the app’s server');
    assert.deepEqual(failures, [{ reference: 'site/missing.png', reason: 'ENOENT' }]);
    assert.equal(
      replies.some((reply) => reply.status === 429),
      false
    );
  } finally {
    stop();
  }
});

/** Runs the in-page script in a frame whose parent records what it posts. */
function bridgedFrame(pagePath) {
  const { dom, inner } = page();
  const toParent = [];
  // Plain copies: the page's objects belong to the frame's realm.
  dom.window.postMessage = (message) => toParent.push(JSON.parse(JSON.stringify(message)));
  const realFetches = [];
  inner.fetch = async (input) => {
    realFetches.push(String(input));
    return new Response('live', { status: 200 });
  };
  inner.Response = Response;
  inner.eval(pageFetchBridgeScript(pagePath));
  const answer = (data) =>
    inner.dispatchEvent(
      new inner.MessageEvent('message', { data: { type: PAGE_FETCH_RESPONSE, ...data }, source: dom.window })
    );
  return { dom, inner, toParent, realFetches, answer };
}

test('in the page, fetch of a project file goes to the parent and resolves against the page', async () => {
  const { inner, toParent, realFetches, answer } = bridgedFrame('site/index.html');
  const loading = inner.fetch('data/x.json');
  assert.deepEqual(toParent, [{ type: PAGE_FETCH_REQUEST, id: 1, reference: '/site/data/x.json' }]);
  answer({ id: 1, ok: true, status: 200, mime: 'application/json', body: new TextEncoder().encode('{"n":2}').buffer });
  const response = await loading;
  assert.equal(response.status, 200);
  assert.equal(response.headers.get('content-type'), 'application/json');
  assert.deepEqual(await response.json(), { n: 2 });
  // Root-relative and a refusal.
  const missing = inner.fetch('/other.bin');
  assert.equal(toParent[1].reference, '/other.bin');
  answer({ id: 2, ok: false, status: 404 });
  assert.equal((await missing).status, 404);
  // Writes are refused locally.
  assert.equal((await inner.fetch('data/x.json', { method: 'POST' })).status, 405);
  // Outside URLs go straight to the real fetch (the frame's CSP allows https).
  assert.equal((await inner.fetch('https://api.test/v1')).status, 200);
  assert.deepEqual(realFetches, ['https://api.test/v1']);
  assert.equal(toParent.length, 2, 'nothing about an outside request reaches the app');
});

test('in the page, an aborted fetch rejects and a late answer is ignored', async () => {
  const { inner, toParent, answer } = bridgedFrame('index.html');
  const before = new inner.AbortController();
  before.abort();
  await assert.rejects(inner.fetch('data.json', { signal: before.signal }), (error) => error.name === 'AbortError');
  assert.deepEqual(toParent, [], 'an already-aborted fetch asks the parent nothing');

  const during = new inner.AbortController();
  const loading = inner.fetch('data.json', { signal: during.signal });
  assert.equal(toParent.length, 1);
  during.abort();
  await assert.rejects(loading, (error) => error.name === 'AbortError');
  answer({
    id: toParent[0].id,
    ok: true,
    status: 200,
    mime: 'text/plain',
    body: new TextEncoder().encode('stale').buffer,
  });

  const fresh = inner.fetch('data.json');
  answer({
    id: toParent[1].id,
    ok: true,
    status: 200,
    mime: 'text/plain',
    body: new TextEncoder().encode('fresh').buffer,
  });
  assert.equal(await (await fresh).text(), 'fresh');
});

test('in the page, XHR of a project file is answered with text, json or bytes', async () => {
  const { inner, toParent, answer } = bridgedFrame('index.html');
  const xhr = new inner.XMLHttpRequest();
  const seen = [];
  xhr.onreadystatechange = () => seen.push(xhr.readyState);
  const loaded = new Promise((resolve) => {
    xhr.onload = resolve;
  });
  xhr.open('GET', 'notes.txt');
  xhr.setRequestHeader('X-Test', '1');
  xhr.send();
  assert.deepEqual(toParent, [{ type: PAGE_FETCH_REQUEST, id: 1, reference: '/notes.txt' }]);
  answer({ id: 1, ok: true, status: 200, mime: 'text/plain', body: new TextEncoder().encode('hello').buffer });
  await loaded;
  assert.deepEqual([xhr.status, xhr.responseText, xhr.getResponseHeader('Content-Type')], [200, 'hello', 'text/plain']);
  assert.deepEqual(seen, [1, 4]);

  const json = new inner.XMLHttpRequest();
  json.responseType = 'json';
  const done = new Promise((resolve) => json.addEventListener('load', resolve));
  json.open('GET', 'd.json');
  json.send();
  answer({ id: 2, ok: true, status: 200, mime: 'application/json', body: new TextEncoder().encode('[1,2]').buffer });
  await done;
  assert.equal(JSON.stringify(json.response), '[1,2]');

  const failed = new inner.XMLHttpRequest();
  const error = new Promise((resolve) => failed.addEventListener('error', resolve));
  failed.open('GET', 'gone.bin');
  failed.send();
  answer({ id: 3, ok: false, status: 404 });
  await error;
  assert.equal(failed.status, 404);
});

test('in the page, aborting an XHR fires abort and ignores the late reply', async () => {
  const { inner, toParent, answer } = bridgedFrame('index.html');
  const xhr = new inner.XMLHttpRequest();
  const events = [];
  for (const type of ['readystatechange', 'load', 'error', 'abort', 'loadend'])
    xhr.addEventListener(type, () => events.push(`${type}:${xhr.readyState}`));
  xhr.open('GET', 'a.txt');
  xhr.send();
  xhr.abort();
  assert.deepEqual(events, ['readystatechange:1', 'readystatechange:4', 'abort:4', 'loadend:4']);
  assert.deepEqual([xhr.readyState, xhr.status, xhr.responseText], [0, 0, '']);
  answer({
    id: toParent[0].id,
    ok: true,
    status: 200,
    mime: 'text/plain',
    body: new TextEncoder().encode('late').buffer,
  });
  await tick();
  assert.equal(events.length, 4, 'a late reply fires nothing');
  assert.deepEqual([xhr.readyState, xhr.status, xhr.responseText], [0, 0, '']);
});

test('in the page, re-opening an XHR ignores the old reply and applies the new one', async () => {
  const { inner, toParent, answer } = bridgedFrame('index.html');
  const xhr = new inner.XMLHttpRequest();
  const loads = [];
  xhr.addEventListener('load', () => loads.push(xhr.responseText));
  xhr.open('GET', 'old.txt');
  xhr.send();
  xhr.open('GET', 'new.txt');
  xhr.send();
  const [oldRequest, newRequest] = toParent;
  answer({
    id: oldRequest.id,
    ok: true,
    status: 200,
    mime: 'text/plain',
    body: new TextEncoder().encode('old').buffer,
  });
  await tick();
  assert.deepEqual(loads, []);
  assert.equal(xhr.readyState, 1);
  answer({
    id: newRequest.id,
    ok: true,
    status: 200,
    mime: 'text/plain',
    body: new TextEncoder().encode('new').buffer,
  });
  await tick();
  assert.deepEqual(loads, ['new']);
  assert.equal(xhr.readyState, 4);
});

test('in the page, images and sounds a script loads read project files through the parent once', async () => {
  const { inner, toParent, answer } = bridgedFrame('game/index.html');
  const blobs = [];
  inner.URL.createObjectURL = (blob) => {
    blobs.push(blob.type);
    return `blob:page/${blobs.length}`;
  };
  const sprite = new inner.Image();
  sprite.src = 'img/hero.png';
  const again = new inner.Image();
  again.src = 'img/hero.png';
  const sound = new inner.Audio('sfx/hit.wav');
  assert.ok(sound instanceof inner.Audio && sound instanceof inner.HTMLAudioElement);
  assert.deepEqual(
    toParent.map((message) => message.reference),
    ['/game/img/hero.png', '/game/sfx/hit.wav'],
    'one read per file'
  );
  answer({ id: toParent[0].id, ok: true, status: 200, mime: 'image/png', body: new Uint8Array([1]).buffer });
  answer({ id: toParent[1].id, ok: false, status: 404 });
  await tick();
  assert.equal(sprite.getAttribute('src'), 'blob:page/1');
  assert.equal(again.getAttribute('src'), 'blob:page/1');
  assert.deepEqual(blobs, ['image/png']);
  assert.equal(sound.getAttribute('src'), 'data:,', 'a refused file is broken, its address asked of no server');
  // Outside addresses are set as they are.
  const outside = new inner.Image();
  outside.src = 'https://cdn.test/a.png';
  assert.equal(outside.getAttribute('src'), 'https://cdn.test/a.png');
  assert.equal(toParent.length, 2);
});

/** A bridged page whose blob addresses are numbered in creation order; `load` answers the read it causes. */
function blobPage() {
  const { inner, toParent, answer } = bridgedFrame('g/index.html');
  const created = [];
  const revoked = [];
  inner.URL.createObjectURL = () => {
    created.push(`blob:page/${created.length + 1}`);
    return created.at(-1);
  };
  inner.URL.revokeObjectURL = (url) => revoked.push(url);
  const answerRead = (id) => answer({ id, ok: true, status: 200, mime: 'image/png', body: new Uint8Array([1]).buffer });
  const load = async (name, element = new inner.Image()) => {
    const asked = toParent.length;
    element.src = name;
    if (toParent.length > asked) answerRead(toParent.at(-1).id);
    await tick();
    return element;
  };
  return { inner, toParent, created, revoked, answerRead, load };
}

test('in the page, blob addresses past the limit are released least recently used first, and all on pagehide', async () => {
  const { inner, toParent, created, revoked, load } = blobPage();
  for (let index = 0; index < PAGE_OBJECT_URL_LIMIT; index += 1) await load(`${index}.png`);
  assert.deepEqual(revoked, []);
  const reused = await load('0.png');
  assert.equal(reused.getAttribute('src'), 'blob:page/1', 'a repeated file reuses its address');
  assert.equal(toParent.length, PAGE_OBJECT_URL_LIMIT);
  await load('extra.png');
  assert.deepEqual(revoked, ['blob:page/2'], 'the least recently used address goes, not the one just reused');
  inner.dispatchEvent(new inner.Event('pagehide'));
  assert.deepEqual([...revoked].sort(), [...created].sort(), 'every address is released when the page goes');
});

test('in the page, an address a connected image or video shows is kept past the limit', async () => {
  const { inner, revoked, load } = blobPage();
  const image = inner.document.createElement('img');
  inner.document.body.append(image);
  await load('shown.png', image);
  const video = inner.document.createElement('video');
  video.preload = 'none';
  inner.document.body.append(video);
  await load('clip.mp4', video);
  for (let index = 0; index < PAGE_OBJECT_URL_LIMIT; index += 1) await load(`${index}.png`);
  assert.deepEqual([image.getAttribute('src'), video.getAttribute('src')], ['blob:page/1', 'blob:page/2']);
  assert.deepEqual(revoked, ['blob:page/3', 'blob:page/4'], 'unshown addresses go in their place');
});

test('in the page, cached files given out in the same turn as new reads never reach an element revoked', async () => {
  const { inner, toParent, revoked, answerRead, load } = blobPage();
  for (let index = 0; index < PAGE_OBJECT_URL_LIMIT; index += 1) await load(`${index}.png`);
  const asked = toParent.length;
  const again = Array.from({ length: PAGE_OBJECT_URL_LIMIT }, (_, index) => {
    const image = new inner.Image();
    image.src = `${index}.png`;
    return image;
  });
  for (let index = 0; index < 10; index += 1) new inner.Image().src = `new-${index}.png`;
  await tick();
  const given = again.map((image) => image.getAttribute('src'));
  assert.ok(
    given.every((src) => src.startsWith('blob:') && !revoked.includes(src)),
    'each re-adopted image has a live address'
  );
  for (let read = asked; read < toParent.length; read += 1) {
    answerRead(toParent[read].id);
    await tick();
  }
  assert.equal(toParent.length, asked + 10);
  assert.equal(revoked.length, 10, 'the limit still holds once the new files arrive');
});

test('in the page, images in markup a script writes read project files through the parent', async () => {
  const { inner, toParent, answer } = bridgedFrame('compare/index.html');
  inner.URL.createObjectURL = () => 'blob:page/1';
  inner.document.body.innerHTML = '<div><img alt="" src="before/a.png"><img alt="" src="https://cdn.test/b.png"></div>';
  const written = inner.document.createElement('img');
  written.setAttribute('src', 'before/a.png');
  inner.document.body.append(written);
  await tick();
  assert.deepEqual(
    toParent.map((message) => message.reference),
    ['/compare/before/a.png'],
    'one read for the file, none for the outside address'
  );
  answer({ id: toParent[0].id, ok: true, status: 200, mime: 'image/png', body: new Uint8Array([1]).buffer });
  await tick();
  const [inMarkup, outside] = inner.document.querySelectorAll('div img');
  assert.equal(inMarkup.getAttribute('src'), 'blob:page/1');
  assert.equal(written.getAttribute('src'), 'blob:page/1');
  assert.equal(outside.getAttribute('src'), 'https://cdn.test/b.png');
  await tick();
  assert.equal(toParent.length, 1, 'the address it was given is not read again');
  // A render that writes the same address again keeps the image.
  written.setAttribute('src', 'before/a.png');
  await tick();
  assert.equal(written.getAttribute('src'), 'blob:page/1');
  assert.equal(toParent.length, 1);
});

test('in the page, many images wait their turn and leave room for the page own fetches', async () => {
  const { inner, toParent, answer } = bridgedFrame('gallery/index.html');
  inner.URL.createObjectURL = (blob) => `blob:page/${blob.size}`;
  const count = PAGE_FETCH_MAX_INFLIGHT + 4;
  inner.document.body.innerHTML = Array.from({ length: count }, (_, index) => `<img src="shots/${index}.png">`).join(
    ''
  );
  await tick();
  const data = inner.fetch('data.json');
  assert.equal(toParent.length, PAGE_FETCH_MAX_INFLIGHT / 2 + 1, 'half of what is served at once, and the fetch');
  // Every image is read as the ones before it are answered.
  for (let read = 0; read < toParent.length; read += 1) {
    const { id, reference } = toParent[read];
    if (reference === '/gallery/data.json') {
      answer({
        id,
        ok: true,
        status: 200,
        mime: 'application/json',
        body: new TextEncoder().encode('{}').buffer,
      });
    } else answer({ id, ok: true, status: 200, mime: 'image/png', body: new Uint8Array(read + 1).buffer });
    await tick();
  }
  assert.equal((await data).status, 200);
  assert.equal(toParent.length, count + 1);
  assert.ok(
    [...inner.document.querySelectorAll('img')].every((image) => image.getAttribute('src').startsWith('blob:page/'))
  );
});

test('the bridge goes first in the page head', () => {
  const html = withPageFetchBridge('<!doctype html><html><head><title>t</title></head><body></body></html>', 'a.html');
  assert.match(html, /^<!doctype html><html><head><script>\(function \(\) \{/);
  assert.equal(html.includes('</script><title>t</title>'), true);
  // A page path cannot close the script.
  assert.equal(pageFetchBridgeScript('</script><x>.html').includes('</script'), false);
});
