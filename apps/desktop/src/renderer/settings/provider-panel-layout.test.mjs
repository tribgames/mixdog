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
const { ProvidersPanel } = await import('./provider-panel.tsx');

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
    {
      id: 'stepfun',
      name: 'StepFun',
      url: 'https://platform.stepfun.com',
      group: 'api',
      type: 'api-key',
      enabled: true,
      authenticated: true,
      stored: true,
      env: false,
      envName: 'STEPFUN_API_KEY',
      status: 'Set',
      detail: 'stored in keychain',
      baseURL: 'https://api.stepfun.ai/step_plan/v1',
      credentialSource: 'keychain',
      peakPolicy: { mode: 'pause' },
    },
  ],
};

async function mountPanel(t, setup = SETUP, saveKey = async () => true) {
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
  const mount = async (nextSetup = setup) => {
    root ||= createRoot(document.querySelector('main'));
    await act(async () =>
      root.render(
        React.createElement(ProvidersPanel, {
          api,
          data: { providerSetup: nextSetup, __loadedSections: ['providerSetup'] },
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

test('the page runs OAuth, API-key, custom providers and ends with the usage-limits group', async (t) => {
  await mountPanel(t);
  assert.deepEqual(
    [...document.querySelectorAll('section h3')].map((h) => h.textContent),
    ['OAuth providers', 'API-key providers', 'Custom providers', 'Usage limits']
  );
});

test('registered StepFun toggles its peak settings inline without a standalone group', async (t) => {
  await mountPanel(t);
  const apiKeyGroup = document.querySelector('.settings-api-key-providers');
  const stepfun = [...apiKeyGroup.querySelectorAll('.settings-resource')].find((row) => row.textContent.includes('StepFun'));
  const settings = buttonIn(stepfun, 'Settings');
  assert.ok(settings);
  assert.equal(settings.getAttribute('aria-expanded'), 'false');
  assert.equal(document.querySelector('.settings-stepfun-peak'), null, 'no standalone peak group is rendered');

  await click(settings);
  const peak = document.querySelector('.settings-stepfun-peak');
  assert.ok(peak);
  assert.equal(peak.parentElement, stepfun.parentElement, 'peak settings sit directly under the StepFun row');
  assert.ok(apiKeyGroup.contains(peak), 'peak settings stay with the API-key providers');
  assert.equal(peak.querySelector('select[aria-label="Peak hours"]').value, 'pause', 'settings read the provider setup row');
  assert.equal(settings.getAttribute('aria-expanded'), 'true');

  await click(settings);
  assert.equal(document.querySelector('.settings-stepfun-peak'), null);
  assert.equal(settings.getAttribute('aria-expanded'), 'false');
});

test('unregistered StepFun has no settings button or peak settings', async (t) => {
  const setup = {
    oauth: [],
    api: [{ id: 'stepfun', name: 'StepFun', authenticated: false, peakPolicy: { mode: 'pause' } }],
  };
  const { mount } = await mountPanel(t, setup);
  const stepfun = document.querySelector('[data-provider-connect="stepfun"]').closest('.settings-resource');
  assert.equal(buttonIn(stepfun, 'Settings'), undefined);
  assert.equal(document.querySelector('.settings-stepfun-peak'), null);

  await mount({ ...setup, api: [{ ...setup.api[0], authenticated: true }] });
  assert.ok(buttonIn(stepfun, 'Settings'));
  await click(buttonIn(stepfun, 'Settings'));
  assert.ok(document.querySelector('.settings-stepfun-peak'));

  await mount(setup);
  assert.equal(buttonIn(stepfun, 'Settings'), undefined);
  assert.equal(document.querySelector('.settings-stepfun-peak'), null);
});

test('StepFun key editing and peak settings never open together', async (t) => {
  await mountPanel(t);
  const stepfun = [...document.querySelectorAll('.settings-resource')].find((row) => row.textContent.includes('StepFun'));
  await click(buttonIn(stepfun, 'Edit'));
  assert.ok(stepfun.querySelector('input[aria-label="Base URL"]'));
  assert.equal(document.querySelector('.settings-stepfun-peak'), null);

  await click(buttonIn(stepfun, 'Settings'));
  assert.equal(stepfun.querySelector('input[aria-label="Base URL"]'), null);
  assert.ok(document.querySelector('.settings-stepfun-peak'));

  await click(buttonIn(stepfun, 'Edit'));
  assert.ok(stepfun.querySelector('input[aria-label="Base URL"]'));
  assert.equal(document.querySelector('.settings-stepfun-peak'), null);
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
  const modes = [...row.querySelectorAll('[role="group"][aria-label="Vertex AI authentication"] button')];
  assert.deepEqual(
    modes.map((button) => [button.textContent, button.getAttribute('aria-pressed')]),
    [
      ['Service account key', 'true'],
      ['gcloud login (ADC)', 'false'],
      ['API key (express mode)', 'false'],
    ]
  );
  assert.ok(row.querySelector('input[aria-label="Vertex AI service-account JSON key"]'));
  assert.equal(row.querySelector('.settings-resource-meta'), null);

  await click(modes[1]);
  assert.equal(modes[1].getAttribute('aria-pressed'), 'true');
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
  await click(buttonIn(row, 'API key (express mode)'));
  assert.equal(buttonIn(row, 'API key (express mode)').getAttribute('aria-pressed'), 'true');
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
  await click(buttonIn(row, 'gcloud login (ADC)'));
  const findLocation = () => row.querySelector('input[aria-label="Vertex AI location"]');
  const location = findLocation();
  assert.equal(location.value, '');
  assert.equal(location.placeholder, 'asia-northeast3');
  assert.equal(location.required, false);
  const submit = () =>
    act(async () => findLocation().form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  await submit();
  await click(buttonIn(row, 'Connect'));
  await click(buttonIn(row, 'gcloud login (ADC)'));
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

test('StepFun positive: settings defaults the base URL and saves it with a new key', async (t) => {
  const { runs } = await mountPanel(t, {
    oauth: [],
    api: [{ id: 'stepfun', name: 'StepFun', authenticated: false }],
  });
  const connect = document.querySelector('[data-provider-connect="stepfun"]');
  const row = connect.closest('.settings-resource');
  await click(connect);
  const baseURL = row.querySelector('input[aria-label="Base URL"]');
  const key = row.querySelector('input[type="password"]');
  assert.equal(baseURL.value, 'https://api.stepfun.ai/step_plan/v1', 'StepFun defaults to the global Step Plan URL');
  assert.equal(key.required, true, 'a first StepFun key is required');
  key.value = 'sk-stepfun';
  await act(async () => key.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey'),
    [
      [
        'saveProviderApiKey',
        ['stepfun', 'sk-stepfun', { baseURL: 'https://api.stepfun.ai/step_plan/v1' }],
        'provider-key-stepfun',
      ],
    ],
    'StepFun saves the key and base URL through the provider capability'
  );
});

test('StepFun positive: a blank key keeps the stored key while saving a new base URL', async (t) => {
  const { runs } = await mountPanel(t, {
    oauth: [],
    api: [
      {
        id: 'stepfun',
        name: 'StepFun',
        authenticated: true,
        baseURL: 'https://api.stepfun.ai/step_plan/v1',
      },
    ],
  });
  const edit = [...document.querySelectorAll('.settings-resource button')].find((button) => button.textContent === 'Edit');
  assert.ok(edit);
  const row = edit.closest('.settings-resource');
  await click(edit);
  const baseURL = row.querySelector('input[aria-label="Base URL"]');
  const key = row.querySelector('input[type="password"]');
  assert.equal(baseURL.value, 'https://api.stepfun.ai/step_plan/v1');
  assert.equal(key.required, false);
  baseURL.value = 'https://api.stepfun.com/v1';
  await act(async () => key.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey'),
    [
      [
        'saveProviderApiKey',
        ['stepfun', '', { baseURL: 'https://api.stepfun.com/v1' }],
        'provider-key-stepfun',
      ],
    ]
  );

  await click(buttonIn(row, 'Edit'));
  const reopenedBaseURL = row.querySelector('input[aria-label="Base URL"]');
  assert.equal(
    reopenedBaseURL.value,
    'https://api.stepfun.com/v1',
    'reopening before the settings refresh shows the URL that was just saved'
  );
  await act(async () =>
    reopenedBaseURL.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey').map(([, args]) => args),
    [
      ['stepfun', '', { baseURL: 'https://api.stepfun.com/v1' }],
      ['stepfun', '', { baseURL: 'https://api.stepfun.com/v1' }],
    ],
    'a second blank-key save cannot revert the route from a stale default'
  );
});

test('StepFun negative: refreshed provider data replaces a bridged base URL', async (t) => {
  const initialSetup = {
    oauth: [],
    api: [
      {
        id: 'stepfun',
        name: 'StepFun',
        authenticated: true,
        baseURL: 'https://api.stepfun.ai/step_plan/v1',
      },
    ],
  };
  const { runs, mount } = await mountPanel(t, initialSetup);
  const edit = [...document.querySelectorAll('.settings-resource button')].find((button) => button.textContent === 'Edit');
  const row = edit.closest('.settings-resource');
  await click(edit);
  const baseURL = row.querySelector('input[aria-label="Base URL"]');
  baseURL.value = 'https://api.stepfun.com/v1';
  await act(async () => baseURL.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));

  const externalURL = 'https://api.stepfun.ai/v1';
  await mount({
    ...initialSetup,
    api: [{ ...initialSetup.api[0], baseURL: externalURL }],
  });
  const externalEdit = [...document.querySelectorAll('.settings-resource button')].find(
    (button) => button.textContent === 'Edit'
  );
  const externalRow = externalEdit.closest('.settings-resource');
  await click(externalEdit);
  const reopenedBaseURL = externalRow.querySelector('input[aria-label="Base URL"]');
  assert.equal(
    reopenedBaseURL.value,
    externalURL,
    'provider data from another client wins over the temporary saved-URL bridge'
  );
  await act(async () =>
    reopenedBaseURL.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  assert.deepEqual(
    runs.filter(([capability]) => capability === 'saveProviderApiKey').at(-1)[1],
    ['stepfun', '', { baseURL: externalURL }],
    'saving after an external route change writes the current provider route'
  );
});
