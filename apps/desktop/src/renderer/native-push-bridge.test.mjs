import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createNativePushHost,
  drainNativeNotificationActions,
  subscribeNativeNotificationActions,
} from './native-push-bridge.ts';
import { withPhoneApi } from './test-support/phone-api-rig.mjs';

/** What the stand-ins below changed (a parked action acknowledged, an answer attempted): each change re-checks the waits. */
const changes = new Set();
const changed = () => {
  for (const check of [...changes]) check();
};
/** Resolves once `condition()` holds after a change; fails naming `what` once 5 s pass without it. */
const until = (condition, what = 'condition') =>
  new Promise((resolve, reject) => {
    if (condition()) return resolve();
    const check = () => {
      if (!condition()) return;
      changes.delete(check);
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      changes.delete(check);
      reject(new Error(`${what} did not settle within 5 s`));
    }, 5_000);
    changes.add(check);
  });

const nativeWith = (handlers) => ({
  platform: 'android',
  version: '1.0.0',
  call: async (method) => handlers[method](),
});

// Node's version (b6f10295a) set the flag from the relay challenge of each leg (remote-shim-socket.ts:292 and :389). On the phone the flag is
// the context's `peerNativePush`, set from the core's capabilities each time a connection is ready (apps/mobile/src/phone-boot.ts applyFlags,
// phone-capabilities.ts peerFlagsOf); the host reads it on the product's shim context.
test('the shim host reads the live capability flag and calls registerNativePush', async () => {
  await withPhoneApi({}, async ({ ctx }) => {
    const host = createNativePushHost(ctx);
    assert.equal(host.available(), false);
    ctx.peerNativePush = true;
    assert.equal(host.available(), true);
    ctx.peerNativePush = false;
    assert.equal(host.available(), false);
  });
});

test('registerNativePush sends exactly the contract fields', async () => {
  const calls = [];
  const host = createNativePushHost({
    peerNativePush: true,
    call: async (method, params) => {
      calls.push([method, params]);
    },
  });
  await host.register({ platform: 'apns', token: 't', publicKey: 'k', extra: 'x' });
  await host.register({ platform: 'apns', token: 't', publicKey: 'k', sandbox: true });
  assert.deepEqual(calls, [
    ['registerNativePush', [{ platform: 'apns', token: 't', publicKey: 'k' }]],
    ['registerNativePush', [{ platform: 'apns', token: 't', publicKey: 'k', sandbox: true }]],
  ]);
});

/** The host's notification answer (remote-session-methods answerApprovalNotification). */
const answering = (answer) => {
  const answered = [];
  return {
    answered,
    host: {
      available: () => true,
      register: async () => {},
      answerApproval: async (sessionId, id, action) => {
        answered.push([sessionId, id, action]);
        try {
          return typeof answer === 'function' ? answer() : answer;
        } finally {
          changed();
        }
      },
    },
  };
};

test('parked actions are delivered once, approvals answer through the host’s notification method', async () => {
  const queue = [
    { action: 'allow', sessionId: 's1', approvalId: 'a1' },
    { action: 'deny', sessionId: 's2', approvalId: 'a2' },
    { action: 'open', sessionId: 's3' },
  ];
  const native = nativeWith({ takePendingAction: () => queue.shift() ?? null });
  const { host, answered } = answering('answered');
  // Published before anyone subscribes: held for the React subscriber.
  assert.equal(await drainNativeNotificationActions({ native, host }), 3);
  assert.deepEqual(answered, [
    ['s1', 'a1', 'allow'],
    ['s2', 'a2', 'deny'],
  ]);
  const opened = [];
  const stop = subscribeNativeNotificationActions((action) => opened.push(action.sessionId));
  assert.deepEqual(opened, ['s1', 's2', 's3']);
  stop();
  const later = [];
  const stopLater = subscribeNativeNotificationActions((action) => later.push(action.sessionId));
  assert.deepEqual(later, []);
  stopLater();
});

test('an approval whose call is cut off by the reconnect is sent again, and an answer ends the retries', async () => {
  const queue = [{ action: 'allow', sessionId: 's1', approvalId: 'a1' }];
  const native = nativeWith({ takePendingAction: () => queue.shift() ?? null });
  let calls = 0;
  let answered;
  const done = new Promise((resolve) => (answered = resolve));
  const { host } = answering(() => {
    calls += 1;
    if (calls < 3) throw new Error('Remote connection interrupted.');
    answered();
    return 'settled'; // already settled / stale: an answer, not a failure
  });
  assert.equal(await drainNativeNotificationActions({ native, host, retryDelayMs: 1 }), 1);
  await done;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 3);
  assert.equal(await drainNativeNotificationActions({ native, host, retryDelayMs: 1 }), 0);
});

const parkedShell = (items) => ({
  platform: 'android',
  version: '1.0.0',
  call: async (method, args) => {
    if (method === 'peekPendingActions') {
      return items.filter((a) => !a.hostId || a.hostId === args.hostId);
    }
    if (method === 'ackPendingAction') {
      const at = items.findIndex((a) => a.id === args.id);
      if (at >= 0) items.splice(at, 1);
      changed();
      return true;
    }
    throw new Error(`unexpected ${method}`);
  },
});

test('only the connected host takes its actions; other hosts stay parked, and ack follows the answer', async () => {
  const items = [
    { id: 'h-a1', action: 'allow', sessionId: 's1', approvalId: 'a1', hostId: 'hostA' },
    { id: 'h-b1', action: 'deny', sessionId: 's2', approvalId: 'a2', hostId: 'hostB' },
    { id: 'h-open', action: 'open', sessionId: 's3', hostId: 'hostA' },
  ];
  const native = parkedShell(items);
  // A wrong or stale approval is still an answer.
  const { host, answered } = answering('settled');
  assert.equal(await drainNativeNotificationActions({ native, host, hostId: 'hostA' }), 2);
  await until(() => items.length === 1);
  assert.deepEqual(answered, [['s1', 'a1', 'allow']]);
  assert.deepEqual(
    items.map((a) => a.id),
    ['h-b1']
  );
});

test('an approval nobody answered stays parked and is retried by the next drain', async () => {
  const items = [{ id: 'unanswered-1', action: 'allow', sessionId: 's1', approvalId: 'a1', hostId: 'hostA' }];
  const native = parkedShell(items);
  let fail = true;
  let calls = 0;
  const { host } = answering(() => {
    calls += 1;
    if (fail) throw new Error('Remote connection interrupted.');
    return 'answered';
  });
  await drainNativeNotificationActions({ native, host, hostId: 'hostA', retryDelayMs: 1 });
  await until(() => calls === 4);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(items.length, 1);
  fail = false;
  await drainNativeNotificationActions({ native, host, hostId: 'hostA', retryDelayMs: 1 });
  await until(() => items.length === 0);
  assert.equal(calls, 5);
});

test('an Allow the host answers "open" is acknowledged once and its session opened, never retried', async () => {
  const items = [{ id: 'pay-1', action: 'allow', sessionId: 's9', approvalId: 'p1', hostId: 'hostA' }];
  const native = parkedShell(items);
  const { host, answered } = answering('open');
  const opened = [];
  const stop = subscribeNativeNotificationActions((action) => opened.push(action.sessionId));
  // What earlier drains published with nobody listening.
  opened.length = 0;
  try {
    await drainNativeNotificationActions({ native, host, hostId: 'hostA', retryDelayMs: 1 });
    await until(() => items.length === 0);
    assert.deepEqual(answered, [['s9', 'p1', 'allow']]);
    assert.deepEqual(opened, ['s9'], 'the app opens on the approval, to be decided there');
  } finally {
    stop();
  }
});
