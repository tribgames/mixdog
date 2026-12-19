import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  ProviderAccountsList,
  ProvidersPanel,
  filterConfiguredModels,
  harness,
} from './provider-accounts-fixtures.mjs';

test('SSH provider settings display PC availability without account or credential controls', async (t) => {
  const render = harness(t);
  const show = (setup) =>
    render(
      React.createElement(ProvidersPanel, {
        api: {
          invokeCapability() {
            assert.fail('must not read the server account roster');
          },
        },
        pending: '',
        run: async () => {},
        confirm: () => assert.fail('no remote credential mutations'),
        data: { providerSetup: setup },
      })
    );
  const setup = {
    managedByClient: true,
    oauth: [
      { id: 'openai-oauth', name: 'OpenAI OAuth', authenticated: true, usable: true, status: 'Connected' },
      { id: 'cursor-oauth', name: 'Cursor OAuth', authenticated: true, usable: true, status: 'Connected' },
    ],
    api: [{ id: 'openai', name: 'OpenAI API', authenticated: false, status: 'Not connected' }],
  };
  await show(setup);
  const models = [
    { provider: 'openai-oauth', model: 'gpt-test' },
    { provider: 'cursor-oauth', model: 'auto' },
    { provider: 'openai', model: 'gpt-test' },
  ];
  assert.deepEqual(filterConfiguredModels(models, setup), models.slice(0, 2));
  assert.deepEqual(
    [...document.querySelectorAll('.settings-status')].map((el) => el.textContent),
    ['Connected', 'Connected', 'Not connected']
  );
  assert.match(
    document.querySelector('main').textContent,
    /Uses providers from your desktop; manage accounts locally\./
  );
  assert.equal(document.querySelector('button, input[type="password"], form, .provider-accounts-list'), null);
  await show({ ...setup, oauth: [{ ...setup.oauth[0], authenticated: false, status: 'Not connected' }] });
  assert.equal(document.querySelector('.settings-status').textContent, 'Not connected');
  await show({ managedByClient: true, unavailable: true, oauth: [], api: [], local: [] });
  assert.deepEqual(filterConfiguredModels(models, { managedByClient: true, oauth: [], api: [], local: [] }), []);
  assert.match(document.querySelector('main').textContent, /Connect the desktop to view its providers/);
  assert.equal(document.querySelector('.settings-status'), null);
});

test('settings omit the separate OpenCode Go card when the provider is unavailable', async (t) => {
  const render = harness(t);
  await render(
    React.createElement(ProvidersPanel, {
      api: {},
      pending: '',
      run: async () => {},
      confirm: () => {},
      data: { providerSetup: { oauth: [], api: [{ id: 'openai-api', name: 'OpenAI API' }] } },
    })
  );
  const sections = [...document.querySelectorAll('main > section')];
  assert.deepEqual(
    sections.map((section) => section.querySelector('h3').textContent),
    ['OAuth providers', 'API-key providers', 'Custom providers']
  );
  assert.doesNotMatch(document.querySelector('main').textContent, /OpenCode Go|Usage sign-in/);
});

test('settings expose Vertex AI service-account file, location and project override controls', async (t) => {
  const render = harness(t);
  await render(
    React.createElement(ProvidersPanel, {
      api: {},
      pending: '',
      run: async () => {},
      confirm: () => {},
      data: {
        providerSetup: {
          oauth: [],
          api: [
            {
              id: 'vertex-ai',
              name: 'Vertex AI',
              authenticated: false,
              location: 'us-east5',
              projectId: 'override-project',
            },
          ],
        },
      },
    })
  );
  assert.equal(document.querySelector('input[aria-label="Vertex AI service-account JSON key"]'), null);
  const connect = document.querySelector('[data-provider-connect="vertex-ai"]');
  await act(async () => connect.click());
  const file = document.querySelector('input[aria-label="Vertex AI service-account JSON key"]');
  assert.equal(document.activeElement, file);
  assert.equal(file?.getAttribute('type'), 'file');
  assert.equal(file?.getAttribute('accept'), 'application/json,.json');
  assert.equal(document.querySelector('input[aria-label="Vertex AI location"]')?.value, 'us-east5');
  assert.equal(document.querySelector('input[aria-label="Vertex AI project ID override"]')?.value, 'override-project');
  assert.equal(document.querySelector('input[type="password"]'), null);
});

test('settings show only removal for healthy accounts, reconnect for expired accounts and a header add action', async (t) => {
  const render = harness(t);
  const calls = [];
  const provider = 'openai-oauth';
  const api = {
    async invokeCapability() {
      return {
        value: {
          selectedId: 'a',
          auto: true,
          accounts: ['a', 'b'].map((id) => ({ id, label: id, authenticated: true, reauthRequired: id === 'b' })),
        },
      };
    },
  };
  await render(
    React.createElement(ProvidersPanel, {
      api,
      data: { providerSetup: { oauth: [{ id: provider, name: 'OpenAI OAuth', authenticated: true }], api: [] } },
      pending: '',
      run: async (...args) => {
        calls.push(args);
        return undefined;
      },
      confirm: (options) => void options.onConfirm(),
    })
  );
  const account = document.querySelector('[data-account-id="b"]');
  const buttons = [...account.querySelectorAll('.settings-resource-actions button')];
  assert.deepEqual(
    buttons.map((button) => button.textContent),
    ['Reconnect', 'Disconnect']
  );
  // The account in use offers removal only; a healthy standby adds "Use".
  assert.deepEqual(
    [...document.querySelectorAll('[data-account-id="a"] .settings-resource-actions button')].map(
      (button) => button.textContent
    ),
    ['Disconnect']
  );
  // Pills sit inline beside the name, inside the title row.
  assert.equal(
    document.querySelector('[data-account-id="a"] .provider-account-title .settings-status').textContent,
    'In use'
  );
  assert.equal(
    document.querySelector('[data-account-id="b"] .provider-account-title .settings-status').textContent,
    'Reauth required'
  );
  // In-use and reauth rows have no whole-row switch target; a healthy standby does.
  assert.equal(document.querySelector('[data-account-id="a"] .provider-account-select'), null);
  assert.equal(document.querySelector('[data-account-id="b"] .provider-account-select'), null);
  await act(async () => buttons[0].click());
  assert.deepEqual(calls[0][1], [provider, { accountId: 'b' }]);
  await act(async () => buttons[1].click());
  assert.deepEqual(calls.find((call) => call[0] === 'forgetProviderAuth')[1], [provider, 'b']);
  const connect = document.querySelector('.provider-accounts-heading button[aria-label="Add account"]');
  await act(async () => connect.click());
  assert.deepEqual(calls.at(-1)[1], [provider, { addAccount: true }]);
  assert.equal(document.querySelector('[aria-expanded="true"]'), null);
});

test('Antigravity settings keep the reported plan beside its own account identity', async (t) => {
  const render = harness(t);
  const accounts = [
    { id: 'a', label: 'Work', email: 'work@example.test', plan: 'Google AI Ultra' },
    { id: 'b', label: 'other@example.test', email: 'other@example.test', plan: 'Google AI Pro' },
    { id: 'c', label: 'Third', identity: 'third@example.test' },
  ].map((account) => ({ ...account, authenticated: true, reauthRequired: false }));
  const api = { invokeCapability: async () => ({ value: { selectedId: 'a', accounts, auto: true } }) };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'acp-antigravity' }));
  const meta = (id) => document.querySelector(`[data-account-id="${id}"] .provider-account-meta`).textContent;
  assert.equal(meta('a'), 'work@example.test · Google AI Ultra');
  assert.equal(meta('b'), 'Google AI Pro');
  assert.equal(meta('c'), 'third@example.test');
});

test('model filtering accepts every advertised provider kind and removes disabled entries', () => {
  const groups = {
    api: [
      'openai',
      'anthropic',
      'gemini',
      'deepseek',
      'xai',
      'opencode-go',
      'openrouter',
      'custom-00000000-0000-4000-8000-000000000001',
    ],
    oauth: [
      'openai-oauth',
      'anthropic-oauth',
      'grok-oauth',
      'muse-code-oauth',
      'command-code-oauth',
      'mimo-oauth',
      'cursor-oauth',
      'antigravity-oauth',
    ],
    local: ['mixdog-local'],
  };
  const models = Object.values(groups)
    .flat()
    .map((provider) => ({ provider, model: 'test-model' }));
  for (const enabled of [true, false]) {
    const setup = {
      managedByClient: true,
      ...Object.fromEntries(
        Object.entries(groups).map(([group, ids]) => [
          group,
          ids.map((id) => ({ id, enabled, authenticated: enabled, usable: enabled, detected: enabled })),
        ])
      ),
    };
    assert.deepEqual(filterConfiguredModels(models, setup), enabled ? models : []);
  }
});
