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
  agentTierRouteInModels,
  cachedAgentTierRoute,
  cachedModelRow,
  fetchProviderModels,
  invalidateSharedModelCatalogRequest,
  readCachedModelCatalog,
  releaseSettledModelCatalogRequest,
  requestModelCatalog,
  revalidateSharedModelCatalog,
  SHARED_MODEL_CATALOG_REVALIDATE_MS,
  routePickerModel,
  subscribeModelCatalogInvalidation,
  writeCachedModelCatalog,
} = await import('./model-catalog-cache.ts');
const { preferredModelEffort, routeOption } = await import('./model-route-utils.ts');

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

const settle = async () => {
  for (let round = 0; round < 10; round += 1) await new Promise((resolve) => setImmediate(resolve));
};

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

test('native Antigravity resolves only declared tiers without an exact row', () => {
  const base = {
    provider: 'acp-antigravity',
    model: 'gemini-4-neon',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'high', label: 'High' },
    ],
  };
  writeCachedModelCatalog([
    base,
    { provider: 'acp-antigravity', model: 'gemini-4-neon-low', display: 'Gemini 4 Neon (Low)' },
    { ...base, provider: 'antigravity-oauth' },
  ]);
  const neonHigh = cachedAgentTierRoute('acp-antigravity', 'gemini-4-neon-high');
  assert.deepEqual([neonHigh?.row.model, neonHigh?.effort], ['gemini-4-neon', 'high']);
  assert.equal(cachedModelRow('acp-antigravity', 'gemini-4-neon-high')?.model, 'gemini-4-neon');
  assert.equal(cachedAgentTierRoute('acp-antigravity', 'gemini-4-neon-low'), undefined);
  assert.equal(cachedModelRow('acp-antigravity', 'gemini-4-neon-low')?.display, 'Gemini 4 Neon (Low)');
  assert.equal(cachedModelRow('acp-antigravity', 'gemini-4-neon-xhigh'), undefined);
  assert.equal(cachedModelRow('antigravity-oauth', 'gemini-4-neon-high'), undefined);
});

test('agentTierRouteInModels and routePickerModel match grouped picker rows without localStorage', () => {
  const nativeBase = {
    provider: 'acp-antigravity',
    model: 'gemini-4-neon',
    display: 'Gemini 4 Neon',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'high', label: 'High' },
    ],
  };
  const externalAcp = {
    provider: 'acp-antigravity-cli',
    model: 'gemini-3.8-pro',
    display: 'Antigravity ACP · Gemini 3.8 Pro',
    runner: 'acp',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'high', label: 'High' },
    ],
  };
  const models = [
    nativeBase,
    { provider: 'acp-antigravity', model: 'gemini-4-neon-low', display: 'Gemini 4 Neon (Low)' },
    externalAcp,
    { ...nativeBase, provider: 'antigravity-oauth' },
  ];

  const nativeTier = agentTierRouteInModels(models, 'acp-antigravity', 'gemini-4-neon-high');
  assert.deepEqual([nativeTier?.row.model, nativeTier?.effort], ['gemini-4-neon', 'high']);
  assert.equal(routePickerModel('gemini-4-neon-high', nativeTier), 'gemini-4-neon');

  assert.equal(agentTierRouteInModels(models, 'acp-antigravity', 'gemini-4-neon-low'), undefined);
  assert.equal(agentTierRouteInModels(models, 'acp-antigravity', 'gemini-4-neon-xhigh'), undefined);
  assert.equal(agentTierRouteInModels(models, 'antigravity-oauth', 'gemini-4-neon-high'), undefined);

  const acpTier = agentTierRouteInModels(models, 'acp-antigravity-cli', 'gemini-3.8-pro-high');
  assert.deepEqual([acpTier?.row.model, acpTier?.effort], ['gemini-3.8-pro', 'high']);
  assert.equal(routePickerModel('gemini-3.8-pro-high', acpTier), 'gemini-3.8-pro-high');
});

test('a successful catalog request is shared instead of refetched', async () => {
  const api = stubApi();
  const first = requestModelCatalog(api);
  assert.deepEqual(
    (await first.quick).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  assert.deepEqual(
    (await first.full).map((entry) => entry.model),
    [CATALOG[0].model]
  );
  await first.setup;

  const second = requestModelCatalog(api);
  assert.deepEqual(await second.quick, await first.quick);
  assert.deepEqual(await second.full, await first.full);
  assert.deepEqual(api.calls.modelOptions, [{ quick: true }, { quick: false }]);
  assert.equal(api.calls.setup, 1);
});

test('opening a picker after the catalog answered asks the daemon again, and once while it loads', async () => {
  const api = stubApi();
  const first = requestModelCatalog(api);
  releaseSettledModelCatalogRequest();
  assert.equal(requestModelCatalog(api), first, 'a request still loading is kept');
  await Promise.all([first.full, first.setup]);
  await new Promise((resolve) => setImmediate(resolve));

  releaseSettledModelCatalogRequest();
  const reopened = requestModelCatalog(api);
  assert.notEqual(reopened, first);
  await Promise.all([reopened.full, reopened.setup]);
  assert.deepEqual(api.calls.modelOptions, [{ quick: true }, { quick: false }, { quick: true }, { quick: false }]);
});

test('an aged catalog answers at once, is read again once behind it, and its readers take the new rows', async (t) => {
  const api = stubApi();
  let rows = CATALOG;
  api.listProviderModels = async (options) => {
    api.calls.modelOptions.push(options);
    return rows;
  };
  const held = requestModelCatalog(api);
  await Promise.all([held.full, held.setup]);
  await new Promise((resolve) => setImmediate(resolve));
  const landed = new Promise((resolve) => t.after(subscribeModelCatalogInvalidation(resolve)));

  rows = [...CATALOG, { provider: 'anthropic', model: 'claude-opus-5-6', display: 'Claude Opus 5.6' }];
  const realNow = Date.now;
  t.after(() => {
    Date.now = realNow;
  });
  const aged = realNow() + SHARED_MODEL_CATALOG_REVALIDATE_MS;
  Date.now = () => aged;
  assert.equal(requestModelCatalog(api), held, 'the aged catalog answers at once');
  assert.equal(requestModelCatalog(api), held, 'and a second read while it is read again asks nothing more');
  await landed;

  const revalidated = requestModelCatalog(api);
  assert.notEqual(revalidated, held);
  assert.deepEqual(
    (await revalidated.full).map((entry) => entry.model),
    [CATALOG[0].model, 'claude-opus-5-6']
  );
  assert.deepEqual(api.calls.modelOptions, [{ quick: true }, { quick: false }, { quick: true }, { quick: false }]);
});

test('a catalog read again behind the held one keeps it when the read fails', async () => {
  const api = stubApi();
  const held = requestModelCatalog(api);
  await Promise.all([held.full, held.setup]);
  await new Promise((resolve) => setImmediate(resolve));
  let told = 0;
  const stop = subscribeModelCatalogInvalidation(() => {
    told += 1;
  });
  const asked = new Promise((resolve) => {
    api.listProviderModels = async () => {
      resolve();
      throw new Error('catalog boom');
    };
  });
  revalidateSharedModelCatalog();
  await asked;
  await new Promise((resolve) => setImmediate(resolve));
  stop();
  assert.equal(requestModelCatalog(api), held, 'the held catalog stays');
  assert.equal(told, 0, 'nothing is told');
});

for (const during of ['the first read', 'a read behind the held catalog']) {
  test(`rows pushed during ${during} are read once more when it settles`, async (t) => {
    const api = stubApi();
    let rows = CATALOG;
    let open;
    let gate;
    const hold = () => {
      gate = new Promise((resolve) => {
        open = resolve;
      });
    };
    api.listProviderModels = async (options) => {
      api.calls.modelOptions.push(options);
      const answer = rows;
      if (!options.quick) await gate;
      return answer;
    };
    t.after(subscribeModelCatalogInvalidation(() => {}));
    if (during === 'the first read') hold();
    requestModelCatalog(api);
    await settle();
    if (during !== 'the first read') {
      hold();
      revalidateSharedModelCatalog();
      await settle();
    }
    const before = api.calls.modelOptions.length;

    rows = [...CATALOG, { provider: 'anthropic', model: 'claude-opus-5-6', display: 'Claude Opus 5.6' }];
    // Every mounted reader hears the one push.
    revalidateSharedModelCatalog();
    revalidateSharedModelCatalog();
    await settle();
    assert.equal(api.calls.modelOptions.length, before, 'nothing is asked while the read is on its way');
    open();
    await settle();
    assert.deepEqual(
      (await requestModelCatalog(api).full).map((entry) => entry.model),
      [CATALOG[0].model, 'claude-opus-5-6']
    );
    assert.deepEqual(
      api.calls.modelOptions.slice(before),
      [{ quick: true }, { quick: false }],
      'one more read, no loop'
    );
  });
}

/** Runs the rest of a test as a server (ssh) window, whose provider setup is
 *  proxied from the desktop. */
function asServerWindow(t) {
  window.mixdogDesktop = { connection: { kind: 'ssh' } };
  t.after(() => {
    delete window.mixdogDesktop;
  });
}

test('a local window invalidation re-reads without forcing the daemon caches', async () => {
  const api = stubApi();
  const requests = [];
  api.invokeCapability = async (request) => {
    requests.push(request);
    return { value: { api: [{ id: 'openai', authenticated: true }] } };
  };
  await requestModelCatalog(api).setup;
  invalidateSharedModelCatalogRequest();
  const next = requestModelCatalog(api);
  await Promise.all([next.full, next.setup]);
  assert.deepEqual(
    requests.map((request) => request.args),
    [[], []]
  );
  assert.equal(
    api.calls.modelOptions.some((options) => options.force),
    false
  );
});

test('provider invalidation wakes mounted catalog consumers and refetches', async () => {
  const api = stubApi();
  const first = requestModelCatalog(api);
  await Promise.all([first.quick, first.full, first.setup]);
  let invalidations = 0;
  const unsubscribe = subscribeModelCatalogInvalidation(() => {
    invalidations += 1;
  });
  try {
    invalidateSharedModelCatalogRequest();
    await Promise.resolve();
    assert.equal(invalidations, 1);
    const refreshed = requestModelCatalog(api);
    assert.notEqual(refreshed, first);
    await Promise.all([refreshed.quick, refreshed.full, refreshed.setup]);
    assert.equal(api.calls.models, 4);
    assert.equal(api.calls.setup, 2);
  } finally {
    unsubscribe();
  }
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

test('a failing provider setup does not pin a healthy catalog', async () => {
  const api = {
    calls: 0,
    async listProviderModels() {
      return CATALOG;
    },
    async invokeCapability() {
      api.calls += 1;
      if (api.calls === 1) throw new Error('setup boom');
      return { value: null, snapshot: null };
    },
  };
  const first = requestModelCatalog(api);
  await first.quick;
  await first.full;
  await assert.rejects(first.setup, /setup boom/);

  const second = requestModelCatalog(api);
  assert.notEqual(second, first);
  assert.equal(await second.setup, null);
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

test('a partial catalog taken behind the held one expires at its retry time, whatever reads behind it are not taken', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 10_000_000 });
  const partialRows = () =>
    CATALOG.map((row) => ({ ...row, catalogPartial: true, catalogRetryAt: Date.now() + 30_000 }));
  let rows = CATALOG;
  const api = stubApi();
  api.listProviderModels = async () => rows;
  let woken = 0;
  t.after(
    subscribeModelCatalogInvalidation(() => {
      woken += 1;
    })
  );
  const complete = requestModelCatalog(api);
  await settle();
  rows = partialRows();
  revalidateSharedModelCatalog();
  await settle();
  const held = requestModelCatalog(api);
  assert.notEqual(held, complete, 'the partial catalog is taken');
  woken = 0;

  t.mock.timers.tick(10_000);
  rows = [];
  revalidateSharedModelCatalog();
  await settle();
  assert.equal(requestModelCatalog(api), held, 'an empty answer is not taken');

  t.mock.timers.tick(10_000);
  rows = partialRows();
  api.invokeCapability = async () => {
    throw new Error('setup boom');
  };
  revalidateSharedModelCatalog();
  await settle();
  assert.equal(requestModelCatalog(api), held, 'nor is one whose setup read failed');

  t.mock.timers.tick(9_999);
  await settle();
  assert.equal(woken, 0);
  t.mock.timers.tick(1);
  await settle();
  assert.equal(woken, 1, "mounted pickers are woken at the held catalog's retry time");
  assert.notEqual(requestModelCatalog(api), held);
});

test('a completed catalog fetch survives in browser storage', async () => {
  const api = stubApi();
  await requestModelCatalog(api).full;
  assert.deepEqual(
    readCachedModelCatalog().models.map((entry) => entry.model),
    [CATALOG[0].model]
  );
});

test('the quick catalog resolves before the full catalog starts and never replaces complete storage', async () => {
  let releaseQuick;
  let releaseFull;
  const quickGate = new Promise((resolve) => {
    releaseQuick = resolve;
  });
  const fullGate = new Promise((resolve) => {
    releaseFull = resolve;
  });
  const calls = [];
  const api = {
    async listProviderModels({ quick }) {
      calls.push(quick ? 'quick' : 'full');
      await (quick ? quickGate : fullGate);
      return CATALOG;
    },
  };

  const request = requestModelCatalog(api);
  await Promise.resolve();
  assert.deepEqual(calls, ['quick']);
  releaseQuick();
  await request.quick;
  await Promise.resolve();
  assert.deepEqual(calls, ['quick', 'full']);
  assert.deepEqual(readCachedModelCatalog().models, []);
  releaseFull();
  await request.full;
  assert.deepEqual(
    readCachedModelCatalog().models.map((entry) => entry.model),
    [CATALOG[0].model]
  );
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

test('fetchProviderModels does not memoize an empty answer', async () => {
  let answers = 0;
  const api = { listProviderModels: async () => (answers++ === 0 ? [] : CATALOG) };
  assert.deepEqual(await fetchProviderModels(api, { quick: false }), []);
  assert.equal((await fetchProviderModels(api, { quick: false }))[0].model, CATALOG[0].model);
  assert.equal(answers, 2);
  assert.equal(
    (await fetchProviderModels(api, { quick: false }))[0].model,
    CATALOG[0].model,
    'a real answer is memoized'
  );
  assert.equal(answers, 2);
});

test('an unavailable desktop snapshot is retryable even with a warm model catalog', async () => {
  const api = stubApi();
  let offline = true;
  api.invokeCapability = async () => ({
    value: offline
      ? { managedByClient: true, unavailable: true, api: [], oauth: [], local: [] }
      : { managedByClient: true, api: [{ id: 'openai', authenticated: true }] },
  });
  const first = requestModelCatalog(api);
  await assert.rejects(first.setup, /Desktop model providers are unavailable/);
  await first.full;
  offline = false;
  const next = requestModelCatalog(api);
  assert.notEqual(next, first);
  assert.equal((await next.setup).api[0].authenticated, true);
  await next.full;
});

test('provider invalidation bypasses the server setup TTL before sharing the refreshed catalog', async (t) => {
  asServerWindow(t);
  const api = stubApi();
  let authenticated = false;
  let serverCached = false;
  const requests = [];
  api.listProviderModels = async (options) => {
    if (options.force) return authenticated ? CATALOG : [];
    return []; // daemon's stale model catalog before the provider was connected
  };
  api.invokeCapability = async (request) => {
    requests.push(request);
    if (request.args[0]?.force) serverCached = authenticated;
    return { value: { managedByClient: true, api: [{ id: 'openai', usable: serverCached }] } };
  };
  const first = requestModelCatalog(api);
  await Promise.all([first.full, first.setup]);
  authenticated = true;
  invalidateSharedModelCatalogRequest();
  const next = requestModelCatalog(api);
  assert.equal((await next.setup).api[0].usable, true);
  assert.equal((await next.full)[0].model, CATALOG[0].model);
  assert.deepEqual(requests.at(-1).args, [{ force: true }]);
});

test('an invalidation before the first API read forces both model and setup snapshots', async (t) => {
  asServerWindow(t);
  invalidateSharedModelCatalogRequest();
  const requests = [];
  const api = stubApi();
  api.listProviderModels = async (options) => (options.force ? CATALOG : []);
  api.invokeCapability = async (request) => {
    requests.push(request);
    return { value: { managedByClient: true, api: [{ id: 'openai', usable: request.args[0]?.force === true }] } };
  };
  const current = requestModelCatalog(api);
  assert.equal((await current.full)[0]?.model, CATALOG[0].model);
  assert.equal((await current.setup).api[0].usable, true);
  assert.deepEqual(requests[0].args, [{ force: true }]);
  assert.equal(requestModelCatalog(api), current, 'a consumed invalidation does not defeat sharing');
});

test('resolvedEffort survives provider normalization and localStorage cache round-trip', async () => {
  const { normalizedProviderModels } = await import('../shared/desktop-transcript-limits.ts');
  const normalized = normalizedProviderModels([
    {
      provider: 'xai',
      id: 'grok-4',
      name: 'Grok 4',
      resolvedEffort: 'low',
      effortOptions: [
        { value: 'low', label: 'Low' },
        { value: 'high', label: 'High' },
      ],
    },
    {
      provider: 'gemini',
      id: 'gemini-2.5-flash',
      name: 'Gemini 2.5 Flash',
      resolvedEffort: null,
      effortOptions: [
        { value: 'minimal', label: 'Minimal' },
        { value: 'high', label: 'High' },
      ],
    },
  ]);
  assert.equal(normalized[0].resolvedEffort, 'low');
  assert.equal(normalized[1].resolvedEffort, null);

  writeCachedModelCatalog(normalized);
  const cached = readCachedModelCatalog();
  assert.equal(cached.models[0].resolvedEffort, 'low');
  assert.equal(cached.models[1].resolvedEffort, null);
});

test('a padded or blank resolvedEffort reads the same from the catalog cache and from a route row', () => {
  const levels = [
    { value: 'low', label: 'Low' },
    { value: 'high', label: 'High' },
  ];
  const rows = [
    { provider: 'xai', model: 'padded', resolvedEffort: '  low ', effortOptions: levels },
    { provider: 'xai', model: 'blank', resolvedEffort: '   ', effortOptions: levels },
  ];
  writeCachedModelCatalog(rows);
  const cached = readCachedModelCatalog().models;
  for (const row of rows) {
    const fromCatalog = cached.find((option) => option.model === row.model);
    const fromRoute = routeOption({ ...row, id: row.model });
    assert.equal(fromCatalog.resolvedEffort, fromRoute.resolvedEffort, row.model);
  }
  const padded = routeOption({ ...rows[0], id: 'padded' });
  assert.equal(padded.resolvedEffort, 'low');
  assert.equal(preferredModelEffort(padded), 'low', 'a padded name still matches its effort option');
  const blank = routeOption({ ...rows[1], id: 'blank' });
  assert.equal(blank.resolvedEffort, null, 'blank names no effort');
  assert.equal(preferredModelEffort(blank), undefined);
});
