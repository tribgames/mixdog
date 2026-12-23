import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createServer as createTcpServer } from 'node:net';
import test from 'node:test';

import { WebSocketServer } from 'ws';

import { createLinkLog } from '../../../../../packages/protocol-client/src/link-log.mjs';
import { SOCKET_HANDSHAKE_TIMEOUT_MS } from '../core-port/relay.ts';
import { createWsConnector } from './ws-connector.ts';
import { observeSocketProgress, resetSocketProgressNotice } from './socket-progress.ts';

const flush = () => new Promise((resolve) => setImmediate(resolve));

async function listener(t, onConnection) {
  const server = new WebSocketServer({ host: '127.0.0.1', port: 0 });
  const close = () => new Promise((done) => server.close(done));
  t.after(() => {
    for (const client of server.clients) client.terminate();
    return close();
  });
  await new Promise((done) => server.once('listening', done));
  server.on('connection', onConnection);
  return { url: `ws://127.0.0.1:${server.address().port}/rpc`, close };
}

test('a socket the core closes is recorded once, with its code, reason, age and who ended it', async (t) => {
  t.mock.method(console, 'error', () => {});
  const core = await listener(t, (socket) => socket.close(4001, 'pingDeadline'));
  const lines = [];
  const log = createLinkLog((event, fields) => lines.push({ event, ...fields }), { link: 'main', owner: 'local' });
  const connector = createWsConnector(async () => ({ url: core.url, token: 'secret-token' }), log);
  const closed = new Promise((resolve) => {
    connector.open({ id: 'core' }, { frame() {}, closed: (code, reason) => resolve({ code, reason }) });
  });
  assert.deepEqual(await closed, { code: 4001, reason: 'pingDeadline' });
  await flush();
  assert.deepEqual(
    lines.map((l) => l.event),
    ['core-socket-open', 'core-socket-close']
  );
  assert.equal(lines[1].code, 4001);
  assert.equal(lines[1].reason, 'pingDeadline');
  assert.equal(lines[1].initiator, 'core-or-network');
  assert.equal(lines[1].owner, 'local');
  assert.equal(typeof lines[1].openMs, 'number');
  assert.equal(JSON.stringify(lines).includes('secret-token'), false, 'no token in a link line');
});

test("a close the desktop asks for is recorded as the desktop's, even when the log itself fails", async (t) => {
  t.mock.method(console, 'error', () => {});
  const sockets = [];
  const core = await listener(t, (socket) => sockets.push(socket));
  const lines = [];
  let failing = true;
  const log = createLinkLog((event, fields) => {
    lines.push({ event, ...fields });
    if (failing) throw new Error('the sink failed');
  });
  const connector = createWsConnector(async () => ({ url: core.url, token: 't' }), log);
  const closed = Promise.withResolvers();
  const writer = await connector.open({ id: 'core' }, { frame() {}, closed: () => closed.resolve() });
  const serverSawClose = new Promise((resolve) => sockets[0].once('close', (code) => resolve(code)));
  writer.close(1000, 'done');
  assert.equal(await serverSawClose, 1000, 'the socket closed although every log write threw');
  await closed.promise;
  failing = false;
  assert.equal(lines.find((l) => l.event === 'core-socket-close').initiator, 'desktop');
});

test('a dial that cannot open is recorded as failed', async (t) => {
  t.mock.method(console, 'error', () => {});
  const core = await listener(t, () => {});
  const url = core.url;
  await core.close();
  const lines = [];
  const log = createLinkLog((event, fields) => lines.push({ event, ...fields }));
  const connector = createWsConnector(async () => ({ url, token: 't' }), log);
  await assert.rejects(connector.open({ id: 'core' }, { frame() {}, closed() {} }));
  await flush();
  assert.deepEqual(
    lines.map((l) => l.event),
    ['core-socket-open-failed']
  );
});

test('progress: a large response is reported while it is still arriving, through the real socket, before the message is whole', async (t) => {
  t.mock.method(console, 'error', () => {});
  const big = Buffer.alloc(8_000_000, 97);
  const core = await listener(t, (socket) => {
    // The first part of the message, then a pause: the rest arrives later.
    socket.once('message', () => {
      const raw = socket._socket;
      raw.cork();
      socket.send(big.toString('utf8'));
      raw.uncork();
    });
  });
  const events = [];
  const connector = createWsConnector(async () => ({ url: core.url, token: 't' }), undefined);
  const writer = await connector.open(
    { id: 'core' },
    {
      frame: () => events.push('frame'),
      progress: () => events.push('progress'),
      closed() {},
    }
  );
  writer.send('go');
  await new Promise((resolve) => {
    const timer = setInterval(() => {
      if (!events.includes('frame')) return;
      clearInterval(timer);
      resolve();
    }, 10);
  });
  assert.ok(events.includes('progress'), 'bytes were reported');
  assert.ok(events.indexOf('progress') < events.indexOf('frame'), 'the first report came before the message was whole');
  writer.close(1000, 'done');
});

test('progress: a socket without the raw stream is said once in the log, and reports nothing', (t) => {
  const logged = t.mock.method(console, 'error', () => {});
  resetSocketProgressNotice();
  let reports = 0;
  observeSocketProgress({}, () => reports++);
  observeSocketProgress({}, () => reports++);
  assert.equal(logged.mock.callCount(), 1);
  assert.equal(reports, 0);
});

test('receipt: the claim of a frame is the ws send callback — it resolves when the write completed, and rejects when the socket is gone', async (t) => {
  t.mock.method(console, 'error', () => {});
  const sockets = [];
  const core = await listener(t, (socket) => sockets.push(socket));
  const connector = createWsConnector(async () => ({ url: core.url, token: 't' }), undefined);
  const writer = await connector.open({ id: 'core' }, { frame() {}, closed() {} });
  let receipt;
  writer.send('{"id":1}', (promise) => (receipt = promise));
  await receipt;
  writer.close(1000, 'done');
  await new Promise((resolve) => setTimeout(resolve, 50));
  let late;
  writer.send('{"id":2}', (promise) => (late = promise));
  await assert.rejects(late, 'a write on a closed socket is not a receipt');
});

test('media lane: the writer carries a binary frame to the core as one binary message', async (t) => {
  t.mock.method(console, 'error', () => {});
  let received;
  const core = await listener(t, (socket) => {
    received = new Promise((resolve) => socket.once('message', (data, isBinary) => resolve({ data, isBinary })));
  });
  const connector = createWsConnector(async () => ({ url: core.url, token: 't' }), undefined);
  const writer = await connector.open({ id: 'core' }, { frame() {}, closed() {} });
  assert.equal(typeof writer.sendBinary, 'function');
  writer.sendBinary(new Uint8Array([1, 2, 3]));
  const { data, isBinary } = await received;
  assert.equal(isBinary, true);
  assert.deepEqual([...data], [1, 2, 3]);
  writer.close(1000, 'done');
});

test('socket-progress: the real ws library still exposes the raw socket this relies on, and its reads are what is reported', async (t) => {
  const { default: WebSocket } = await import('ws');
  let serverSide;
  const core = await listener(t, (socket) => (serverSide = socket));
  const client = new WebSocket(core.url);
  await new Promise((resolve, reject) => {
    client.once('open', resolve);
    return client.once('error', reject);
  });
  assert.equal(typeof client._socket?.on, 'function', 'ws keeps the net socket it upgraded as _socket');
  let reports = 0;
  observeSocketProgress(
    client,
    () => reports++,
    () => 0,
    0
  );
  serverSide.send('x'.repeat(100_000));
  await new Promise((resolve) => client.once('message', resolve));
  assert.ok(reports >= 1, 'the bytes of the message were reported by the raw socket');
  client.close();
});

test('a refused upgrade ends its socket at once instead of leaving it to the keep-alive close', async (t) => {
  t.mock.method(console, 'error', () => {});
  const server = createServer((_request, response) => {
    response.writeHead(403);
    response.end();
  });
  t.after(() => {
    server.closeAllConnections();
    return new Promise((done) => server.close(done));
  });
  // The server never closes an idle connection, so only the connector's own end can close it.
  server.keepAliveTimeout = 0;
  const closed = new Promise((resolve) => server.on('connection', (socket) => socket.on('close', resolve)));
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const connector = createWsConnector(async () => ({
    url: `ws://127.0.0.1:${server.address().port}/rpc`,
    token: 't',
  }));
  await assert.rejects(connector.open({ id: 'core' }, { frame() {}, closed() {} }), /HTTP 403/);
  await closed;
});

test('a dial to a core that accepts TCP but never upgrades fails at the 5 s opening-handshake limit', async (t) => {
  t.mock.method(console, 'error', () => {});
  const accepted = [];
  const server = createTcpServer((socket) => {
    accepted.push(socket);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const lines = [];
  const log = createLinkLog((event, fields) => lines.push({ event, ...fields }));
  let guardTimer;
  try {
    const connector = createWsConnector(
      async () => ({ url: `ws://127.0.0.1:${server.address().port}/rpc`, token: 't' }),
      log
    );
    const guard = new Promise((resolve) => {
      guardTimer = setTimeout(() => resolve('hung'), SOCKET_HANDSHAKE_TIMEOUT_MS + 1_500);
    });
    const outcome = await Promise.race([
      connector.open({ id: 'core' }, { frame() {}, closed() {} }).then(
        () => 'opened',
        (error) => error
      ),
      guard,
    ]);
    assert.ok(outcome instanceof Error, `expected handshake timeout error, got ${String(outcome)}`);
    assert.match(outcome.message, /Opening handshake has timed out/i);
    await flush();
    assert.deepEqual(
      lines.map((l) => l.event),
      ['core-socket-open-failed']
    );
  } finally {
    clearTimeout(guardTimer);
    for (const socket of accepted) socket.destroy();
    server.close();
  }
});
