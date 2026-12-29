// The phone's end of a PC page between the ports of the page host and a stand-in session.
import assert from 'node:assert/strict';
import test from 'node:test';
import { MessageChannel } from 'node:worker_threads';

import {
  WEB_PAGE_DOWN_CREDIT,
  WEB_PAGE_LOST_LIMIT_MS,
  WEB_PAGE_UP_CREDIT,
  webPageDataRoom,
} from '../shared/remote-web-page.ts';
import { createWebPageClient, createWebPageLane } from './remote-web-page-client.ts';

const ADDRESS = 'http://localhost:5173';
const turns = async () => {
  for (let turn = 0; turn < 6; turn += 1) await new Promise((resolve) => setImmediate(resolve));
};

function newSession() {
  const session = {
    /** Every message and data record given to the session, in order. */
    sent: [],
    send: async (message) => void session.sent.push(message),
    sendData: async (id, flags, bytes) => void session.sent.push({ op: 'data', id, flags, bytes: bytes.slice() }),
  };
  return session;
}

/** A page open on a PC whose answers the test gives. */
async function openPage(t) {
  const lane = createWebPageLane();
  const pc = {
    lane,
    session: newSession(),
    events: [],
    ops: (op, session = pc.session) => session.sent.filter((message) => message.op === op),
    say: (message) => lane.receive(pc.session, { type: 'web-page', ...message }),
    data: (id, bytes, flags = 0) => lane.receiveData(pc.session, id, flags, bytes),
  };
  lane.opened(pc.session, true);
  const client = createWebPageClient((event) => pc.events.push(event), lane);
  const ports = [];
  t.after(() => {
    client.dispose();
    for (const port of ports) port.close();
  });
  client.open(ADDRESS);
  pc.page = pc.ops('open')[0].page;
  pc.say({ op: 'opened', page: pc.page });
  const portTo = (serve) => {
    const { port1, port2 } = new MessageChannel();
    ports.push(port1, port2);
    const heard = [];
    port2.onmessage = ({ data }) => heard.push(data);
    const kept = serve(port1);
    return { heard, kept, post: (message, transfer) => port2.postMessage(message, transfer) };
  };
  const asked = { outside: [], otherPort: [] };
  return {
    pc,
    client,
    asked,
    worker: () =>
      portTo((port) =>
        client.serveWorker(port, {
          outside: (url) => asked.outside.push(url),
          otherPort: (number) => asked.otherPort.push(number),
          cookies: () => undefined,
        })
      ),
    socket: (more) =>
      portTo((port) => client.serveSocket(port, { path: '/ws', protocols: ['vite'], cookie: '', ...more })),
    events: (more) =>
      portTo((port) => client.serveEvents(port, { path: '/sse', lastEventId: '', cookie: '', ...more })),
  };
}

const request = (id, more = {}) => ({
  t: 'request',
  id,
  method: 'GET',
  path: '/',
  headers: [],
  dest: 'script',
  mode: 'no-cors',
  referer: '',
  cookie: '',
  length: 0,
  end: true,
  ...more,
});
const head = (id, more = {}) => ({ op: 'head', id, status: 200, statusText: 'OK', headers: [], end: false, ...more });
const bytes = (count) => new Uint8Array(count).fill(7);

test('an answer goes through with its first bytes, its data and its end, and is over then', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1, { dest: 'document' }));
  await turns();
  const [asked] = page.pc.ops('request');
  assert.deepEqual([asked.page, asked.path, asked.end, asked.id[0]], [page.pc.page, '/', true, 'w']);
  page.pc.say(head(asked.id, { headers: [['content-type', 'text/html']], body: { bytes: Uint8Array.of(1) } }));
  page.pc.data(asked.id, Uint8Array.of(2, 3));
  page.pc.say({ op: 'end', id: asked.id });
  await turns();
  assert.deepEqual(
    worker.heard.map(({ t: name }) => name),
    ['head', 'data', 'end']
  );
  assert.deepEqual([...new Uint8Array(worker.heard[0].body.bytes)], [1]);
  assert.deepEqual([...new Uint8Array(worker.heard[1].bytes)], [2, 3]);
  assert.equal(page.client.streams(), 0);
  assert.deepEqual(page.pc.events, [{ type: 'opened' }]);
});

test('100 requests, 20 event streams and 8 sockets are served at once, one more of each kind is refused', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  for (let id = 1; id <= 101; id += 1) worker.post(request(id));
  await turns();
  assert.equal(page.pc.ops('request').length, 100);
  assert.deepEqual(worker.heard, [{ t: 'error', id: 101, word: 'failed' }]);

  const events = Array.from({ length: 21 }, () => page.events());
  await turns();
  assert.equal(page.pc.ops('request').length, 120);
  assert.deepEqual(events.at(-1).heard, [{ t: 'end' }]);

  const sockets = Array.from({ length: 9 }, () => page.socket());
  await turns();
  assert.equal(page.pc.ops('socket').length, 8);
  assert.deepEqual(sockets.at(-1).heard, [{ t: 'close', code: 1013, reason: '' }]);
  assert.equal(page.client.streams(), 128);

  // A place that is free again is given again.
  page.pc.say({ op: 'error', id: page.pc.ops('request')[0].id, word: 'failed' });
  worker.post(request(200));
  await turns();
  assert.equal(page.pc.ops('request').length, 121);

  page.client.close();
  await turns();
  assert.equal(page.client.streams(), 0);
  assert.deepEqual(page.pc.ops('close'), [{ type: 'web-page', op: 'close', page: page.pc.page }]);
  assert.equal(worker.heard.filter(({ word }) => word === 'lost').length, 100);
  assert.deepEqual(sockets[0].heard.at(-1), { t: 'close', code: 1006, reason: '' });
  assert.deepEqual(events[0].heard.at(-1), { t: 'end' });
});

test('the reader gives the PC credit for what it took and no more; data over the window ends the page', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1));
  await turns();
  const { id } = page.pc.ops('request')[0];
  page.pc.say(head(id));
  page.pc.data(id, bytes(WEB_PAGE_DOWN_CREDIT));
  worker.post({ t: 'credit', id: 1, bytes: WEB_PAGE_DOWN_CREDIT + 1 });
  worker.post({ t: 'credit', id: 1, bytes: 1_000 });
  await turns();
  assert.deepEqual(
    page.pc.ops('credit').map((message) => message.bytes),
    [1_000]
  );
  page.pc.data(id, bytes(1_000));
  assert.equal(page.pc.ops('close').length, 0);
  page.pc.data(id, bytes(1));
  assert.deepEqual(page.pc.ops('close')[0].reason, 'protocol');
  assert.deepEqual(page.pc.events.at(-1), { type: 'closed', word: 'protocol' });
  assert.equal(page.client.streams(), 0);
});

test('an upload goes as records in order, its end last, and past its credit it ends alone', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  const part = bytes(150_000).buffer;
  worker.post(request(1, { method: 'POST', length: 150_000, body: { bytes: part }, end: false }));
  worker.post({ t: 'end', id: 1 });
  await turns();
  const { id, body, end } = page.pc.ops('request')[0];
  const data = page.pc.ops('data');
  assert.equal(end, false);
  assert.equal(body.bytes.byteLength + data.reduce((sum, one) => sum + one.bytes.byteLength, 0), 150_000);
  assert.ok(data.every((one) => one.id === id && one.flags === 0 && one.bytes.byteLength <= webPageDataRoom(id)));
  assert.equal(page.pc.session.sent.at(-1).op, 'end');

  page.pc.say({ op: 'credit', id, bytes: 150_000 });
  worker.post(
    request(2, { method: 'POST', length: 600_000, body: { bytes: bytes(WEB_PAGE_UP_CREDIT).buffer }, end: false })
  );
  worker.post({ t: 'data', id: 2, bytes: bytes(1).buffer });
  await turns();
  assert.deepEqual(worker.heard, [
    { t: 'credit', id: 1, bytes: 150_000 },
    { t: 'error', id: 2, word: 'lost' },
  ]);
  assert.equal(page.pc.ops('cancel').length, 1);
  assert.equal(page.client.streams(), 1, 'the other one goes on');
});

test('an answer complete before the body ends the body', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1, { method: 'POST', length: 9, body: { bytes: bytes(3).buffer }, end: false }));
  await turns();
  page.pc.say(head(page.pc.ops('request')[0].id, { status: 413, end: true }));
  worker.post({ t: 'data', id: 1, bytes: bytes(6).buffer });
  worker.post({ t: 'end', id: 1 });
  await turns();
  assert.deepEqual([page.pc.ops('data').length, page.pc.ops('end').length, page.pc.ops('cancel').length], [0, 0, 0]);
});

test('what the PC says wrongly ends the page; what crosses the end of a stream or page is dropped', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1));
  await turns();
  const { id } = page.pc.ops('request')[0];
  worker.post({ t: 'cancel', id: 1 });
  await turns();
  assert.equal(page.pc.ops('cancel').length, 1);
  page.pc.say(head(id, { status: 1 }));
  page.pc.say({ op: 'end', id });
  page.pc.data(id, bytes(4), 9);
  page.pc.say({ op: 'closed', page: 'p0' });
  page.pc.say({ op: 'refused', page: 'p0', word: 'unknown' });
  assert.equal(page.pc.ops('close').length, 0);

  const faults = [
    (one) => page.pc.data(one, bytes(1)),
    (one) => page.pc.say({ op: 'end', id: one }),
    (one) => page.pc.say({ op: 'socket-open', id: one, protocol: '' }),
    (one) => page.pc.say(head(one, { status: 1 })),
    (one) => {
      page.pc.say(head(one));
      page.pc.say(head(one));
    },
    (one) => {
      page.pc.say(head(one));
      page.pc.data(one, bytes(1), 1);
    },
    () => page.pc.say({ op: 'nothing' }),
  ];
  for (const [index, fault] of faults.entries()) {
    page.client.open(ADDRESS);
    page.pc.say({ op: 'opened', page: page.pc.ops('open').at(-1).page });
    worker.post(request(10 + index));
    await turns();
    fault(page.pc.ops('request').at(-1).id);
    assert.equal(page.pc.ops('close').length, index + 1, String(fault));
    assert.equal(page.pc.ops('close').at(-1).reason, 'protocol');
    assert.equal(page.client.streams(), 0);
  }
});

test('nothing listening is a state for a document and an error for a file; Mixdog’s own port ends the page', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1));
  worker.post(request(2, { dest: 'iframe' }));
  await turns();
  const [file, document] = page.pc.ops('request');
  page.pc.say({ op: 'error', id: file.id, word: 'off' });
  assert.equal(page.pc.events.length, 1);
  page.pc.say({ op: 'error', id: document.id, word: 'off' });
  assert.deepEqual(page.pc.events.at(-1), { type: 'off' });
  worker.post(request(3));
  await turns();
  page.pc.say({ op: 'error', id: page.pc.ops('request').at(-1).id, word: 'own' });
  assert.deepEqual(page.pc.events.at(-1), { type: 'closed', word: 'own' });
  assert.equal(page.pc.ops('close').length, 1);
});

test('a request waits for the PC for 30 s at most, and goes once the same session is live again', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1));
  await turns();
  page.pc.lane.kept(page.pc.session);
  worker.post(request(2, { method: 'POST', length: 2, body: { bytes: bytes(1).buffer }, end: false }));
  worker.post({ t: 'data', id: 2, bytes: bytes(1).buffer });
  worker.post({ t: 'end', id: 2 });
  await turns();
  assert.equal(page.pc.ops('request').length, 1);
  page.pc.lane.resumed(page.pc.session);
  await turns();
  assert.deepEqual(
    page.pc.session.sent.slice(-3).map(({ op }) => op),
    ['request', 'data', 'end']
  );
  t.mock.timers.tick(WEB_PAGE_LOST_LIMIT_MS);
  await turns();
  assert.deepEqual(worker.heard, [], 'both are under way');

  page.pc.lane.kept(page.pc.session);
  worker.post(request(3));
  await turns();
  t.mock.timers.tick(WEB_PAGE_LOST_LIMIT_MS);
  await turns();
  assert.deepEqual(worker.heard, [{ t: 'error', id: 3, word: 'lost' }]);
  assert.deepEqual(
    page.pc.events.slice(1).map(({ live, open }) => [live, open]),
    [
      [false, true],
      [true, true],
      [false, true],
    ]
  );
});

test('a new session opens the page anew: what was under way is lost, what waited goes there', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  const socket = page.socket();
  worker.post(request(1));
  await turns();
  page.pc.lane.kept(page.pc.session);
  worker.post(request(2));
  await turns();
  page.pc.lane.ended(page.pc.session);
  const old = page.pc.session;
  await turns();
  assert.deepEqual(worker.heard, [{ t: 'error', id: 1, word: 'lost' }]);
  assert.deepEqual(socket.heard, [{ t: 'close', code: 1006, reason: '' }]);

  page.pc.session = newSession();
  page.pc.lane.opened(page.pc.session, true);
  assert.deepEqual(
    page.pc.session.sent.map(({ op, address }) => [op, address]),
    [['open', ADDRESS]]
  );
  assert.notEqual(page.pc.ops('open')[0].page, page.pc.page);
  page.pc.lane.receive(old, { type: 'web-page', op: 'opened', page: page.pc.ops('open')[0].page });
  assert.equal(page.pc.ops('request').length, 0, 'the old session says nothing any more');
  page.pc.say({ op: 'opened', page: page.pc.ops('open')[0].page });
  assert.equal(page.pc.ops('request').length, 1);

  // The next PC is one before pages: it is sent nothing.
  page.pc.lane.ended(page.pc.session);
  page.pc.session = newSession();
  page.pc.lane.opened(page.pc.session, false);
  await turns();
  assert.deepEqual(page.pc.session.sent, []);
  assert.ok(page.pc.events.some(({ type }) => type === 'gone'));
  assert.equal(page.client.streams(), 0);
});

test('a socket carries text, binary and parts both ways on credit, and is over when both sides closed', async (t) => {
  const page = await openPage(t);
  const socket = page.socket();
  await turns();
  const [{ id, protocols, path }] = page.pc.ops('socket');
  assert.deepEqual([protocols, path], [['vite'], '/ws']);
  page.pc.say({ op: 'socket-open', id, protocol: 'vite' });
  page.pc.data(id, bytes(2), 3);
  page.pc.data(id, new Uint8Array(0), 1);
  socket.post({ t: 'credit', bytes: 2 });
  const large = bytes(100_000).buffer;
  socket.post({ t: 'data', text: false, more: false, bytes: large }, [large]);
  socket.post({ t: 'data', text: true, more: false, bytes: new ArrayBuffer(0) });
  socket.post({ t: 'close', code: 1009, reason: 'big' });
  socket.post({ t: 'data', text: true, more: false, bytes: bytes(1).buffer });
  await turns();
  assert.deepEqual(
    socket.heard.map(({ t: name, text, more }) => [name, text, more]),
    [
      ['open', undefined, undefined],
      ['data', true, true],
      ['data', true, false],
    ]
  );
  assert.equal(page.pc.ops('credit')[0].bytes, 2);
  assert.deepEqual(
    page.pc.ops('data').map((one) => [one.flags, one.bytes.byteLength]),
    [
      [2, webPageDataRoom(id)],
      [0, 100_000 - webPageDataRoom(id)],
      [1, 0],
    ]
  );
  assert.deepEqual([page.pc.session.sent.at(-1).op, page.pc.session.sent.at(-1).code], ['socket-close', 1009]);
  assert.equal(page.client.streams(), 1);
  page.pc.say({ op: 'socket-close', id, code: 1000, reason: 'bye' });
  await turns();
  assert.deepEqual(socket.heard.at(-1), { t: 'close', code: 1000, reason: 'bye' });
  assert.equal(page.pc.ops('socket-close').length, 1, 'said once');
  assert.equal(page.client.streams(), 0);
});

test('what the PC would refuse ends its own stream and never the page', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  const running = page.socket();
  worker.post(request(1));
  worker.post(request(2, { headers: [['x-a', '\u0001']] }));
  worker.post(request(3, { headers: [['x-a', '한']] }));
  worker.post(request(4, { method: 'POST', length: 3, end: true }));
  const long = page.events({ lastEventId: '한' });
  const broken = page.events({ lastEventId: 'a\u0001' });
  const sockets = [[''], ['a b'], ['한']].map((protocols) => page.socket({ protocols }));
  await turns();
  assert.deepEqual(
    worker.heard.map(({ t: name, id }) => [name, id]),
    [2, 3, 4].map((id) => ['error', id])
  );
  assert.deepEqual(
    page.pc
      .ops('request')
      .find(({ mode }) => mode === 'cors')
      .headers.at(-1),
    ['last-event-id', '\u00ed\u0095\u009c']
  );
  assert.deepEqual([long.heard, broken.heard], [[], [{ t: 'end' }]]);
  for (const { heard } of sockets) assert.deepEqual(heard, [{ t: 'close', code: 1006, reason: '' }]);

  // Parts of one message that are text and not, and a body longer than it was said to be.
  const [{ id }] = page.pc.ops('socket');
  page.pc.say({ op: 'socket-open', id, protocol: '' });
  running.post({ t: 'data', text: true, more: true, bytes: bytes(1).buffer });
  running.post({ t: 'data', text: false, more: false, bytes: bytes(1).buffer });
  worker.post(request(5, { method: 'POST', length: 1, end: false }));
  worker.post({ t: 'data', id: 5, bytes: bytes(2).buffer });
  await turns();
  assert.equal(running.heard.at(-1).code, 1006);
  assert.deepEqual([worker.heard.at(-1).t, worker.heard.at(-1).id], ['error', 5]);
  assert.deepEqual(page.pc.events, [{ type: 'opened' }]);
  assert.deepEqual(page.pc.ops('close'), []);
  assert.equal(page.client.streams(), 2, 'the request and the event stream go on');
});

test('an event stream asks with its last id and ends with its port', async (t) => {
  const page = await openPage(t);
  const events = page.events({ lastEventId: '7' });
  await turns();
  const [asked] = page.pc.ops('request');
  assert.deepEqual(asked.headers, [
    ['accept', 'text/event-stream'],
    ['cache-control', 'no-cache'],
    ['last-event-id', '7'],
  ]);
  page.pc.say(head(asked.id, { headers: [['content-type', 'text/event-stream']], body: { bytes: bytes(1) } }));
  await turns();
  assert.deepEqual(events.heard[0], { t: 'head', status: 200, type: 'text/event-stream' });
  assert.equal(events.heard[1].bytes.byteLength, 1);
  events.post({ t: 'close' });
  await turns();
  assert.equal(page.pc.ops('cancel')[0].id, asked.id);
  assert.equal(page.client.streams(), 0);
});

test('a worker that lost its port has its streams cancelled; strange requests fail alone', async (t) => {
  const page = await openPage(t);
  const worker = page.worker();
  worker.post(request(1));
  worker.post(request(2, { path: 'http://localhost:9/' }));
  worker.post({ t: 'outside', url: 'https://example.com/' });
  worker.post({ t: 'other-port', port: 5174 });
  const allowed = worker.kept.allow('ticket', '/a');
  await turns();
  assert.deepEqual(worker.heard, [
    { t: 'allow', ticket: 'ticket', path: '/a' },
    { t: 'error', id: 2, word: 'failed' },
  ]);
  let entered = false;
  const entry = worker.kept.entered('ticket').then(() => {
    entered = true;
  });
  worker.post({ t: 'allowed', ticket: 'ticket' });
  await allowed;
  worker.post({ t: 'entered', ticket: 'another' });
  await turns();
  assert.equal(entered, false, 'only by its own ticket');
  worker.post({ t: 'entered', ticket: 'ticket' });
  await entry;
  assert.deepEqual(page.asked, { outside: ['https://example.com/'], otherPort: [5174] });
  worker.kept.close();
  assert.equal(page.pc.ops('cancel').length, 1);
  assert.equal(page.client.streams(), 0);
  assert.equal(page.pc.ops('close').length, 0);
});
