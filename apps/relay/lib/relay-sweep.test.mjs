import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { sweepLegs } from '../server.mjs';
import {
  INGRESS_STALL_TIMEOUT_MS,
  noteIngressDelivery,
  relayIngressStats,
  releaseIngressLeg,
  trackLegIngress,
} from './relay-transport.mjs';

function leg(extra = {}) {
  const socket = {
    isAlive: true,
    pings: 0,
    terminated: false,
    ping() {
      this.pings += 1;
    },
    terminate() {
      this.terminated = true;
    },
    close() {},
    ...extra,
  };
  return socket;
}

test('delivering a small frame keeps the reservation of a large frame arriving in the same chunk', (t) => {
  function reader() {
    const socket = leg({ OPEN: 1, readyState: 1, close: t.mock.fn(), pause() {}, resume() {} });
    const raw = new EventEmitter();
    trackLegIngress(socket, raw, { ceiling: 8, reservation: 8, window: 2 });
    t.after(() => releaseIngressLeg(socket));
    return { raw, socket };
  }
  for (const stalled of [false, true]) {
    const first = reader();
    const second = reader();
    // A complete empty frame, then the head of a frame larger than the free window.
    first.raw.emit('data', Buffer.from([0x82, 0, 0x82, 4, 1]));
    noteIngressDelivery(first.socket);
    assert.equal(first.socket.ingress.holding, true);
    assert.equal(relayIngressStats().reserved, 8);
    second.raw.emit('data', Buffer.from([0x82, 4, 1]));
    assert.equal(second.socket.ingress.waiting, true);
    if (stalled) {
      first.socket.ingress.progressAt = Date.now() - INGRESS_STALL_TIMEOUT_MS - 1;
      sweepLegs({ clients: [first.socket] });
      assert.deepEqual(first.socket.close.mock.calls[0].arguments, [4008, 'slow producer']);
    } else {
      first.raw.emit('data', Buffer.alloc(3));
      assert.equal(first.socket.ingress.holding, true);
      noteIngressDelivery(first.socket);
    }
    assert.equal(first.socket.ingress.holding, false);
    assert.equal(second.socket.ingress.holding, true);
    second.raw.emit('data', Buffer.alloc(3));
    noteIngressDelivery(second.socket);
    assert.equal(relayIngressStats().reserved, 0);
  }
});

test('a leg that never answers its ping is terminated on the next sweep', () => {
  const dead = leg();
  const wss = { clients: new Set([dead]) };
  sweepLegs(wss);
  assert.equal(dead.pings, 1);
  assert.equal(dead.terminated, false);
  sweepLegs(wss);
  assert.equal(dead.terminated, true);
});

test('a leg draining a queue, or paused by backpressure, gets extra windows before it is cut', () => {
  for (const busy of [{ bufferedAmount: 4096 }, { legPausedUplink: true }, { legPausedIngress: true }]) {
    const slow = leg(busy);
    const wss = { clients: new Set([slow]) };
    sweepLegs(wss);
    sweepLegs(wss);
    sweepLegs(wss);
    assert.equal(slow.terminated, false, JSON.stringify(busy));
    sweepLegs(wss);
    assert.equal(slow.terminated, true, `${JSON.stringify(busy)} is still bounded`);
  }
});

test('answering a ping restores the full grace for the next stall', () => {
  const slow = leg({ bufferedAmount: 10 });
  const wss = { clients: new Set([slow]) };
  sweepLegs(wss);
  sweepLegs(wss);
  slow.isAlive = true; // pong arrived
  sweepLegs(wss);
  sweepLegs(wss);
  sweepLegs(wss);
  assert.equal(slow.terminated, false);
});

test('sweep termination logs which connection it cut', (t) => {
  const lines = [];
  t.mock.method(console, 'log', (line) => lines.push(String(line)));
  const dead = leg({ sweepTarget: 'role=desktop device=abcdef01' });
  const wss = { clients: new Set([dead]) };
  sweepLegs(wss);
  sweepLegs(wss);
  assert.equal(dead.terminated, true);
  assert.ok(lines.includes('[relay] sweep terminated leg role=desktop device=abcdef01'), lines.join('\n'));
});
