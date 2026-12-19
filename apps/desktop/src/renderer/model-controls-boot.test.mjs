import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Node'],
  actEnvironment: false,
});
test.after(() => restore());
globalThis.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.HTMLElement.prototype.attachEvent = () => {};
globalThis.HTMLElement.prototype.detachEvent = () => {};
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const route = {
  provider: 'openai',
  model: 'gpt-boot-route',
  display: 'Boot route',
  effortOptions: [
    { value: 'high', label: 'High' },
    { value: 'low', label: 'Low' },
  ],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};

const setupValue = { api: [{ id: 'openai', authenticated: true }] };
const asked = [];
/** What the next reads answer; a test swaps them to hold an answer back. */
let listAnswer = () => Promise.resolve([route]);
let setupAnswer = () => Promise.resolve({ value: setupValue, snapshot: null });
window.mixdogDesktop = {
  rendererDiagnostic() {},
  listProviderModels: async ({ quick }) => {
    asked.push(quick ? 'model/list quick' : 'model/list');
    return listAnswer();
  },
  invokeCapability: async ({ capability }) => {
    asked.push(capability);
    return capability === 'getProviderSetup' ? setupAnswer() : { value: setupValue, snapshot: null };
  },
  sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
};

const { ModelSelector } = await import('./model-controls.tsx');
const { cachedModelRow, invalidateSharedModelCatalogRequest, writeCachedModelCatalog } = await import(
  './model-catalog-cache.ts'
);
const { cachedAutoEffortCapable } = await import('./auto-effort-store.ts');

function deferred() {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

async function until(check, label) {
  for (let round = 0; round < 200 && !check(); round += 1) {
    await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
  }
  assert.ok(check(), label);
}

const modelReads = () => asked.filter((read) => read.startsWith('model/list') || read === 'getProviderSetup');

function freshCatalog(t, rows, { listed = () => Promise.resolve(rows), updatedAt } = {}) {
  invalidateSharedModelCatalogRequest();
  const now = Date.now;
  if (updatedAt !== undefined) Date.now = () => updatedAt;
  writeCachedModelCatalog(rows);
  Date.now = now;
  asked.length = 0;
  listAnswer = listed;
  setupAnswer = () => Promise.resolve({ value: setupValue, snapshot: null });
  t.after(() => {
    listAnswer = () => Promise.resolve([route]);
    invalidateSharedModelCatalogRequest();
  });
}

async function renderSelector(t, props) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(ModelSelector, {
        provider: route.provider,
        model: route.model,
        effort: 'high',
        fast: false,
        fastCapable: false,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: (work) => work(),
        applySnapshot() {},
        onOpenSettings() {},
        ...props,
      })
    )
  );
  return host;
}

async function openModelPicker(host) {
  await act(async () => host.querySelector('.model-trigger').click());
  const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes('Model'));
  await act(async () => modelRow.click());
}

const pickerRows = () => [...document.querySelectorAll('.model-option-row')].map((row) => row.textContent);

test('a cached route renders its model and effort with no catalog read; the model picker reads the catalog', async (t) => {
  // A full cached catalog: the route's row among many others.
  const others = Array.from({ length: 400 }, (_, index) => ({
    ...route,
    model: `other-${index}`,
    display: `Other ${index}`,
  }));
  freshCatalog(t, [...others, route]);
  const host = await renderSelector(t);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.match(host.querySelector('.model-trigger').textContent, /Boot route/);
  assert.match(host.querySelector('.model-trigger').textContent, /High/, 'the effort label comes from the cached row');
  assert.equal(host.querySelector('[aria-busy="true"]'), null);
  // The boot trace: HEAD's mount asked for `model/list quick`, `model/list` and `getProviderSetup`; only the last is left.
  assert.deepEqual(modelReads(), ['getProviderSetup'], 'provider setup is read at boot, the model list is not');

  await openModelPicker(host);
  await until(() => asked.includes('model/list'), 'opening the model picker reads the full catalog');
});

test('a route the cache cannot name shows the loading control until the live read names it, effort included', async (t) => {
  const added = { ...route, model: 'gpt-added-route', display: 'Added route' };
  const live = deferred();
  freshCatalog(t, [route], { listed: () => live.promise });
  const host = await renderSelector(t, { model: added.model });
  await act(async () => new Promise((resolve) => queueMicrotask(resolve)));
  assert.equal(host.querySelector('.model-trigger'), null, 'no "Select model" trigger while the live read is out');
  assert.ok(modelReads().length > 0, 'the live read was asked for');
  live.resolve([route, added]);
  await until(() => /Added route/.test(host.querySelector('.model-trigger')?.textContent || ''), 'the route is named');
  assert.match(host.querySelector('.model-trigger').textContent, /High/, 'with its effort label');
});

test('provider setup comes from the held section at boot, so the first picker open is already filtered by it', async (t) => {
  const gone = { ...route, provider: 'anthropic', model: 'claude-gone', display: 'Gone model' };
  const plain = window.mixdogDesktop;
  window.mixdogDesktop = {
    ...plain,
    sections: {
      core: async () => true,
      snapshot: async () => ({
        status: 'open',
        entries: [{ section: 'providerSetup', key: null, revision: 1, value: setupValue }],
      }),
      subscribe: () => () => {},
      call: async () => undefined,
    },
  };
  t.after(() => {
    window.mixdogDesktop = plain;
  });
  const live = deferred();
  freshCatalog(t, [route, gone], { listed: () => live.promise });
  const host = await renderSelector(t);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.deepEqual(asked, [], 'the held section answers: no model/list and no host request at boot');
  await openModelPicker(host);
  await until(() => pickerRows().some((row) => row.includes('Boot route')), 'the cached rows are listed');
  assert.ok(!pickerRows().some((row) => row.includes('Gone model')), 'an unconfigured provider is never selectable');
  assert.ok(asked.includes('model/list quick'), 'the picker open reads the model list');
});

test('a picker opened while the boot setup read is out takes that answer as soon as it lands', async (t) => {
  const gone = { ...route, provider: 'anthropic', model: 'claude-gone', display: 'Gone model' };
  const quick = deferred();
  freshCatalog(t, [route, gone], { listed: () => quick.promise });
  const setup = deferred();
  setupAnswer = () => setup.promise;
  const host = await renderSelector(t);
  await until(() => asked.includes('getProviderSetup'), 'the mount reads provider setup');
  await openModelPicker(host);
  await until(() => asked.includes('model/list quick'), 'the picker open asks for the model list');
  await act(async () => setup.resolve({ value: setupValue, snapshot: null }));
  await until(
    () =>
      pickerRows().some((row) => row.includes('Boot route')) && !pickerRows().some((row) => row.includes('Gone model')),
    'the list is filtered by the answer while the model list is still out'
  );
  assert.ok(!asked.includes('model/list'), 'the quick model list has not answered yet');
  assert.equal(asked.filter((read) => read === 'getProviderSetup').length, 1, 'one setup read, shared');
});

test('a route the live catalog does not list reads "Select model" though provider setup never answers', async (t) => {
  freshCatalog(t, [route]);
  setupAnswer = () => new Promise(() => {});
  const host = await renderSelector(t, { model: 'gpt-retired-route' });
  await until(() => asked.includes('model/list'), 'the live catalog is read');
  await until(
    () => /Select model/.test(host.querySelector('.model-trigger')?.textContent || ''),
    'the unknown route stops loading once the catalog answered'
  );
});

test('an invalidation refreshes the cached route a mounted control shows', async (t) => {
  freshCatalog(t, [route], { listed: () => Promise.resolve([{ ...route, display: 'Renamed route' }]) });
  const host = await renderSelector(t);
  assert.ok(!asked.some((read) => read.startsWith('model/list')), 'no model list read before the invalidation');
  await act(async () => invalidateSharedModelCatalogRequest());
  await until(
    () => /Renamed route/.test(host.querySelector('.model-trigger')?.textContent || ''),
    'the trigger follows'
  );
  assert.equal(cachedModelRow(route.provider, route.model)?.display, 'Renamed route', 'and the persisted row');
});

test('a cached route older than a day is read again while it is shown', async (t) => {
  freshCatalog(t, [route], { updatedAt: Date.now() - 25 * 60 * 60 * 1000 });
  await renderSelector(t);
  await until(() => asked.includes('model/list'), 'the aged catalog is read again');
});

test("a reader that cannot resolve an agent's route from the cache has the catalog read", async (t) => {
  const agentModel = { ...route, model: 'gpt-agent-only', autoEffortCapable: true };
  freshCatalog(t, [route], { listed: () => Promise.resolve([route, agentModel]) });
  assert.equal(cachedAutoEffortCapable(route.provider, agentModel.model), false);
  await until(() => asked.includes('model/list'), 'the miss asks for the catalog');
  await until(() => cachedAutoEffortCapable(route.provider, agentModel.model), 'and the answer is cached');
});
