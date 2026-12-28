import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// Issue #708: the Workflows editors' model pickers ignored Model management.

const storage = new Map();
const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement'],
});
dom.window.localStorage.getItem = (key) => (storage.has(key) ? storage.get(key) : null);
dom.window.localStorage.setItem = (key, value) => storage.set(key, String(value));
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { WorkflowEditorDialogs } = await import('./workflows-editors.tsx');
test.after(() => dom.window.close());

const CUSTOM = 'custom-0a1b2c3d-0000-4000-8000-000000000001';
const row = (provider, model, display, extra = {}) => ({
  provider,
  model,
  display,
  effortOptions: [],
  fastCapable: false,
  fastPreferred: false,
  ...extra,
});
const CATALOG = [
  row('openrouter', 'qwen/qwen-4', 'Shown Router'),
  row('openrouter', 'mistral/mistral-large', 'Hidden Router', { savedHidden: true }),
  row('openrouter', 'deepseek/deepseek-v4', 'Fallback Router', { savedHidden: true }),
  // Its provider is not in the setup.
  row('groq', 'llama-4', 'Offline Model'),
  row('anthropic-oauth', 'claude-sonnet-5-5', 'Newest Sonnet'),
  row('anthropic-oauth', 'claude-sonnet-4-5', 'Chosen Older Sonnet', { savedHidden: false }),
  row('anthropic-oauth', 'claude-sonnet-4', 'Default Older Sonnet'),
  row(CUSTOM, 'meta/muse-spark', 'Custom Shown'),
  row(CUSTOM, 'meta/muse-old', 'Custom Hidden'),
  row('acp-antigravity', 'gemini-3', 'Gemini 3', {
    savedHidden: true,
    effortOptions: [{ value: 'high', label: 'High' }],
  }),
];
const LISTED = ['Shown Router', 'Newest Sonnet', 'Chosen Older Sonnet', 'Custom Shown'];
const SETUP = {
  api: [
    { id: 'openrouter', name: 'OpenRouter', authenticated: true },
    {
      id: CUSTOM,
      name: 'My Router',
      custom: true,
      authenticated: true,
      enabled: true,
      modelOverrides: { 'meta/muse-old': { hidden: true } },
    },
  ],
  oauth: [
    { id: 'anthropic-oauth', name: 'Anthropic OAuth', authenticated: true },
    { id: 'acp-antigravity', name: 'Antigravity', authenticated: true },
  ],
  local: [],
};
/** Where the editor's catalog comes from: the sidebar cache, the fresh read, or
 *  the fresh read while the setup is still provisional. */
const PATHS = {
  cached: { catalog: CATALOG, read: () => new Promise(() => {}), setup: SETUP },
  fresh: { catalog: [], read: async () => CATALOG, setup: SETUP },
  provisional: { catalog: [], read: async () => CATALOG, setup: { ...SETUP, pendingSecrets: true } },
};

const noop = () => {};
const target = (id, modelKind, route) => ({
  id,
  label: id,
  route,
  capability: modelKind === 'main' ? 'setModelRoute' : 'setAgentRoute',
  modelKind,
  readOnlyDefinition: true,
});

/** Opens one editor and the model list of its route row `index`, reads the
 *  row's trigger and the offered names, and closes the editor. */
async function inspect({ agentRoute, routeTarget, path = 'cached', index = 0, webSearchModels = [] }) {
  const { catalog, read, setup } = PATHS[path];
  const api = { listProviderModels: read, invokeCapability: async () => ({ value: setup }) };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        React.createElement(WorkflowEditorDialogs, {
          api,
          editors: {
            editor: null,
            loadingEditor: null,
            agentEditor: agentRoute
              ? { agent: { id: 'worker', name: 'Worker', body: 'Work.', route: agentRoute }, deletable: false }
              : null,
            routeEditor: routeTarget ?? null,
            cancelAgentEditor: noop,
            cancelRouteEditor: noop,
            saveAgent: noop,
            saveRoute: noop,
            setAgentEnabled: noop,
            deleteAgent: noop,
          },
          catalog,
          providerSetup: SETUP,
          webSearchModels,
          busy: false,
          error: '',
        })
      )
    );
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    const trigger = document.querySelectorAll('.route-chain-row')[index].querySelector('[aria-haspopup="menu"]');
    const name = trigger.textContent;
    await act(async () => trigger.click());
    const modelRow = [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((node) =>
      node.textContent.includes('Model')
    );
    if (modelRow) await act(async () => modelRow.click());
    const offered = [...document.querySelectorAll('.model-option-row strong')].map((node) => node.textContent);
    return { name, offered: offered.sort() };
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
}

/** The provisional path has no connection filter, so it lists the unconnected provider too. */
const listedOn = (path, ...names) => [...LISTED, ...(path === 'provisional' ? ['Offline Model'] : []), ...names].sort();

for (const path of Object.keys(PATHS)) {
  test(`${path}: the editors offer only the models Model management shows`, async () => {
    const listed = { provider: 'openrouter', model: 'qwen/qwen-4' };
    for (const editor of [
      { agentRoute: listed },
      { routeTarget: target('lead', 'main', listed) },
      { routeTarget: target('explore', 'agent', listed) },
    ]) {
      assert.deepEqual((await inspect({ ...editor, path })).offered, listedOn(path));
    }
  });

  test(`${path}: a saved route's hidden models stay offered and read by name`, async () => {
    const route = {
      provider: 'openrouter',
      model: 'mistral/mistral-large',
      fallbacks: [{ provider: 'openrouter', model: 'deepseek/deepseek-v4' }],
    };
    for (const editor of [{ agentRoute: route }, { routeTarget: target('maintainer', 'agent', route) }]) {
      const primary = await inspect({ ...editor, path });
      assert.match(primary.name, /Hidden Router/);
      assert.deepEqual(primary.offered, listedOn(path, 'Hidden Router'));
      const fallback = await inspect({ ...editor, path, index: 1 });
      assert.match(fallback.name, /Fallback Router/);
      assert.deepEqual(fallback.offered, listedOn(path, 'Fallback Router'));
    }
  });

  test(`${path}: a saved route adds back only rows of the connected-provider list`, async () => {
    // The last column is what the unfiltered provisional path adds back.
    for (const [route, provisionalName, provisionalAdded] of [
      [{ provider: 'groq', model: 'llama-4' }, /Offline Model/, []],
      [{ provider: CUSTOM, model: 'meta/muse-old' }, /Custom Hidden/, ['Custom Hidden']],
    ]) {
      const { name, offered } = await inspect({ routeTarget: target('lead', 'main', route), path });
      const unfiltered = path === 'provisional';
      assert.match(name, unfiltered ? provisionalName : /Select model/);
      assert.deepEqual(offered, listedOn(path, ...(unfiltered ? provisionalAdded : [])));
    }
  });

  test(`${path}: a tier-suffixed route on a hidden model reads by its model`, async () => {
    const route = { provider: 'acp-antigravity', model: 'gemini-3-high' };
    const { name, offered } = await inspect({ routeTarget: target('lead', 'main', route), path });
    assert.match(name, /Gemini 3/);
    assert.deepEqual(offered, listedOn(path, 'Gemini 3'));
  });
}

test('the Web Search editor offers its own list untouched', async () => {
  const webSearchModels = [
    row('openrouter', 'search/alpha', 'Alpha Search'),
    row('openrouter', 'search/beta', 'Beta Search', { savedHidden: true }),
  ];
  const { offered } = await inspect({ routeTarget: target('web-search', 'webSearch', {}), webSearchModels });
  assert.deepEqual(offered, ['Alpha Search', 'Beta Search']);
});
