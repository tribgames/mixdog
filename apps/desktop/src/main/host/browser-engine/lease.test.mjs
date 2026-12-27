import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createLeases, LOCAL_INPUT_QUIET_MS } from './lease.ts';

/** A clock the test drives: timers fire when `advance` passes their time. */
function fakeClock() {
  let now = 1_000_000;
  let next = 0;
  const timers = new Map();
  return {
    now: () => now,
    setTimer(fn, ms) {
      const id = ++next;
      timers.set(id, { at: now + ms, fn });
      return id;
    },
    clearTimer: (id) => timers.delete(id),
    advance(ms) {
      const to = now + ms;
      for (;;) {
        const due = [...timers].filter(([, t]) => t.at <= to).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        timers.delete(due[0]);
        now = due[1].at;
        due[1].fn();
      }
      now = to;
    },
    pending: () => timers.size,
  };
}

const tick = () => new Promise((resolve) => setImmediate(resolve));

function harness() {
  const clock = fakeClock();
  const notes = [];
  const notifications = new Map();
  const closers = [];
  const connection = {
    notify: (method, params) => notes.push({ method, params }),
    handleNotification: (method, handler) => notifications.set(method, handler),
    onClose: (listener) => closers.push(listener),
  };
  const ctx = { page: (pageId) => (pageId === 'p1' || pageId === 'p2' ? {} : undefined) };
  const leases = createLeases(connection, ctx, clock);
  return {
    clock,
    notes,
    leases,
    release: (params) => notifications.get('host/browser/lease/release')(params),
    close: () =>
      closers.forEach((close) => {
        close();
      }),
  };
}

test('a person input aborts the agent call on that page with -32012 and says so', async () => {
  const h = harness();
  const call = await h.leases.beginCall('p1');
  const other = await h.leases.beginCall('p2');
  h.leases.onUserInput('p1', 'key');
  assert.equal(call.signal.aborted, true);
  assert.equal(call.signal.reason.code, -32012);
  assert.equal(other.signal.aborted, false);
  assert.equal(h.notes.length, 1);
  assert.equal(h.notes[0].method, 'host/browser/userInput');
  const params = h.notes[0].params;
  assert.deepEqual([params.pageId, params.held, params.reason, params.seq], ['p1', true, 'key', 1]);
  assert.equal(typeof params.until, 'number');
});

test('claims during the quiet window wait for it, start in the order they came, and more input extends it', async () => {
  const h = harness();
  const order = [];
  h.leases.onUserInput('p1', 'pointer');
  const first = h.leases.acquire('p1', 'c1', 5_000).then((id) => {
    order.push('c1');
    return id;
  });
  const lease = h.leases.acquire('p1', 'c2', 5_000).then((id) => {
    order.push('c2');
    return id;
  });
  h.clock.advance(LOCAL_INPUT_QUIET_MS - 1);
  await tick();
  assert.deepEqual(order, []);
  // More input restarts the window.
  h.leases.onUserInput('p1', 'key');
  h.clock.advance(LOCAL_INPUT_QUIET_MS - 1);
  await tick();
  assert.equal(h.notes.at(-1).params.held, true);
  assert.deepEqual(order, [], 'the first window has passed, the second has not');
  h.clock.advance(2);
  const last = h.notes.at(-1).params;
  assert.equal(last.held, false);
  assert.equal(last.until, undefined);
  assert.ok(last.seq > h.notes[0].params.seq);
  assert.ok((await first).startsWith('lease-p1-'));
  assert.ok((await lease).startsWith('lease-p1-'));
  assert.deepEqual(order, ['c1', 'c2']);
});

test('a lease is dropped by the person, by its release, and by its ttl', async () => {
  const h = harness();
  const id = await h.leases.acquire('p1', 'c1', 5_000);
  assert.equal(h.leases.leaseOn('p1'), id);
  h.release({ pageId: 'p1', leaseId: 'other' });
  assert.equal(h.leases.leaseOn('p1'), id);
  h.release({ pageId: 'p1', leaseId: id });
  assert.equal(h.leases.leaseOn('p1'), undefined);
  await h.leases.acquire('p1', 'c2', 100);
  h.clock.advance(101);
  assert.equal(h.leases.leaseOn('p1'), undefined);
  await h.leases.acquire('p1', 'c3', 5_000);
  h.leases.onUserInput('p1', 'takeover');
  assert.equal(h.leases.leaseOn('p1'), undefined);
  assert.throws(() => h.release({ pageId: 'p1' }), { code: -32602 });
  await assert.rejects(h.leases.acquire('p9', 'c', 1), { code: -32011 });
});

test('the connection closing drops every lease, stops the timers and ends the calls', async () => {
  const h = harness();
  const call = await h.leases.beginCall('p1');
  await h.leases.acquire('p2', 'c', 60_000);
  h.leases.onUserInput('p1', 'key');
  const waiting = h.leases.acquire('p1', 'c1', 5_000);
  h.close();
  assert.equal(call.signal.aborted, true);
  await assert.rejects(waiting, /connection closed/);
  assert.equal(h.leases.leaseOn('p2'), undefined);
  assert.equal(h.clock.pending(), 0);
  const before = h.notes.length;
  h.leases.onUserInput('p1', 'key');
  assert.equal(h.notes.length, before);
});
