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

test('a call of a command that already has its page is refused while the person holds it, and never resumes', async () => {
  const h = harness();
  h.leases.onUserInput('p1', 'pointer');
  assert.throws(() => h.leases.beginCall('p1'), { code: -32012 });
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  assert.equal(h.notes.at(-1).params.held, false);
  h.leases.beginCall('p1').end();
});

test('a waiting claim ends with its caller cancellation, or as gone when the page closes, and other pages do not wait', async () => {
  const h = harness();
  h.leases.onUserInput('p1', 'key');
  const controller = new AbortController();
  const cancelled = h.leases.acquire('p1', 'c0', 5_000, controller.signal);
  const gone = h.leases.acquire('p1', 'c1', 5_000);
  const other = h.leases.beginCall('p2');
  other.end();
  controller.abort(new Error('turn stopped'));
  await assert.rejects(cancelled, (error) => error.message === 'turn stopped' && error.code === undefined);
  h.leases.forget('p1');
  await assert.rejects(gone, { code: -32011 });
  assert.deepEqual([h.notes.at(-1).params.pageId, h.notes.at(-1).params.held], ['p1', false], 'the core lets go too');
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

test('person input runs one at a time in the order it came, and waits for the aborted agent call', async () => {
  const h = harness();
  const order = [];
  const call = await h.leases.beginCall('p1');
  const gates = [];
  const op = (name) => () =>
    new Promise((resolve) => {
      order.push(`start ${name}`);
      gates.push(() => {
        order.push(`end ${name}`);
        resolve(name);
      });
    });
  const a = h.leases.executeLocal('p1', op('a'), { takeover: true, reason: 'key' });
  const b = h.leases.executeLocal('p1', op('b'), { takeover: true, reason: 'key' });
  await tick();
  assert.deepEqual(order, [], 'the aborted agent call has not ended yet');
  call.end();
  await tick();
  assert.deepEqual(order, ['start a']);
  gates[0]();
  await tick();
  gates[1]();
  assert.deepEqual([await a, await b], ['a', 'b']);
  assert.deepEqual(order, ['start a', 'end a', 'start b', 'end b']);
});

test('hover is dropped while an agent call runs, and cancels nothing', async () => {
  const h = harness();
  const call = await h.leases.beginCall('p1');
  let ran = false;
  const result = await h.leases.executeLocal('p1', async () => (ran = true), { takeover: false, dropIfBusy: true });
  assert.equal(result, undefined);
  assert.equal(ran, false);
  assert.equal(call.signal.aborted, false);
  assert.equal(h.notes.length, 0);
  call.end();
  assert.equal(await h.leases.executeLocal('p1', async () => 'moved', { takeover: false, dropIfBusy: true }), 'moved');
});

test('an input that waited longer than its bound expires unsent', async () => {
  const h = harness();
  const first = h.leases.executeLocal('p1', () => new Promise(() => {}), { takeover: true, reason: 'pointer' });
  first.catch(() => {});
  let ran = false;
  const late = h.leases.executeLocal('p1', async () => (ran = true), {
    takeover: true,
    maxWaitMs: 2_000,
    reason: 'key',
  });
  const failure = assert.rejects(late, /expired/);
  h.clock.advance(2_001);
  await failure;
  assert.equal(ran, false);
});

test('a pressed pointer holds the page until it is released, or its gesture expires', async () => {
  const h = harness();
  await h.leases.executeLocal('p1', async () => 1, { takeover: true, held: true, reason: 'pointer' });
  let begun = false;
  const waiting = h.leases.acquire('p1', 'c1', 5_000).then((id) => {
    begun = true;
    return id;
  });
  h.clock.advance(LOCAL_INPUT_QUIET_MS * 5);
  await tick();
  assert.equal(h.notes.at(-1).params.held, true, 'still pressed');
  assert.equal(begun, false);
  await h.leases.executeLocal('p1', async () => 1, { takeover: true, held: false, reason: 'pointer' });
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  assert.equal(h.notes.at(-1).params.held, false);
  await waiting;

  await h.leases.executeLocal('p2', async () => 1, { takeover: true, held: true, reason: 'pointer' });
  h.clock.advance(60_000);
  assert.equal(h.notes.at(-1).params.pageId, 'p2');
  assert.equal(h.notes.at(-1).params.held, false, 'an unreleased press expires');
});

test('a held dialog or picker keeps the page until released', async () => {
  const h = harness();
  const release = h.leases.hold('p1', 'filePicker');
  let begun = false;
  const waiting = h.leases.acquire('p1', 'c1', 5_000).then((id) => {
    begun = true;
    return id;
  });
  h.clock.advance(10_000);
  await tick();
  assert.equal(begun, false);
  release();
  release();
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  assert.equal(h.notes.at(-1).params.held, false);
  await waiting;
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

test('person input still runs after the connection closed, unannounced', async () => {
  const h = harness();
  h.close();
  assert.equal(await h.leases.executeLocal('p1', async () => 'typed', { takeover: true, reason: 'key' }), 'typed');
  h.leases.hold('p1', 'dialog')();
  assert.equal(h.notes.length, 0);
  assert.equal(h.clock.pending(), 0);
});

test('an immediate input or a picker lets go of a pressed pointer, as the queue does', async () => {
  const h = harness();
  await h.leases.executeLocal('p1', async () => 1, { takeover: true, held: true, reason: 'pointer' });
  h.leases.onUserInput('p1', 'takeover');
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  assert.equal(h.notes.at(-1).params.held, false);
  (await h.leases.beginCall('p1')).end();
});

test('userInput seq keeps rising after an idle page state is dropped', () => {
  const h = harness();
  h.leases.onUserInput('p1', 'key');
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  h.leases.onUserInput('p1', 'key');
  const seqs = h.notes.map((note) => note.params.seq);
  assert.deepEqual(seqs, [1, 2, 3]);
});

/** Leases over a `drive` that records which pages are driven now and how often each was let go. */
function drivenHarness() {
  const clock = fakeClock();
  const notifications = new Map();
  const closers = [];
  const connection = {
    notify: () => {},
    handleNotification: (method, handler) => notifications.set(method, handler),
    onClose: (listener) => closers.push(listener),
  };
  const ctx = { page: (pageId) => (pageId === 'p1' || pageId === 'p2' ? {} : undefined) };
  const driving = [];
  const log = [];
  const leases = createLeases(connection, ctx, clock, (pageId) => {
    driving.push(pageId);
    log.push(`drive ${pageId}`);
    let released = false;
    return () => {
      assert.equal(released, false, `${pageId} is let go once`);
      released = true;
      driving.splice(driving.indexOf(pageId), 1);
      log.push(`release ${pageId}`);
    };
  });
  return {
    clock,
    leases,
    driving,
    log,
    release: (params) => notifications.get('host/browser/lease/release')(params),
    close: () =>
      closers.forEach((close) => {
        close();
      }),
  };
}

test('a command drives the page it leases until it releases the lease', async () => {
  const h = drivenHarness();
  const lease = await h.leases.acquire('p1', 'c1', 5_000);
  assert.deepEqual(h.driving, ['p1'], 'the leased page is driven (console, log and accessibility up, unthrottled)');
  // A release that names another lease is not this command's.
  h.release({ pageId: 'p1', leaseId: 'lease-of-another-command' });
  assert.deepEqual(h.driving, ['p1']);
  h.release({ pageId: 'p1', leaseId: lease });
  assert.deepEqual(h.driving, []);
  assert.deepEqual(h.log, ['drive p1', 'release p1']);
});

test('the next command drives the page before the lease it replaces lets go', async () => {
  const h = drivenHarness();
  await h.leases.acquire('p1', 'c1', 5_000);
  const second = await h.leases.acquire('p1', 'c2', 5_000);
  assert.deepEqual(h.log, ['drive p1', 'drive p1', 'release p1'], 'the page never idles between two commands');
  h.leases.release('p1', second);
  assert.deepEqual(h.driving, []);
});

test('a lease that ends any other way stops driving its page', () => {
  const expired = drivenHarness();
  expired.leases.acquire('p1', 'c1', 5_000);
  expired.clock.advance(5_001);
  assert.deepEqual(expired.driving, [], 'the lease ran out');

  const taken = drivenHarness();
  taken.leases.acquire('p1', 'c1', 5_000);
  taken.leases.acquire('p2', 'c2', 5_000);
  taken.leases.onUserInput('p1', 'key');
  assert.deepEqual(taken.driving, ['p2'], 'the person took the page; the other page is still the command it serves');

  const closed = drivenHarness();
  closed.leases.acquire('p1', 'c1', 5_000);
  closed.leases.forget('p1');
  assert.deepEqual(closed.driving, [], 'the page closed');

  const ended = drivenHarness();
  ended.leases.acquire('p1', 'c1', 5_000);
  ended.leases.acquire('p2', 'c2', 5_000);
  ended.close();
  assert.deepEqual(ended.driving, [], 'the connection ended');
});

test('a page the person holds is driven by a waiting command only once it starts', async () => {
  const h = drivenHarness();
  h.leases.onUserInput('p1', 'pointer');
  const lease = h.leases.acquire('p1', 'c1', 5_000);
  await tick();
  assert.deepEqual(h.log, []);
  h.clock.advance(LOCAL_INPUT_QUIET_MS + 1);
  assert.ok((await lease).startsWith('lease-p1-'));
  assert.deepEqual(h.log, ['drive p1']);
});
