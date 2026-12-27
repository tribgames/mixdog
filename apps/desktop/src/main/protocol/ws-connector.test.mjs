import assert from 'node:assert/strict';
import { createServer as createTcpServer } from 'node:net';
import test from 'node:test';

import { WebSocketServer } from 'ws';

import { createLinkLog } from '../../../../../packages/protocol-client/src/link-log.mjs';
import { SOCKET_HANDSHAKE_TIMEOUT_MS } from '../core-port/relay.ts';
import { createWsConnector } from './ws-connector.ts';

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
