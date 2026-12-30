import assert from 'node:assert/strict';
import test from 'node:test';

const storage = new Map();
globalThis.window = {
  localStorage: {
    getItem: (key) => (storage.has(key) ? storage.get(key) : null),
    setItem: (key, value) => {
      storage.set(key, String(value));
    },
    removeItem: (key) => {
      storage.delete(key);
    },
  },
};

const {
  cachedModelRow,
  invalidateSharedModelCatalogRequest,
  readCachedModelCatalog,
  requestModelCatalog,
  subscribeModelCatalogInvalidation,
  writeCachedModelCatalog,
} = await import('./model-catalog-cache.ts');

const CATALOG = [
  {
    provider: 'openai',
    model: 'gpt-catalog-share-test',
    display: 'Catalog share test',
    effortOptions: [{ value: 'high', label: 'High' }],
  },
];

/** Desktop API stub whose two catalog reads fail for the first `failures`
 *  attempts and succeed afterwards. */
function stubApi({ failures = 0 } = {}) {
  const calls = { models: 0, modelOptions: [], setup: 0 };
  return {
    calls,
    async listProviderModels(options) {
      calls.models += 1;
      calls.modelOptions.push(options);
      if (calls.models <= failures) throw new Error('catalog boom');
      return CATALOG;
    },
    async invokeCapability() {
      calls.setup += 1;
      if (calls.setup <= failures) throw new Error('setup boom');
      return { value: { api: [{ id: 'openai', authenticated: true }] }, snapshot: null };
    },
  };
}

test.beforeEach(() => {
  storage.clear();
  invalidateSharedModelCatalogRequest();
});

test('a catalog saved with the old full-window ACP default cannot override the new default', () => {
  const model = { provider: 'acp-antigravity', model: 'gemini-4-neon', maxContextWindow: 1_048_576 };
  storage.set(
    'mixdog.desktop-model-catalog.v2',
    JSON.stringify({ updatedAt: 1, models: [{ ...model, contextWindow: 1_048_576 }] })
  );
  assert.deepEqual(readCachedModelCatalog(), { models: [], updatedAt: 0 });
  writeCachedModelCatalog([{ ...model, contextWindow: 500_000 }]);
  const [restored] = readCachedModelCatalog().models;
  assert.equal(restored.contextWindow, 500_000);
  assert.equal(restored.maxContextWindow, 1_048_576);
});

test('an obsolete mixed v3 catalog cannot seed the picker after upgrade', () => {
  const base = { provider: 'acp-antigravity', model: 'gemini-4-neon' };
  storage.set(
    'mixdog.desktop-model-catalog.v3',
    JSON.stringify({ updatedAt: 1, models: [base, { ...base, model: 'gemini-4-neon-high' }] })
  );
  assert.deepEqual(readCachedModelCatalog(), { models: [], updatedAt: 0 });
});

test('a v4 catalog, saved before a listing said who takes audio or video, is read again', () => {
  storage.set(
    'mixdog.desktop-model-catalog.v4',
    JSON.stringify({ updatedAt: Date.now(), models: [{ provider: 'openai', model: 'deaf' }] })
  );
  assert.deepEqual(readCachedModelCatalog(), { models: [], updatedAt: 0 });
  assert.equal(cachedModelRow('openai', 'deaf'), undefined);
});

test('a failed catalog request is retried by the next caller', async () => {
  let fullAttempts = 0;
  const api = {
    async listProviderModels({ quick }) {
      if (quick) return CATALOG;
      fullAttempts += 1;
      if (fullAttempts === 1) throw new Error('catalog boom');
      return CATALOG;
    },
    async invokeCapability() {
      return { value: null, snapshot: null };
    },
  };
  const failed = requestModelCatalog(api);
  assert.deepEqual(
    (await failed.quick).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  await assert.rejects(failed.full, /catalog boom/);
  await failed.setup;

  const retried = requestModelCatalog(api);
  assert.notEqual(retried, failed);
  assert.deepEqual(
    (await retried.quick).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  assert.deepEqual(
    (await retried.full).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  await retried.setup;
  assert.equal(fullAttempts, 2);
});

test('a partial full catalog expires at its retry time, wakes consumers, and refetches', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 10_000_000 });
  let partial = true;
  const api = stubApi();
  api.listProviderModels = async (options) => {
    api.calls.models += 1;
    api.calls.modelOptions.push(options);
    if (!partial) return CATALOG;
    return CATALOG.map((row) => ({
      ...row,
      catalogPartial: true,
      catalogMissing: ['offline-provider'],
      catalogRetryAt: Date.now() + 30_000,
    }));
  };
  let woken = 0;
  const unsubscribe = subscribeModelCatalogInvalidation(() => {
    woken += 1;
  });
  t.after(unsubscribe);
  const first = requestModelCatalog(api);
  await Promise.all([first.full, first.setup]);
  assert.equal(requestModelCatalog(api), first, 'shared until the retry time');
  t.mock.timers.tick(29_999);
  assert.equal(requestModelCatalog(api), first);
  partial = false;
  t.mock.timers.tick(1);
  await Promise.resolve();
  assert.equal(woken, 1, 'mounted pickers are woken to read again');
  const next = requestModelCatalog(api);
  assert.notEqual(next, first);
  assert.deepEqual(
    (await next.full).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  assert.equal(api.calls.models, 4, 'the refetch goes to the daemon instead of the 30s answer cache');
  assert.equal(requestModelCatalog(api), next, 'a complete answer is shared again');
});

test('late success from an invalidated request cannot overwrite the current catalog', async () => {
  let releaseOld, signalStarted;
  const started = new Promise((resolve) => {
    signalStarted = resolve;
  });
  const oldFull = new Promise((resolve) => {
    releaseOld = resolve;
  });
  let attempts = 0;
  const api = {
    listProviderModels({ quick }) {
      if (quick) return Promise.resolve([]);
      if (++attempts === 1) {
        signalStarted();
        return oldFull;
      }
      return Promise.resolve([{ provider: 'test', model: 'new' }]);
    },
  };
  const old = requestModelCatalog(api);
  await started;
  invalidateSharedModelCatalogRequest();
  const current = requestModelCatalog(api);
  await current.full;
  releaseOld([{ provider: 'test', model: 'old' }]);
  await old.full;
  assert.equal(old.isCurrent(), false);
  assert.equal(current.isCurrent(), true);
  assert.equal(readCachedModelCatalog().models[0].model, 'new');
});

test('one API object cannot share a catalog across device routes', async () => {
  const api = stubApi();
  window.location = { pathname: '/d/a/', protocol: 'https:', origin: 'https://relay.test' };
  try {
    const first = requestModelCatalog(api);
    await first.full;
    window.location.pathname = '/d/b/';
    assert.deepEqual(readCachedModelCatalog().models, []);
    const second = requestModelCatalog(api);
    assert.notEqual(first, second);
    assert.equal(first.isCurrent(), false);
    await second.full;
  } finally {
    delete window.location;
  }
});

test('an empty boot catalog is asked again soon and never replaces the stored catalog (#205)', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  writeCachedModelCatalog(CATALOG);
  const api = stubApi();
  let answers = 0;
  api.listProviderModels = async () => (answers++ < 2 ? [] : CATALOG); // quick + full of the first request
  let woken = 0;
  const unsubscribe = subscribeModelCatalogInvalidation(() => {
    woken += 1;
  });
  t.after(unsubscribe);

  const first = requestModelCatalog(api);
  assert.deepEqual(await first.full, []);
  assert.deepEqual(
    readCachedModelCatalog().models.map((entry) => entry.model),
    [CATALOG[0].model],
    'the empty answer did not overwrite the stored catalog'
  );
  assert.equal(requestModelCatalog(api), first, 'shared until its retry time');

  t.mock.timers.tick(31_000);
  await Promise.resolve();
  assert.equal(woken, 1, 'mounted pickers are woken at the retry time');
  const retry = requestModelCatalog(api);
  assert.notEqual(retry, first, 'an empty answer is not held for a day');
  assert.equal((await retry.full)[0].model, CATALOG[0].model);
});
