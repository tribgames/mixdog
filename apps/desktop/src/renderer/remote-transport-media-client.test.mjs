import assert from 'node:assert/strict';
import test from 'node:test';

import { createRemoteTransportMediaClient } from './remote-transport-media-client.ts';

const MEDIA_SID = 'M'.repeat(43);
const FRAME = Buffer.from(Array.from({ length: 64 }, (_, i) => i));

/** A controlling worker stand-in: records what the page posts to it. */
function workerContainer() {
  const posted = [];
  const listeners = new Set();
  return {
    posted,
    listeners,
    controller: { postMessage: (data) => posted.push(data) },
    addEventListener: (_type, listener) => listeners.add(listener),
    removeEventListener: (_type, listener) => listeners.delete(listener),
  };
}

/** Collects what arrives on `port`. */
function inbox(port) {
  const items = [];
  port.onmessage = (event) => {
    items.push(event.data);
    changed();
  };
  return items;
}

const waiting = new Set();
const changed = () => {
  for (const check of [...waiting]) check();
};

/** Resolves once `done` holds, checked each time a message arrives or the client sends. */
const until = (done) =>
  new Promise((resolve) => {
    const check = () => {
      if (!done()) return;
      waiting.delete(check);
      resolve();
    };
    waiting.add(check);
    check();
  });

/** A turn of the timers: for showing that nothing more arrived. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

const recording = (sent) => (message) => {
  sent.push(message);
  changed();
};

/** The worker asking the page for one window, as sw-media.js does. */
function askWindow(lanePort, fields = {}) {
  const reply = new MessageChannel();
  const answers = inbox(reply.port1);
  lanePort.postMessage(
    {
      op: 'request',
      assetId: 'aaaaaaaa-1111',
      variant: 'original',
      range: 'bytes=0-65535',
      enc: 'e2ee1',
      port: reply.port2,
      ...fields,
    },
    [reply.port2]
  );
  return { port: reply.port1, answers };
}

function attachedClient() {
  const container = workerContainer();
  const sent = [];
  const media = createRemoteTransportMediaClient({ send: recording(sent), container });
  media.attach(MEDIA_SID);
  return { container, sent, media, port: container.posted[0].port };
}

test('the direct media client carries a worker window over the transport and its answer back unchanged', async () => {
  const container = workerContainer();
  const sent = [];
  const media = createRemoteTransportMediaClient({ send: recording(sent), container });
  media.attach(MEDIA_SID);
  assert.equal(container.posted.length, 1);
  const { type, sid, port } = container.posted[0];
  assert.deepEqual([type, sid, port instanceof MessagePort], ['mixdog:media-transport', MEDIA_SID, true]);
  const window = askWindow(port);
  await until(() => sent.length === 1);
  const [request] = sent;
  assert.deepEqual(
    { ...request, id: undefined },
    {
      type: 'transport-media',
      op: 'request',
      id: undefined,
      assetId: 'aaaaaaaa-1111',
      variant: 'original',
      range: 'bytes=0-65535',
      enc: 'e2ee1',
    }
  );
  const id = request.id;
  assert.equal(media.receive({ type: 'transport-media', op: 'head', id, status: 200 }), true);
  assert.equal(media.receive({ type: 'transport-media', op: 'chunk', id, frame: FRAME.toString('base64url') }), true);
  assert.equal(media.receive({ type: 'transport-media', op: 'end', id }), true);
  await until(() => window.answers.length === 3);
  assert.deepEqual(
    window.answers.map((answer) => answer.op),
    ['head', 'chunk', 'end']
  );
  assert.equal(window.answers[0].status, 200);
  assert.deepEqual(Buffer.from(window.answers[1].frame), FRAME);
  const silent = askWindow(port);
  await until(() => sent.length === 2);
  silent.port.postMessage({ op: 'probe' });
  await until(() => silent.answers.length === 1);
  assert.deepEqual([silent.answers, sent.length], [[{ op: 'alive' }], 2], 'answered here, whatever the PC does');
  silent.port.close();
  assert.equal(media.receive({ type: 'transport-media', op: 'chunk', id, frame: FRAME.toString('base64url') }), true);
  assert.equal(media.receive({ type: 'rpc', id: 1 }), false);
  await settle();
  assert.equal(window.answers.length, 3);
  media.close();
  port.close();
});

test('a request the contract refuses goes back to the HTTP lane and never reaches the desktop', async () => {
  const { sent, media, port } = attachedClient();
  const odd = askWindow(port, { variant: 'not a token' });
  await until(() => odd.answers.length === 1);
  assert.deepEqual(odd.answers, [{ op: 'unavailable' }]);
  assert.equal(sent.length, 0);
  media.close();
  odd.port.close();
  port.close();
});

test('a send that fails before any head gives the window back to the HTTP lane', async () => {
  const container = workerContainer();
  const media = createRemoteTransportMediaClient({
    send: () => Promise.reject(new Error('session closed')),
    container,
  });
  media.attach(MEDIA_SID);
  const lost = askWindow(container.posted[0].port);
  await until(() => lost.answers.length === 1);
  assert.deepEqual(lost.answers, [{ op: 'unavailable' }]);
  media.close();
  lost.port.close();
  container.posted[0].port.close();
});

test('closing the transport fails answered windows, returns the rest, and withdraws the port', async () => {
  const { container, sent, media, port } = attachedClient();
  const answered = askWindow(port);
  const unanswered = askWindow(port);
  await until(() => sent.length === 2);
  media.receive({ type: 'transport-media', op: 'head', id: sent[0].id, status: 200 });
  media.close();
  await until(() => answered.answers.length === 2 && unanswered.answers.length === 1);
  assert.deepEqual(
    answered.answers.map((answer) => answer.op),
    ['head', 'error']
  );
  assert.deepEqual(unanswered.answers, [{ op: 'unavailable' }]);
  assert.deepEqual(container.posted.at(-1), { type: 'mixdog:media-transport', sid: MEDIA_SID, port: null });
  assert.equal(container.listeners.size, 0);
  const late = askWindow(port);
  await until(() => late.answers.length === 1);
  assert.deepEqual(late.answers, [{ op: 'unavailable' }]);
  assert.equal(sent.length, 2);
  for (const item of [answered, unanswered, late]) item.port.close();
  port.close();
});
