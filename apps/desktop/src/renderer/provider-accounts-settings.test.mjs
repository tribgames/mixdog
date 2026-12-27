import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { ProvidersPanel, filterConfiguredModels, harness } from './provider-accounts-fixtures.mjs';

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
    [...document.querySelectorAll('.mx-chip')].map((el) => el.textContent),
    ['Connected', 'Connected', 'Not connected']
  );
  assert.match(
    document.querySelector('main').textContent,
    /Uses providers from your desktop; manage accounts locally\./
  );
  assert.equal(document.querySelector('button, input[type="password"], form, .provider-accounts-list'), null);
  await show({ ...setup, oauth: [{ ...setup.oauth[0], authenticated: false, status: 'Not connected' }] });
  assert.equal(document.querySelector('.mx-chip').textContent, 'Not connected');
  await show({ managedByClient: true, unavailable: true, oauth: [], api: [], local: [] });
  assert.deepEqual(filterConfiguredModels(models, { managedByClient: true, oauth: [], api: [], local: [] }), []);
  assert.match(document.querySelector('main').textContent, /Connect the desktop to view its providers/);
  assert.equal(document.querySelector('.mx-chip'), null);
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
  assert.equal(file?.readOnly, true, 'the field only shows the picked file');
  assert.equal(document.querySelector('input[type="file"]')?.accept, 'application/json,.json');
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
  assert.equal(document.querySelector('[data-account-id="a"] .provider-account-title .mx-chip').textContent, 'In use');
  assert.equal(
    document.querySelector('[data-account-id="b"] .provider-account-title .mx-chip').textContent,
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
