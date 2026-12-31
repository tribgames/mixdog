import test from 'node:test';
import assert from 'node:assert/strict';

import { bindRequestedAddress, requestBrowserPage } from './browser-page-request.ts';

function fakeGuest(ready) {
  const listeners = new Set();
  return {
    ready,
    getWebContentsId() {
      if (!this.ready) throw new Error('not attached');
      return 7;
    },
    addEventListener(_type, listener) {
      listeners.add(listener);
    },
    removeEventListener(_type, listener) {
      listeners.delete(listener);
    },
    domReady() {
      this.ready = true;
      for (const listener of [...listeners]) listener();
    },
    listenerCount: () => listeners.size,
  };
}

test('an address requested before the pane exists loads once when the guest appears', () => {
  requestBrowserPage('early', 'http://localhost:1/');
  let guest = null;
  const loaded = [];
  const binding = bindRequestedAddress(
    'early',
    () => guest,
    ({ url }) => {
      loaded.push(url);
      return true;
    }
  );
  assert.deepEqual(loaded, []);
  guest = fakeGuest(true);
  binding.sync();
  binding.sync();
  assert.deepEqual(loaded, ['http://localhost:1/']);
  binding.dispose();
  // Settled: a later pane for the session does not replay it.
  const again = [];
  bindRequestedAddress(
    'early',
    () => guest,
    ({ url }) => {
      again.push(url);
      return true;
    }
  ).dispose();
  assert.deepEqual(again, []);
});
