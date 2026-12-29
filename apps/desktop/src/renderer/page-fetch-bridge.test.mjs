import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import {
  PAGE_FETCH_MAX_INFLIGHT,
  PAGE_FETCH_REQUEST,
  PAGE_FETCH_RESPONSE,
  pageFetchBridgeScript,
  servePageFetches,
} from './page-fetch-bridge.ts';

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

test('pieces of a sound or video take their turn among what a page asks for', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const posted = [];
  inner.postMessage = (message) => posted.push(message);
  const reading = [];
  const segment = () => new Promise((resolve) => reading.push(() => resolve({ bytes: new Uint8Array(1), next: null })));
  const stop = servePageFetches(frame, async () => ({ bytes: new Uint8Array(1), mime: 'text/plain' }), undefined, {
    stream: async () => ({ mime: 'video/mp4', segment }),
  });
  const send = (data) =>
    dom.window.dispatchEvent(
      new dom.window.MessageEvent('message', { data: { type: PAGE_FETCH_REQUEST, ...data }, source: inner })
    );
  for (let id = 1; id <= PAGE_FETCH_MAX_INFLIGHT + 5; id += 1)
    send({ id, reference: '/clip.mp4', as: 'media', at: { cursor: id } });
  send({ id: 100, reference: '/a.txt' });
  await tick();
  assert.deepEqual([reading.length, posted.length], [PAGE_FETCH_MAX_INFLIGHT, 0]);
  for (let turn = 0; turn < 3; turn += 1) {
    for (const resolve of reading.splice(0)) resolve();
    await tick();
  }
  assert.equal(posted.filter(({ ok }) => ok).length, PAGE_FETCH_MAX_INFLIGHT + 6);
  stop();
});

test('a file whose piece cannot be read is held no longer', async () => {
  const { dom, frame, inner } = page();
  globalThis.window = dom.window;
  const posted = [];
  inner.postMessage = (message) => posted.push(message);
  const read = [];
  const rest = {
    size: 3,
    read: async (at) => {
      read.push(at);
      throw new Error('changed');
    },
  };
  const stop = servePageFetches(frame, async () => ({ bytes: new Uint8Array(1), mime: 'model/gltf-binary', rest }));
  const send = (data) =>
    dom.window.dispatchEvent(
      new dom.window.MessageEvent('message', { data: { type: PAGE_FETCH_REQUEST, ...data }, source: inner })
    );
  send({ id: 1, reference: '/model.glb' });
  await tick();
  const [{ file, next }] = posted;
  for (const id of [2, 3]) {
    send({ id, reference: '/model.glb', as: 'piece', at: { file, cursor: next } });
    await tick();
  }
  assert.deepEqual([posted.slice(1).map(({ ok }) => ok), read], [[false, false], [1]]);
  stop();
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
