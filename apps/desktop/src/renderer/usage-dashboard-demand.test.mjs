import assert from 'node:assert/strict';
import test from 'node:test';
import { createRendererClock } from '../../scripts/test-renderer-clock.mjs';
import { subscribeAccountSwitches, subscribeUsageDashboard } from './usage-dashboard-store.ts';

function host(t) {
  const clock = createRendererClock();
  const win = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const now = Date.now;
  Object.defineProperty(globalThis, 'window', { configurable: true, value: clock.win });
  Date.now = () => clock.now;
  const reads = [];
  const sessions = new Set();
  clock.win.mixdogDesktop = {
    async readCapabilities(batch) {
      reads.push(batch[0].capability);
      return [{ ok: true, value: { rows: [{ id: 'openai-oauth', authenticated: true }] } }];
    },
    async invokeCapability(request) {
      reads.push(request.capability);
      return { value: { rows: [{ id: 'openai-oauth', authenticated: true }] } };
    },
    subscribeState: () => () => {},
    subscribeSessionState(listener) {
      sessions.add(listener);
      return () => sessions.delete(listener);
    },
  };
  t.after(() => {
    Date.now = now;
    if (win) Object.defineProperty(globalThis, 'window', win);
    else delete globalThis.window;
  });
  return { clock, reads, sessions };
}

test('any reader of the usage dashboard (Settings → Providers) starts it and keeps it following changes', async (t) => {
  const { clock, reads, sessions } = host(t);
  const seen = [];
  const unsubscribe = subscribeUsageDashboard((snapshot) => seen.push(snapshot.status));
  await clock.settle();
  assert.deepEqual(reads, ['getUsageDashboard'], 'subscribing reads the dashboard');
  assert.equal(sessions.size, 1, 'and follows the live state while subscribed');
  assert.ok(seen.includes('ready'), 'the reader hears the answer');
  unsubscribe();
  await clock.settle();
  assert.equal(sessions.size, 0, 'the last reader leaving lets it go');
});

test('an account-switch listener (the quota dialog) hears automatic switches with no other reader', async (t) => {
  const { clock, sessions } = host(t);
  const switched = [];
  const unsubscribe = subscribeAccountSwitches((provider) => switched.push(provider));
  await clock.settle();
  assert.equal(sessions.size, 1, 'the listener keeps account changes followed');
  const change = { provider: 'openai-oauth', accountId: 'next', at: clock.now + 1 };
  for (const listener of [...sessions]) {
    listener({ sessionId: 'lead', snapshot: { providerAccountChange: change }, frameSource: 'live' });
  }
  await clock.settle();
  assert.deepEqual(switched, ['openai-oauth']);
  unsubscribe();
  await clock.settle();
  assert.equal(sessions.size, 0);
});
