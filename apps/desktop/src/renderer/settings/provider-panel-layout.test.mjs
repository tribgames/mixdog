import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

// react-dom reads the DOM at load time (input-event support), so the window must exist first.
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'HTMLInputElement', 'FormData', 'Event', 'MouseEvent', 'Node', 'Element'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { OAuthControl, ProvidersPanel } = await import('./provider-panel.tsx');
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const ROSTERS = {
  'layout-full': {
    selectedId: 'a1',
    auto: true,
    accounts: [{ id: 'a1', label: 'Account 1', email: 'one@mixdog.test', authenticated: true }],
  },
  'layout-empty': { selectedId: null, auto: true, accounts: [] },
};
const SETUP = {
  oauth: [
    { id: 'layout-empty', name: 'Empty OAuth' },
    { id: 'layout-full', name: 'Full OAuth' },
  ],
  api: [
    { id: 'deepseek', name: 'DeepSeek', authenticated: false, url: 'https://platform.test/keys' },
    { id: 'gemini', name: 'Gemini', authenticated: false, url: 'https://platform.test/gemini' },
    { id: 'openrouter', name: 'OpenRouter', authenticated: true },
  ],
};

async function mountPanel(t, setup = SETUP, saveKey = async () => true, extraData = {}) {
  window.mixdogDesktop = { getQuotaAutoResume: async () => true, setQuotaAutoResume: async (next) => next };
  const runs = [];
  let root = null;
  // Every answer the daemon gave; `settle` waits for them.
  const answers = [];
  const api = {
    invokeCapability({ capability, args }) {
      const answer = Promise.resolve(
        capability === 'getProviderAccounts' ? { value: structuredClone(ROSTERS[args[0]]) } : { value: { rows: [] } }
      );
      answers.push(answer);
      return answer;
    },
  };
  // The act commits what the answered reads set.
  const settle = () => act(async () => void (await Promise.all(answers.splice(0))));
  const unmount = async () => {
    if (!root) return;
    const current = root;
    root = null;
    await act(async () => current.unmount());
  };
  const mount = async () => {
    root = createRoot(document.querySelector('main'));
    await act(async () =>
      root.render(
        React.createElement(ProvidersPanel, {
          api,
          data: { providerSetup: setup, __loadedSections: ['providerSetup'], ...extraData },
          pending: '',
          run: async (capability, args, key) => {
            runs.push([capability, args, key]);
            return capability === 'saveProviderApiKey' ? saveKey() : undefined;
          },
          confirm: () => {},
        })
      )
    );
    await settle();
  };
  t.after(unmount);
  await mount();
  return { runs, settle, mount, unmount };
}
const click = (el) => act(async () => el.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
const buttonIn = (scope, label) => [...scope.querySelectorAll('button')].find((el) => el.textContent.trim() === label);
const vertexMode = (row) => row.querySelector('[role="combobox"][aria-label="Vertex AI authentication"]');
/** The open Vertex AI authentication menu's options. */
const vertexModeOptions = async (row) => {
  if (vertexMode(row).getAttribute('aria-expanded') !== 'true') await click(vertexMode(row));
  return [
    ...document.getElementById(vertexMode(row).getAttribute('aria-controls')).querySelectorAll('[role="option"]'),
  ];
};
const pickVertexMode = async (row, label) =>
  click((await vertexModeOptions(row)).find((option) => option.textContent === label));

test('the page runs OAuth, API-key, custom providers and ends with the usage-limits group', async (t) => {
  await mountPanel(t);
  assert.deepEqual(
    [...document.querySelectorAll('section h3')].map((h) => h.textContent),
    ['OAuth providers', 'API-key providers', 'Custom providers', 'Usage limits']
  );
});

test('the starter guide’s API-key stop lights the API-key provider list', async (t) => {
  const { starterTours } = await import('../StarterGuide.tsx');
  await mountPanel(t);
  const [, apiKey] = starterTours().provider;
  assert.equal(document.querySelector(apiKey.target[0])?.querySelector('h3')?.textContent, 'API-key providers');
});

test('OAuth providers without an account share one compact card after the connected ones', async (t) => {
  await mountPanel(t);
  assert.ok(document.querySelector('[data-account-provider="layout-full"]'));
  assert.equal(document.querySelector('[data-account-provider="layout-empty"]'), null);
  assert.ok(!document.body.textContent.includes('No connected accounts.'));
  const section = document.querySelector('.settings-provider-cards');
  assert.equal(
    section.querySelector('.provider-accounts-sublabel').textContent,
    'Providers without a connected account'
  );
  const rows = [...section.querySelectorAll('.provider-accounts-empty-row')];
  assert.deepEqual(
    rows.map((row) => row.querySelector('b').textContent),
    ['Empty OAuth']
  );
  assert.ok(rows[0].querySelector('button[aria-label="Add account"]'));
  const children = [...section.children];
  assert.ok(
    children.indexOf(section.querySelector('[data-account-provider="layout-full"]').closest('.settings-group-body')) <
      children.indexOf(section.querySelector('.provider-accounts-sublabel'))
  );
});

test('an account without usage shows the note under its email', async (t) => {
  await mountPanel(t);
  const row = document.querySelector('[data-account-id="a1"]');
  assert.deepEqual(
    [...row.querySelectorAll('.provider-account-copy .provider-account-meta')].map((el) => el.textContent),
    ['one@mixdog.test', 'Usage not checked yet']
  );
  assert.equal(row.querySelector('.provider-account-usage'), null);
});

test('an API-key row reveals its form after Connect, one row at a time, and focus follows', async (t) => {
  const { runs } = await mountPanel(t);
  const api = [...document.querySelectorAll('section')].find(
    (s) => s.querySelector('h3')?.textContent === 'API-key providers'
  );
  const rowOf = (name) => [...api.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes(name));
  assert.equal(api.querySelector('input[type="password"]'), null);
  assert.equal(buttonIn(api, 'Get API key ↗'), undefined);
  const deepseek = rowOf('DeepSeek');
  const gemini = rowOf('Gemini');

  await click(buttonIn(deepseek, 'Connect'));
  assert.ok(deepseek.querySelector('input[type="password"]'));
  assert.ok(buttonIn(deepseek, 'Save'));
  assert.ok(buttonIn(deepseek, 'Get API key ↗'));
  assert.equal(buttonIn(deepseek, 'Connect'), undefined);
  assert.equal(document.activeElement, deepseek.querySelector('input[type="password"]'));

  // Opening another row closes the first; focus lands in the new key input.
  await click(buttonIn(gemini, 'Connect'));
  assert.equal(deepseek.querySelector('input[type="password"]'), null);
  assert.ok(buttonIn(deepseek, 'Connect'));
  assert.equal(api.querySelectorAll('input[type="password"]').length, 1);
  assert.equal(document.activeElement, gemini.querySelector('input[type="password"]'));

  // Cancel closes the form and returns focus to that row's Connect button.
  await click(buttonIn(gemini, 'Cancel'));
  assert.equal(api.querySelector('input[type="password"]'), null);
  assert.equal(document.activeElement, buttonIn(gemini, 'Connect'));

  // Submitting saves the key for that row only, closes the form and restores focus.
  await click(buttonIn(deepseek, 'Connect'));
  const input = deepseek.querySelector('input[type="password"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, 'sk-test');
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => input.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  const saves = runs.filter(([capability]) => capability === 'saveProviderApiKey');
  assert.deepEqual(saves, [['saveProviderApiKey', ['deepseek', 'sk-test'], 'provider-key-deepseek']]);
  assert.equal(api.querySelector('input[type="password"]'), null);
  assert.equal(document.activeElement, buttonIn(deepseek, 'Connect'));
});

test('a rejected API-key save keeps the draft in the open form for retry', async (t) => {
  let rejectSave = true;
  await mountPanel(t, SETUP, async () => {
    if (rejectSave) throw new Error('rejected: sk-test-draft');
    return true;
  });
  const connect = document.querySelector('[data-provider-connect="deepseek"]');
  const row = connect.closest('.settings-resource');
  await click(connect);
  const input = row.querySelector('input[type="password"]');
  input.value = 'sk-test-draft';
  const submit = () =>
    act(async () => input.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  await submit();
  assert.equal(row.querySelector('input[type="password"]')?.value, 'sk-test-draft');
  const alert = row.querySelector('[role="alert"]');
  assert.ok(alert?.textContent.trim(), 'the save failure is shown');
  assert.doesNotMatch(alert.textContent, /sk-test-draft/);

  rejectSave = false;
  await submit();
  assert.equal(row.querySelector('input[type="password"]'), null, 'confirmed save closes the form');
});

test('Vertex AI switches to gcloud login, shows the detected login and saves without a key', async (t) => {
  const { runs } = await mountPanel(t, {
    oauth: [],
    api: [
      {
        id: 'vertex-ai',
        name: 'Vertex AI',
        authenticated: false,
        location: 'us-east5',
        projectId: 'override-project',
        adc: { state: 'ready', type: 'authorized_user', account: 'me@example.com', projectId: 'override-project' },
      },
    ],
  });
  const row = [...document.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes('Vertex AI'));
  await click(buttonIn(row, 'Connect'));
  assert.equal(vertexMode(row).textContent, 'Service account key');
  assert.deepEqual(
    (await vertexModeOptions(row)).map((option) => [option.textContent, option.getAttribute('aria-selected')]),
    [
      ['Service account key', 'true'],
      ['gcloud login (ADC)', 'false'],
      ['API key (express mode)', 'false'],
    ]
  );
  assert.ok(row.querySelector('input[aria-label="Vertex AI service-account JSON key"]'));
  assert.equal(row.querySelector('.settings-resource-meta'), null);

  await pickVertexMode(row, 'gcloud login (ADC)');
  assert.equal(vertexMode(row).textContent, 'gcloud login (ADC)');
  assert.equal(vertexMode(row).getAttribute('aria-expanded'), 'false');
  assert.equal(row.querySelector('input[aria-label="Vertex AI service-account JSON key"]'), null);
  assert.equal(
    row.querySelector('.settings-resource-meta')?.textContent,
    'gcloud login found: me@example.com · project override-project · us-east5'
  );
  const location = row.querySelector('input[aria-label="Vertex AI location"]');
  await act(async () => location.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey'),
    [
      [
        'saveProviderApiKey',
        ['vertex-ai', '', { authMode: 'adc', location: 'us-east5', projectId: 'override-project' }],
        'provider-key-vertex-ai',
      ],
    ]
  );
});

test('Vertex AI saves an express-mode API key for the global location, without location or project fields', async (t) => {
  const { runs } = await mountPanel(t, {
    oauth: [],
    api: [{ id: 'vertex-ai', name: 'Vertex AI', authenticated: false, location: 'us-east5' }],
  });
  const row = [...document.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes('Vertex AI'));
  await click(buttonIn(row, 'Connect'));
  await pickVertexMode(row, 'API key (express mode)');
  assert.equal(vertexMode(row).textContent, 'API key (express mode)');
  assert.equal(row.querySelector('input[aria-label="Vertex AI service-account JSON key"]'), null);
  assert.equal(row.querySelector('input[aria-label="Vertex AI location"]'), null);
  assert.equal(row.querySelector('input[aria-label="Vertex AI project ID override"]'), null);
  assert.equal(
    row.querySelector('.settings-resource-meta')?.textContent,
    'Express API keys support global Gemini models only.'
  );
  const input = row.querySelector('input[aria-label="Vertex AI express mode API key"]');
  assert.equal(input.type, 'password');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, ' AQ.express-key ');
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => input.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey'),
    [['saveProviderApiKey', ['vertex-ai', 'AQ.express-key', { authMode: 'api-key' }], 'provider-key-vertex-ai']]
  );
});

test('Vertex AI shows the environment region only as a hint and saves a location only when entered', async (t) => {
  const { runs } = await mountPanel(t, {
    oauth: [],
    api: [
      {
        id: 'vertex-ai',
        name: 'Vertex AI',
        authenticated: false,
        location: 'asia-northeast3',
        locationSource: 'environment',
        adc: { state: 'ready', type: 'authorized_user', account: 'me@example.com', projectId: 'p' },
      },
    ],
  });
  const row = [...document.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes('Vertex AI'));
  await click(buttonIn(row, 'Connect'));
  await pickVertexMode(row, 'gcloud login (ADC)');
  const findLocation = () => row.querySelector('input[aria-label="Vertex AI location"]');
  const location = findLocation();
  assert.equal(location.value, '');
  assert.equal(location.placeholder, 'asia-northeast3');
  assert.equal(location.required, false);
  const submit = () =>
    act(async () => findLocation().form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  await submit();
  await click(buttonIn(row, 'Connect'));
  await pickVertexMode(row, 'gcloud login (ADC)');
  await act(async () => {
    findLocation().value = 'europe-west4';
  });
  await submit();
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey').map(([, args]) => args[2]),
    [
      { authMode: 'adc', location: '', projectId: '' },
      { authMode: 'adc', location: 'europe-west4', projectId: '' },
    ]
  );
});

test('a Vertex AI login from the metadata server shows its project and location', async (t) => {
  await mountPanel(t, {
    oauth: [],
    api: [
      {
        id: 'vertex-ai',
        name: 'Vertex AI',
        authenticated: true,
        enabled: true,
        authMode: 'adc',
        location: 'us-east5',
        projectId: 'meta-project',
        adc: { state: 'ready', type: 'metadata', account: null, projectId: 'meta-project' },
      },
    ],
  });
  const row = [...document.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes('Vertex AI'));
  assert.equal(
    row.querySelector('.settings-resource-meta')?.textContent,
    'Metadata server credentials found: project meta-project · us-east5'
  );
});

test('a connected Vertex AI gcloud login shows its account, project and location', async (t) => {
  await mountPanel(t, {
    oauth: [],
    api: [
      {
        id: 'vertex-ai',
        name: 'Vertex AI',
        authenticated: true,
        enabled: true,
        authMode: 'adc',
        location: 'europe-west4',
        projectId: 'adc-project',
        adc: { state: 'ready', type: 'authorized_user', account: 'me@example.com', projectId: 'adc-project' },
      },
    ],
  });
  const row = [...document.querySelectorAll('.settings-resource')].find((r) => r.textContent.includes('Vertex AI'));
  assert.equal(
    row.querySelector('.settings-resource-meta')?.textContent,
    'gcloud login found: me@example.com · project adc-project · europe-west4'
  );
  assert.equal(row.querySelector('input[aria-label="Vertex AI location"]'), null);
});

test('a provider moves between the groups when its accounts change, also across a remount', async (t) => {
  ROSTERS['layout-flip-a'] = {
    selectedId: 'x1',
    auto: true,
    accounts: [{ id: 'x1', label: 'X', authenticated: true }],
  };
  ROSTERS['layout-flip-b'] = { selectedId: null, auto: true, accounts: [] };
  const flipSetup = {
    oauth: [
      { id: 'layout-flip-a', name: 'Flip A' },
      { id: 'layout-flip-b', name: 'Flip B' },
    ],
    api: [],
  };
  const { settle, mount, unmount } = await mountPanel(t, flipSetup);
  const emptyNames = () => [...document.querySelectorAll('.provider-accounts-empty-row b')].map((el) => el.textContent);
  const connected = (id) => document.querySelector(`[data-account-provider="${id}"]`) !== null;
  assert.deepEqual(emptyNames(), ['Flip B']);
  assert.ok(connected('layout-flip-a') && !connected('layout-flip-b'));

  // Live: A loses its account, B gains one.
  ROSTERS['layout-flip-a'] = { selectedId: null, auto: true, accounts: [] };
  ROSTERS['layout-flip-b'] = {
    selectedId: 'y1',
    auto: true,
    accounts: [{ id: 'y1', label: 'Y', authenticated: true }],
  };
  await act(async () => window.dispatchEvent(new window.Event('mixdog:provider-accounts-changed')));
  await settle();
  assert.deepEqual(emptyNames(), ['Flip A']);
  assert.ok(connected('layout-flip-b') && !connected('layout-flip-a'));

  // While another category is open (panel unmounted), A gets an account again.
  await unmount();
  ROSTERS['layout-flip-a'] = {
    selectedId: 'x2',
    auto: true,
    accounts: [{ id: 'x2', label: 'X2', authenticated: true }],
  };
  await mount();
  assert.ok(connected('layout-flip-a'), 'a remount revalidates the cached empty roster');
  assert.deepEqual(emptyNames(), []);
});
test('a provider signed in from another window leaves the empty group on the core roster push', async (t) => {
  ROSTERS['layout-push'] = { selectedId: null, auto: true, accounts: [] };
  const { settle, mount, unmount } = await mountPanel(t, {
    oauth: [{ id: 'layout-push', name: 'Push OAuth' }],
    api: [],
  });
  await unmount();
  // The window's sections feed; reads are still the test daemon's (no core endpoint behind it).
  let push = null;
  window.mixdogDesktop.sections = {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: (listener) => {
      push = listener;
      return () => {
        push = null;
      };
    },
  };
  await mount();
  const emptyNames = () => [...document.querySelectorAll('.provider-accounts-empty-row b')].map((el) => el.textContent);
  assert.deepEqual(emptyNames(), ['Push OAuth']);

  ROSTERS['layout-push'] = {
    selectedId: 'p1',
    auto: true,
    accounts: [{ id: 'p1', label: 'P', authenticated: true }],
  };
  const entry = { section: 'providerAccounts', key: 'layout-push', revision: 1, value: ROSTERS['layout-push'] };
  await act(async () =>
    push({ kind: 'sections', changes: [{ section: 'providerAccounts', key: 'layout-push', entry }] })
  );
  await settle();
  assert.deepEqual(emptyNames(), []);
  assert.ok(document.querySelector('[data-account-provider="layout-push"]'));
});

test('the custom provider add action sits in the header and an empty list says so', async (t) => {
  await mountPanel(t);
  const section = document.querySelector('.settings-custom-providers');
  const add = section.querySelector('button[aria-label="Add custom provider"]');
  assert.equal(add.closest('.settings-group-head').querySelector('h3').textContent, 'Custom providers');
  // The plus alone, its name on hover.
  assert.ok(add.querySelector('svg'));
  assert.equal(add.textContent, '');
  assert.equal(add.dataset.tooltip, 'Add custom provider');
  assert.equal(section.querySelector('.settings-empty').textContent, 'No custom providers yet.');
});

test('Antigravity ACP renders once under OAuth providers and hides empty legacy ACP section', async (t) => {
  ROSTERS['acp-antigravity'] = { selectedId: null, auto: true, accounts: [] };
  const acpSetup = {
    oauth: [{ id: 'acp-antigravity', name: 'Antigravity ACP' }],
    api: [],
  };
  const emptyToolModules = { toolModules: { acpAgents: { enabled: true, agents: [] } } };
  const { settle, unmount } = await mountPanel(t, acpSetup, async () => true, emptyToolModules);

  assert.equal(document.querySelector('[data-acp-agents]'), null);
  assert.ok(!document.body.textContent.includes('No agents were reported'));
  assert.deepEqual(
    [...document.querySelectorAll('.provider-accounts-empty-row b')].map((el) => el.textContent),
    ['Antigravity ACP']
  );

  // Multi-account state: renders once as a connected OAuth provider card with both accounts and still no legacy ACP section.
  ROSTERS['acp-antigravity'] = {
    selectedId: 'ag-1',
    auto: true,
    accounts: [
      { id: 'ag-1', label: 'Work', email: 'work@mixdog.test', authenticated: true },
      { id: 'ag-2', label: 'Personal', email: 'personal@mixdog.test', authenticated: true },
    ],
  };
  await act(async () => window.dispatchEvent(new window.Event('mixdog:provider-accounts-changed')));
  await settle();

  assert.equal(document.querySelector('[data-acp-agents]'), null);
  assert.ok(!document.body.textContent.includes('No agents were reported'));
  const cards = [...document.querySelectorAll('[data-account-provider="acp-antigravity"]')];
  assert.equal(cards.length, 1);
  assert.deepEqual(
    [...cards[0].querySelectorAll('[data-account-id]')].map((el) => el.dataset.accountId),
    ['ag-1', 'ag-2']
  );
  await unmount();
});

test('ProvidersPanel still renders AcpProviders when toolModules.acpAgents.agents is non-empty', async (t) => {
  const toolModules = {
    toolModules: {
      acpAgents: {
        enabled: true,
        agents: [
          {
            id: 'external-agent',
            label: 'External Agent',
            provider: 'acp-external',
            state: 'signedOut',
            canSignIn: true,
            models: [],
          },
        ],
      },
    },
  };
  await mountPanel(t, SETUP, async () => true, toolModules);
  const section = document.querySelector('[data-acp-agents]');
  assert.ok(section);
  assert.ok(section.querySelector('[data-acp-agent="external-agent"]'));
});

test('OAuthControl for acp-antigravity supports manual redirect paste, wait labels, and direct failure reason', async (t) => {
  let pushLoginUpdate = null;
  const opened = [];
  const begin = Promise.withResolvers();
  window.mixdogDesktop = {
    openExternal: async (url) => opened.push(url),
    sections: {
      subscribeLoginUpdated(listener) {
        pushLoginUpdate = listener;
        return () => {
          pushLoginUpdate = null;
        };
      },
      subscribeLoginFeedLost() {
        return () => {};
      },
      async loginFeed() {
        return { lost: false, state: null };
      },
    },
  };
  const runs = [];
  let rejectComplete = null;
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const api = {
    invokeCapability: async () => ({ value: {} }),
  };
  await act(async () =>
    root.render(
      React.createElement(OAuthControl, {
        api,
        provider: { id: 'acp-antigravity', name: 'Antigravity ACP' },
        disabled: false,
        addAccount: true,
        run: async (capability, args, key) => {
          runs.push([capability, args, key]);
          if (capability === 'beginOAuthProviderLogin') {
            await begin.promise;
            return {
              flowId: 'flow-acp-1',
              provider: 'acp-antigravity',
              url: null,
              manualUrl: null,
              userCode: null,
              state: 'pending',
              completed: false,
              settling: false,
              error: null,
              manualCodeSupported: false,
            };
          }
          if (capability === 'completeOAuthProviderLogin') {
            return new Promise((_resolve, reject) => {
              rejectComplete = reject;
            });
          }
          return undefined;
        },
      })
    )
  );

  // Initial Starting state: no URL and manualCodeSupported is false, so only the starting label shows.
  await click(document.querySelector('button[aria-label="Add account"]'));
  const dialog = document.querySelector('[role="dialog"]');
  assert.ok(dialog);
  assert.equal(
    dialog.querySelector('[role="status"]').textContent,
    'Starting the agent and waiting for the sign-in page…'
  );
  assert.equal(dialog.querySelector('input[name="code"]'), null);
  await act(async () => begin.resolve());
  assert.deepEqual(opened, []);

  // Authorize state from loginUpdated: URL + manualUrl arrive with manualCodeSupported: true.
  const authUrl = 'https://accounts.google.com/o/oauth2/auth?client_id=agy';
  const authorize = () =>
    pushLoginUpdate({
      flowId: 'flow-acp-1',
      state: {
        flowId: 'flow-acp-1',
        provider: 'acp-antigravity',
        url: authUrl,
        manualUrl: authUrl,
        userCode: null,
        state: 'pending',
        completed: false,
        settling: false,
        error: null,
        manualCodeSupported: true,
      },
    });
  await act(authorize);
  await act(authorize);
  assert.deepEqual(opened, [authUrl]);
  await click(dialog.querySelector('button[aria-label="Open again"]'));
  assert.deepEqual(opened, [authUrl, authUrl]);
  assert.equal(dialog.querySelector('[role="status"]').textContent, 'Finish signing in in your browser.');
  assert.equal(
    dialog.querySelector('.mx-row.is-wide .mixdog-settings__row-title').textContent,
    'Sign-in redirect URL or code'
  );
  const codeInput = dialog.querySelector('input[name="code"]');
  assert.equal(codeInput.placeholder, 'Paste the final redirect URL or code');

  // Submitting the pasted redirect URL invokes completeOAuthProviderLogin while loginUpdated publishes settling: true.
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(
      codeInput,
      'http://127.0.0.1:41234/callback?code=abc'
    );
    codeInput.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => codeInput.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'completeOAuthProviderLogin'),
    [
      [
        'completeOAuthProviderLogin',
        ['flow-acp-1', 'http://127.0.0.1:41234/callback?code=abc'],
        'oauth-complete-acp-antigravity',
      ],
    ]
  );
  await act(async () =>
    pushLoginUpdate({
      flowId: 'flow-acp-1',
      state: {
        flowId: 'flow-acp-1',
        provider: 'acp-antigravity',
        url: authUrl,
        manualUrl: authUrl,
        userCode: null,
        state: 'pending',
        completed: false,
        settling: true,
        error: null,
        manualCodeSupported: true,
      },
    })
  );
  assert.equal(dialog.querySelector('[role="status"]').textContent, 'Signed in. Reading the models…');
  assert.equal(dialog.querySelector('input[name="code"]'), null);

  // Terminal failed state from loginUpdated (and rejected complete promise): failure reason renders directly.
  const failureMessage = 'agy binary download failed: 503 Service Unavailable';
  await act(async () => {
    pushLoginUpdate({
      flowId: 'flow-acp-1',
      state: {
        flowId: 'flow-acp-1',
        provider: 'acp-antigravity',
        url: null,
        manualUrl: null,
        userCode: null,
        state: 'failed',
        completed: false,
        settling: false,
        error: failureMessage,
        manualCodeSupported: false,
      },
    });
    rejectComplete(new Error(failureMessage));
  });
  const alert = dialog.querySelector('[role="alert"]');
  assert.ok(alert?.textContent.includes(failureMessage));
  assert.ok(!alert?.textContent.includes("Sign-in didn't finish."));
});

test('closing Antigravity ACP during startup cancels the late flow without opening a page', async (t) => {
  const begin = Promise.withResolvers();
  const cancelled = [];
  const opened = [];
  window.mixdogDesktop = { openExternal: async (url) => opened.push(url) };
  const root = createRoot(document.querySelector('main'));
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(OAuthControl, {
        api: { invokeCapability: async () => ({ value: {} }) },
        provider: { id: 'acp-antigravity' },
        disabled: false,
        run: async (capability, args) => {
          if (capability === 'beginOAuthProviderLogin') return begin.promise;
          if (capability === 'cancelOAuthProviderLogin') cancelled.push(args);
        },
      })
    )
  );
  await click(buttonIn(document, 'Connect'));
  await click(document.querySelector('[aria-label="Close OAuth login"]'));
  await act(async () => begin.resolve({ flowId: 'late', state: 'pending', url: 'https://accounts.google.com/' }));
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.deepEqual(cancelled, [['late']]);
  assert.deepEqual(opened, []);
});
