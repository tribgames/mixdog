import assert from 'node:assert/strict';
import test from 'node:test';
import { requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { setRemoteConnectionState } from './remote-connection-state.ts';

const STATE_EVENT = 'mixdog:remote-connection-state';
/** What one read that waits for the link has on it: the wait, and its deadline. */
const ONE_READ = 2;

/** A window that counts live connection-state listeners and holds timers, so a
 *  test can run a read's deadline on demand. */
class CountingWindow extends EventTarget {
  following = new Set();
  get listeners() {
    return this.following.size;
  }
  deadlines = [];
  addEventListener(type, listener) {
    if (type === STATE_EVENT) this.following.add(listener);
    super.addEventListener(type, listener);
  }
  removeEventListener(type, listener) {
    if (type === STATE_EVENT) this.following.delete(listener);
    super.removeEventListener(type, listener);
  }
  setTimeout = (callback, ms) => (ms > 1_000 ? this.deadlines.push(callback) : setTimeout(callback, ms));
  clearTimeout = clearTimeout;
}

function fixture(t, { remote = true, state = 'syncing', prefetchSession }) {
  const priorWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const priorDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
  const win = Object.assign(new CountingWindow(), {
    Event,
    mixdogDesktop: { prefetchSession },
    ...(remote ? { mixdogRemoteServer: 'https://relay.example' } : {}),
  });
  Object.defineProperty(globalThis, 'window', { configurable: true, value: win });
  Object.defineProperty(globalThis, 'document', {
    configurable: true,
    value: Object.assign(new EventTarget(), { visibilityState: 'visible', documentElement: { dataset: {} } }),
  });
  defaultSessionLaneStore.clear();
  if (state) setRemoteConnectionState(state);
  t.after(() => {
    defaultSessionLaneStore.clear();
    for (const [name, prior] of [
      ['window', priorWindow],
      ['document', priorDocument],
    ]) {
      if (prior) Object.defineProperty(globalThis, name, prior);
      else delete globalThis[name];
    }
  });
  return win;
}

test('a sync that left the lane empty still gets the normal read once connected', async (t) => {
  const calls = [];
  fixture(t, { state: 'connecting', prefetchSession: async (id) => calls.push(id) > 0 });
  const read = requestSessionRead('missed');
  setRemoteConnectionState('syncing');
  assert.deepEqual(calls, []);
  setRemoteConnectionState('connected');
  assert.equal(await read, true);
  assert.deepEqual(calls, ['missed']);
});

test('an offline read has no deadline: later asks join it, and it fetches once when the link returns', async (t) => {
  const calls = [];
  const win = fixture(t, { state: 'connecting', prefetchSession: async (id) => calls.push(id) > 0 });
  const read = requestSessionRead('offline');
  for (let ask = 1; ask <= 3; ask += 1) {
    assert.equal(requestSessionRead('offline'), read);
    assert.equal(win.listeners, ONE_READ, 'asks never pile up');
  }
  assert.equal(win.deadlines.length, 0);
  setRemoteConnectionState('connected');
  assert.equal(win.deadlines.length, 1, 'the full bound starts with the link');
  assert.equal(await read, true);
  assert.deepEqual(calls, ['offline']);
  assert.equal(win.listeners, 0);
});

test('a native window never waits on a connection state', async (t) => {
  const calls = [];
  fixture(t, { remote: false, state: 'syncing', prefetchSession: async (id) => calls.push(id) > 0 });
  assert.equal(await requestSessionRead('native'), true);
  assert.deepEqual(calls, ['native']);
});
