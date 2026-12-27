import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { BootReports } from './boot-progress.ts';
import { CORE_PORT_CHANNEL, CorePortRelay } from './relay.ts';
import { windowIdFor } from './window-ids.ts';

/** Lines are written after the caller's own work (link-log.mjs): read them one turn later. */
const flush = () => new Promise((resolve) => setImmediate(resolve));

class FakeSocket extends EventEmitter {
  _socket = new EventEmitter();
  sent = [];
  closed = null;
  terminated = false;
  send(text) {
    this.sent.push(text);
  }
  close(code, reason) {
    if (this.closed) return;
    this.closed = { code, reason };
    queueMicrotask(() => this.emit('close', code, Buffer.from(reason ?? '')));
  }
  terminate() {
    this.terminated = true;
  }
}

class FakePort extends EventEmitter {
  posted = [];
  isClosed = false;
  postMessage(message) {
    this.posted.push(message);
  }
  start() {}
  close() {
    if (this.isClosed) return;
    this.isClosed = true;
    this.emit('close');
  }
}

function webContents(id = 1) {
  const emitter = new EventEmitter();
  return Object.assign(emitter, {
    id,
    delivered: [],
    postMessage(channel, message, transfer) {
      this.delivered.push({ channel, message, transfer });
    },
  });
}

function harness({ scope = 1, endpoints } = {}) {
  const sockets = [];
  const headers = [];
  const ports = [];
  const logs = [];
  const diags = [];
  const all = endpoints ?? [
    { slot: 'primary', url: 'ws://127.0.0.1:1/rpc', token: 'tok', target: 'local', role: 'main' },
  ];
  const relay = new CorePortRelay({
    endpointFor: async () => all,
    coreWindowScope: async () => scope,
    createSocket: (url, h) => {
      const socket = new FakeSocket();
      sockets.push(socket);
      headers.push({ url, ...h });
      if (!harness.refuse) queueMicrotask(() => socket.emit('open'));
      else queueMicrotask(() => socket.emit('unexpected-response', {}, { statusCode: 403 }));
      return socket;
    },
    createChannel: () => {
      const port1 = new FakePort();
      ports.push(port1);
      return { port1, port2: { port2: ports.length } };
    },
    log: (line) => logs.push(line),
    diagnostic: (event, fields) => diags.push({ event, ...fields }),
  });
  return { relay, sockets, headers, ports, logs, diags };
}
harness.refuse = false;

test('open_pipes_both_ways', async () => {
  const { relay, sockets, ports, headers } = harness();
  const wc = webContents();
  const { generation } = await relay.open(wc);
  assert.equal(wc.delivered[0].channel, CORE_PORT_CHANNEL);
  assert.deepEqual(wc.delivered[0].message, { generation, slot: 'primary', role: 'main', target: 'local' });
  assert.equal(wc.delivered[0].transfer.length, 1);
  assert.equal(headers[0].Authorization, 'Bearer tok');
  assert.equal(headers[0]['Mixdog-Window'], windowIdFor(wc));
  assert.match(windowIdFor(wc), /^[0-9a-f-]{36}$/);
  assert.notEqual(windowIdFor(webContents(1)), windowIdFor(wc));
  sockets[0].emit('message', Buffer.from('from-core'), false);
  assert.deepEqual(ports[0].posted, ['from-core']);
  ports[0].emit('message', { data: 'from-window' });
  assert.deepEqual(sockets[0].sent, ['from-window']);
  sockets[0].emit('message', Buffer.from([1]), true);
  assert.equal(ports[0].posted.length, 1);
});

test('reopen_closes_previous_generation', async () => {
  const { relay, sockets, ports } = harness();
  const wc = webContents();
  const first = await relay.open(wc);
  const second = await relay.open(wc);
  assert.ok(second.generation > first.generation);
  assert.equal(wc.delivered[1].message.generation, second.generation);
  assert.equal(sockets[0].closed.reason, 'superseded');
  assert.equal(ports[0].isClosed, true);
  assert.equal(sockets[1].closed, null);
  assert.equal(ports[0].posted.length, 0);
});

test('port_close_closes_socket', async () => {
  const { relay, sockets, ports } = harness();
  await relay.open(webContents());
  ports[0].emit('message', { data: { t: 'close' } });
  assert.equal(sockets[0].closed.code, 1000);
  const second = harness();
  await second.relay.open(webContents());
  second.ports[0].close();
  assert.ok(second.sockets[0].closed);
});

test('refused_upgrade_rejects', async () => {
  const { relay, sockets } = harness();
  harness.refuse = true;
  try {
    await assert.rejects(relay.open(webContents()), /HTTP 403/);
  } finally {
    harness.refuse = false;
  }
  assert.equal(sockets[0].terminated, true);
});

test('server window gets two ports with the right role headers; role is sent on every socket', async () => {
  const { relay, headers } = harness({
    endpoints: [
      { slot: 'primary', url: 'ws://127.0.0.1:2/rpc', token: 'a', target: 'server', role: 'server:c1' },
      { slot: 'pc', url: 'ws://127.0.0.1:3/rpc', token: 'b', target: 'local', role: 'server:c1' },
    ],
  });
  const wc = webContents();
  await relay.open(wc, 'primary');
  await relay.open(wc, 'pc');
  assert.deepEqual(
    headers.map((h) => [h.url, h['Mixdog-Window-Role']]),
    [
      ['ws://127.0.0.1:2/rpc', 'server:c1'],
      ['ws://127.0.0.1:3/rpc', 'server:c1'],
    ]
  );
  assert.deepEqual(
    wc.delivered.map((d) => d.message.slot),
    ['primary', 'pc']
  );
  const local = harness();
  await local.relay.open(webContents());
  assert.equal(local.headers[0]['Mixdog-Window-Role'], 'main');
});
test('progress: bytes arriving on the core socket reach the window as progress notes, and not once the link has ended', async () => {
  const { relay, sockets, ports } = harness();
  await relay.open(webContents());
  const note = { t: 'progress' };
  sockets[0]._socket.emit('data', Buffer.from('part of a large response'));
  assert.deepEqual(ports[0].posted, [note]);
  sockets[0]._socket.emit('data', Buffer.alloc(0));
  assert.equal(ports[0].posted.length, 1, 'an empty read is not progress');
  sockets[0].emit('close', 1006, Buffer.from(''));
  await flush();
  const before = ports[0].posted.length;
  sockets[0]._socket.emit('data', Buffer.from('late'));
  assert.equal(ports[0].posted.length, before, 'nothing is reported after the link ended');
});

test('boot reports: a start that fails the same way twice reaches the waiting window before its open rejects', async () => {
  const exit = (path) =>
    Object.assign(new Error('core is not ready: the core ended before serving (exited with code 2): no manifest'), {
      coreExit: { code: 2, signal: null, stderrPath: path },
    });
  const reports = new BootReports();
  const relay = new CorePortRelay({
    bootReports: reports,
    endpointFor: async () => {
      const attempt = reports.attempt();
      throw attempt.failed(exit(`p${Math.random()}`));
    },
    coreWindowScope: async () => 1,
    log: () => {},
  });
  const wc = webContents();
  wc.told = [];
  wc.send = (channel, message) => wc.told.push({ channel, message });
  await assert.rejects(relay.open(wc), /no manifest/, 'the first end is an ordinary failure');
  assert.equal(wc.told.length, 0);
  const second = await relay.open(wc);
  assert.deepEqual(Object.keys(second), ['launchFailed'], 'the answer is an explicit result, not a rejection');
  assert.equal(second.launchFailed.exitCode, 2);
  assert.match(wc.told.at(-1).message.failure.message, /exited with code 2/);
});

test('open rejects immediately if the socket closes before opening and cleans up open-phase listeners', async () => {
  const sockets = [];
  let failFirst = true;
  const relay = new CorePortRelay({
    coreWindowScope: async () => 1,
    endpointFor: async () => [
      { slot: 'primary', url: 'ws://127.0.0.1:1/rpc', token: 'tok', target: 'local', role: 'main' },
    ],
    createSocket: () => {
      const socket = new FakeSocket();
      sockets.push(socket);
      if (failFirst) {
        failFirst = false;
        queueMicrotask(() => socket.emit('close', 1006, Buffer.from('dropped')));
      } else {
        queueMicrotask(() => socket.emit('open'));
      }
      return socket;
    },
    createChannel: () => ({ port1: new FakePort(), port2: new FakePort() }),
    log: () => {},
  });
  const wc = webContents();
  await assert.rejects(relay.open(wc), /closed before opening.*1006.*dropped/);
  assert.equal(sockets[0].terminated, true);
  assert.equal(sockets[0].listenerCount('open'), 0);
  assert.equal(sockets[0].listenerCount('unexpected-response'), 0);
  assert.equal(sockets[0].listenerCount('error'), 1);
  assert.equal(sockets[0].listenerCount('close'), 1);

  const opened = await relay.open(wc);
  assert.equal(typeof opened.generation, 'number');
  assert.equal(sockets[1].listenerCount('open'), 0);
  assert.equal(sockets[1].listenerCount('unexpected-response'), 0);
  assert.equal(sockets[1].listenerCount('error'), 1);
  assert.equal(sockets[1].listenerCount('close'), 1);
});
