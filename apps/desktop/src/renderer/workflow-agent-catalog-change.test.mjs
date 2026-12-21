// An agent row names the effort its model defaults to from the catalog's rows, so
// it has to follow them when a provider's roster gains the model.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { WorkflowsPane } = await import('./WorkflowsView.tsx');
const { resetSidebarReferenceCache } = await import('./sidebar-reference-cache.ts');
const {
  invalidateSharedModelCatalogRequest,
  readModelManagementCatalog,
  requestModelCatalog,
  revalidateSharedModelCatalog,
} = await import('./model-catalog-cache.ts');

const opus = (version) => ({
  provider: 'anthropic',
  model: `claude-opus-${version.replace('.', '-')}`,
  display: `Claude Opus ${version}`,
  effortOptions: [
    { value: 'low', label: 'Low' },
    { value: 'high', label: 'High' },
  ],
  resolvedEffort: 'high',
  fastCapable: false,
  fastPreferred: false,
});
const agent = (id, version) => ({
  id,
  custom: true,
  label: id,
  kind: 'agent',
  routeConfigured: true,
  route: { provider: 'anthropic', model: opus(version).model },
});

const settle = () =>
  act(async () => {
    for (let round = 0; round < 10; round += 1) await new Promise((resolve) => setImmediate(resolve));
  });

/** The Workflows page on a core whose roster has Opus 5.5 only, with one agent on it and one on Opus 5.6. */
async function mountedPage(t) {
  let push = () => undefined;
  const entry = (section, value, revision = 1) => ({ section, key: null, revision, value });
  const core = { rows: [opus('5.5')], reads: 0, gate: undefined };
  const api = {
    async invokeCapability({ capability }) {
      if (capability !== 'listProviderModels') return { value: undefined };
      return { value: { models: core.rows, completeProviders: ['anthropic'], failedProviders: {} } };
    },
    async listProviderModels() {
      core.reads += 1;
      const { rows } = core;
      await core.gate;
      return rows;
    },
    async getSnapshot() {
      return {};
    },
    sections: {
      core: async () => true,
      snapshot: async () => ({
        status: 'ready',
        entries: [
          entry('workflows', []),
          entry('agents', [agent('steady', '5.5'), agent('worker', '5.6')]),
          entry('webSearch', {}),
          entry('providerSetup', { api: [{ id: 'anthropic', authenticated: true }] }),
          entry('presets', []),
          entry('modelCatalog', core.rows),
        ],
      }),
      subscribe(listener) {
        push = listener;
        return () => undefined;
      },
    },
  };
  resetSidebarReferenceCache();
  invalidateSharedModelCatalogRequest();
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
    invalidateSharedModelCatalogRequest();
  });
  await act(async () => {
    root.render(React.createElement(WorkflowsPane, { api, active: true }));
  });
  await settle();
  return {
    api,
    core,
    label: (id) => host.querySelector(`[aria-label="Edit ${id}"] .agent-route-summary`).textContent,
    pushCatalog: () =>
      push({
        kind: 'sections',
        changes: [{ section: 'modelCatalog', key: null, entry: entry('modelCatalog', core.rows, 2) }],
      }),
  };
}

test("an agent row names its new model's default effort once the core pushes the rows, and keeps the held ones until then", async (t) => {
  const page = await mountedPage(t);
  assert.equal(page.core.reads, 1, 'the rows the first snapshot carries are no change');
  assert.match(page.label('steady'), /High/);
  assert.match(page.label('worker'), /Opus 5\.6/);
  assert.doesNotMatch(page.label('worker'), /High/, 'an unlisted model has no known effort');

  page.core.rows = [opus('5.5'), opus('5.6')];
  let open;
  page.core.gate = new Promise((resolve) => {
    open = resolve;
  });
  page.pushCatalog();
  await settle();
  assert.match(page.label('steady'), /High/, 'the held rows stay while the new ones are read');
  assert.doesNotMatch(page.label('worker'), /High/);

  open();
  await settle();
  assert.match(page.label('worker'), /High/);
  assert.equal(page.core.reads, 2, 'one read for the push, and none after it');
});

test('an agent row follows a revalidation of the shared catalog without another read', async (t) => {
  const page = await mountedPage(t);
  const shared = requestModelCatalog(page.api);
  await Promise.all([shared.full, shared.setup]);
  await settle();
  const before = page.core.reads;

  page.core.rows = [opus('5.5'), opus('5.6')];
  revalidateSharedModelCatalog();
  await settle();
  assert.match(page.label('worker'), /High/);
  assert.equal(page.core.reads - before, 2, "the revalidation's own quick and full reads");
});

test('an agent row follows a manual refresh in Model management', async (t) => {
  const page = await mountedPage(t);
  page.core.rows = [opus('5.5'), opus('5.6')];
  await readModelManagementCatalog(page.api, true);
  await settle();
  assert.match(page.label('worker'), /High/);
  assert.equal(page.core.reads, 2, 'one read behind the refresh, and none after it');
});
