import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// Issue #205: an agent's model picker listed no models from a partial boot-time catalog.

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
const { invalidateSharedModelCatalogRequest } = await import('./model-catalog-cache.ts');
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
const OPENAI = [row('openai-oauth', 'gpt-6-luna', 'GPT-6-Luna')];
const OPENCODE = [row('opencode-go-oauth', 'deepseek-v4.1-flash', 'DeepSeek V4.1 Flash')];
const OPENROUTER = [row(CUSTOM, 'meta/muse-spark', 'Muse Spark 1.3', { providerName: 'OpenRouter' })];
const ALL = [...OPENAI, ...OPENCODE, ...OPENROUTER];
const SETUP = {
  api: [{ id: CUSTOM, name: 'OpenRouter', custom: true, authenticated: true, enabled: true }],
  oauth: [
    { id: 'openai-oauth', name: 'OpenAI OAuth', authenticated: true },
    { id: 'opencode-go-oauth', name: 'OpenCode Go OAuth', authenticated: true },
  ],
  local: [],
};
const next = (answers, index) => {
  const answer = answers[Math.min(index, answers.length - 1)];
  return typeof answer === 'function' ? answer() : answer;
};

async function openAgentPicker(t, { cached, answers, setups = [SETUP], panelSetup = SETUP }) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  invalidateSharedModelCatalogRequest();
  const calls = { models: 0, setup: 0 };
  const api = {
    // The daemon serves its old partial catalog while it refills.
    listProviderModels: async () => next(answers, calls.models++),
    invokeCapability: async () => ({ value: await next(setups, calls.setup++) }),
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const noop = () => {};
  const render = (open) =>
    act(async () =>
      root.render(
        React.createElement(WorkflowEditorDialogs, {
          api,
          editors: {
            editor: null,
            routeEditor: null,
            loadingEditor: null,
            agentEditor: open
              ? {
                  agent: {
                    id: 'worker',
                    name: 'Worker',
                    body: 'Work.',
                    route: { provider: 'openai-oauth', model: 'gpt-6-luna' },
                  },
                  deletable: false,
                }
              : null,
            cancelAgentEditor: noop,
            saveAgent: noop,
            setAgentEnabled: noop,
            deleteAgent: noop,
          },
          // What the sidebar cache holds: the partial boot list, or nothing.
          catalog: cached,
          providerSetup: panelSetup,
          webSearchModels: [],
          busy: false,
          error: '',
        })
      )
    );
  const settle = (ms = 20) =>
    act(async () => {
      t.mock.timers.tick(ms);
      await new Promise((resolve) => setImmediate(resolve));
    });
  const openPicker = async () => {
    await settle();
    const dialog = document.querySelector('[role="dialog"]');
    await act(async () => dialog.querySelector('.route-chain-row [aria-haspopup="menu"]').click());
    const modelRow = [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((node) =>
      node.textContent.includes('Model')
    );
    await act(async () => modelRow.click());
  };
  const options = () => [...document.querySelectorAll('.model-option-row')].map((node) => node.textContent).join('|');
  await render(true);
  await openPicker();
  return { calls, options, render, openPicker, settle };
}

test('the agent picker lists OpenCode Go and OpenRouter once the daemon refills a partial catalog', async (t) => {
  const partial = () =>
    OPENAI.map((entry) => ({
      ...entry,
      catalogPartial: true,
      catalogMissing: [CUSTOM, 'opencode-go-oauth'],
      catalogRetryAt: Date.now() + 1_000,
    }));
  const { calls, options, settle } = await openAgentPicker(t, { cached: OPENAI, answers: [partial, ALL] });
  assert.equal(calls.models, 1);
  assert.match(options(), /GPT-6-Luna/);
  assert.doesNotMatch(options(), /DeepSeek|Muse/);

  // The picker is still open when the retry time passes.
  await settle(1_200);
  assert.equal(calls.models, 2);
  assert.match(options(), /DeepSeek V4\.1 Flash/);
  assert.match(options(), /Muse Spark/);
  assert.equal(document.querySelector('.model-empty'), null);
});
