import assert from 'node:assert/strict';
import test from 'node:test';
import { subscribeModelCatalogInvalidation } from './model-catalog-cache.ts';
import {
  PROVIDER_MODELS_INSTANCE_ID,
  resetSidebarReferenceCache,
  subscribeProviderModelsSync,
} from './sidebar-reference-cache.ts';

const tick = () => new Promise((resolve) => setImmediate(resolve));

function fakeHost() {
  const listeners = new Set();
  const notified = [];
  return {
    notified,
    emit: (change) => {
      for (const listener of listeners) listener(change);
    },
    api: {
      notifyProviderModelsChanged: (origin) => notified.push(origin),
      subscribeProviderModelsChanged: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
  };
}

test('a peer notification reloads pickers without echoing; own echo is ignored', async () => {
  resetSidebarReferenceCache();
  const host = fakeHost();
  globalThis.window = { mixdogDesktop: host.api };
  let woke = 0;
  const unwatch = subscribeModelCatalogInvalidation(() => {
    woke += 1;
  });
  const unsubscribe = subscribeProviderModelsSync(host.api);
  try {
    host.emit({ origin: PROVIDER_MODELS_INSTANCE_ID });
    await tick();
    assert.equal(woke, 0, 'own echo does not reload a second time');

    host.emit({ origin: 'another-window' });
    await tick();
    assert.equal(woke, 1, 'peer change invalidates the shared catalog');
    assert.deepEqual(host.notified, [], 'receipt never notifies main again');
  } finally {
    unsubscribe();
    unwatch();
    delete globalThis.window;
  }
});
