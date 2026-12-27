import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { dialogTitled, foldTitled, rowTitled } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

// react-dom reads the DOM at load time (input-event support), so the window must exist first.
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Event', 'MouseEvent', 'Node', 'Element'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { ProvidersPanel } = await import('./provider-panel.tsx');

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const CUSTOM = {
  id: 'custom:acme',
  name: 'Acme',
  custom: true,
  protocol: 'openai-chat',
  baseURL: 'https://acme.test/v1',
  // The backend row (provider-admin customProviderRow): v2 fields plus effective rows.
  schemaVersion: 2,
  auth: 'key',
  discovery: { newModelsHidden: false },
  modelOverrides: { 'acme-1': { manual: true } },
  models: [{ id: 'acme-1', manual: true, hidden: false }],
  authenticated: true,
  enabled: true,
};
const BUILTIN = { id: 'deepseek', name: 'DeepSeek', authenticated: false };

function mount(t, { calls, handlers = {}, api = [BUILTIN, CUSTOM] } = {}) {
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const confirms = [];
  const run = async (capability, args) => {
    calls.push({ capability, args });
    const handler = handlers[capability];
    return handler ? handler(...args) : undefined;
  };
  const render = (providers = api) =>
    act(async () =>
      root.render(
        React.createElement(ProvidersPanel, {
          api: {},
          data: { providerSetup: { api: providers, oauth: [] }, __loadedSections: ['providerSetup'] },
          pending: '',
          run,
          confirm: (options) => confirms.push(options),
        })
      )
    );
  return { render, confirms };
}

const button = (label) =>
  [...document.querySelectorAll('button')].find(
    (el) => (el.getAttribute('aria-label') || el.textContent.trim()) === label
  );
const click = (el) => act(async () => el.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
async function type(el, value) {
  const proto = el.tagName === 'TEXTAREA' ? window.HTMLTextAreaElement : window.HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(el, value);
    el.dispatchEvent(new window.Event('input', { bubbles: true }));
    el.dispatchEvent(new window.Event('change', { bubbles: true }));
  });
}
const field = (label) =>
  document.getElementById(
    document.querySelector(`label`) &&
      [...document.querySelectorAll('label')].find((l) => l.textContent === label).htmlFor
  );
const customForm = () => dialogTitled(/custom provider$/);
const modelEditor = () => dialogTitled(/^Edit model /);
const submit = () =>
  act(async () => customForm().dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));

test('an edit of a provider deleted elsewhere stays an edit and is refused, never saved as a new provider', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      saveCustomProvider: () => {
        throw new Error('[custom-provider] unknown custom provider "custom:acme"');
      },
    },
  });
  await render();
  const card = [...document.querySelectorAll('.settings-custom-providers .settings-group-body')].find((body) =>
    body.textContent.includes('Acme')
  );
  await click([...card.querySelectorAll('button')].find((el) => el.textContent.trim() === 'Edit'));
  // Another window deletes it: the list the panel is handed no longer holds it.
  await render([BUILTIN]);
  const dialog = () => dialogTitled('Edit custom provider');
  assert.ok(dialog());
  await submit();
  const saves = calls.filter((call) => call.capability === 'saveCustomProvider');
  assert.equal(saves.length, 1);
  assert.equal(saves[0].args[0].id, 'custom:acme', 'the save names the edited provider');
  assert.match(dialog().textContent, /This custom provider was deleted\./);
});

test('form offers the three formats and masks the API key', async (t) => {
  const calls = [];
  const { render } = mount(t, { calls, handlers: { testCustomProvider: () => ({ ok: true }) } });
  await render();
  await click(button('Add custom provider'));
  const format = button('API format');
  await click(format);
  const options = [...document.querySelectorAll('[role=option]')].map((o) => o.textContent);
  assert.deepEqual(options, ['OpenAI Chat Completions', 'OpenAI Responses', 'Anthropic Messages']);
  assert.equal(document.querySelector('[role=option][aria-selected=true]').textContent, 'OpenAI Chat Completions');
  await click(button('OpenAI Responses'));
  assert.equal(format.textContent, 'OpenAI Responses');
  assert.equal(document.querySelector('[role=listbox]'), null);
  await click(format);
  await act(async () =>
    document
      .querySelector('[role=listbox]')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'End', bubbles: true }))
  );
  await act(async () =>
    document
      .querySelector('[role=listbox]')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  );
  assert.equal(format.textContent, 'Anthropic Messages');
  await type(field('Display name'), 'Manual');
  await type(field('Base URL'), 'https://manual.test/v1');
  await type(field('API key'), 'test-key');
  await click(button('Test connection'));
  assert.equal(calls.at(-1).args[0].protocol, 'anthropic');
  assert.equal(field('API key').type, 'password');
  assert.equal(field('API key').required, true);
  // The only textarea is the advanced request options JSON field.
  assert.deepEqual(
    [...customForm().querySelectorAll('textarea')].map((area) => area.labels[0].textContent),
    ['Advanced request options']
  );
  assert.equal(button('Discover models'), undefined);
  const footer = document.querySelector('[role=dialog] > footer');
  assert.deepEqual(
    [...footer.querySelectorAll('button')].map((el) => el.textContent),
    ['Test connection', 'Cancel', 'Save']
  );
  assert.equal(footer.querySelector('[type=submit]').form, customForm());
});

test('registration saves without model IDs and relies on the shared catalog refresh', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      discoverCustomProviderModels: () => ({ models: [{ id: 'found-1' }] }),
      saveCustomProvider: (input) => ({ ...input, id: 'custom:new' }),
    },
  });
  await render();
  await click(button('Add custom provider'));
  assert.equal(document.querySelector('details').open, false);
  await type(field('Display name'), 'New');
  await type(field('Base URL'), 'https://new.test/v1');
  await type(field('API key'), 'sk-secret');
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider');
  assert.deepEqual(save.args[0], {
    schemaVersion: 2,
    name: 'New',
    protocol: 'openai-chat',
    baseURL: 'https://new.test/v1',
    apiKey: 'sk-secret',
    auth: 'key',
    modelOverrides: {},
  });
  assert.equal(calls.filter((call) => call.capability === 'discoverCustomProviderModels').length, 1);
  assert.equal(customForm(), null);
});

const fillNew = async () => {
  await click(button('Add custom provider'));
  await type(field('Display name'), 'New');
  await type(field('Base URL'), 'https://new.test/v1');
  await type(field('API key'), 'sk-secret');
};
const alerts = () => [...document.querySelectorAll('[role=alert]')].map((el) => el.textContent).join('\n');

test('empty discovery on save asks for manual models; manual models are saved without discovery', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: { discoverCustomProviderModels: () => ({ models: [] }), saveCustomProvider: (i) => i },
  });
  await render();
  await fillNew();
  await submit();
  assert.match(alerts(), /returned no models/);
  assert.equal(document.querySelector('details').open, true);
  await type(document.querySelector('details input'), 'm-1');
  await click(button('Add model'));
  await type(document.querySelector('details input'), 'm-2');
  await click(button('Add model'));
  await click(button('Remove m-2'));
  calls.length = 0;
  await submit();
  assert.equal(
    calls.some((c) => c.capability === 'discoverCustomProviderModels'),
    false
  );
  const saved = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(saved.schemaVersion, 2);
  assert.equal('models' in saved, false);
  assert.deepEqual(saved.modelOverrides, { 'm-1': { manual: true } });
});

test('editing shows manual models expanded; add/remove go through v2 overrides and keep their settings', async (t) => {
  const calls = [];
  const overrides = {
    'acme-1': { manual: true, name: 'Acme One', contextWindow: 1000 },
    'acme-2': { manual: true, reasoning: { levels: ['low'] } },
    discovered: { hidden: true },
  };
  const { render } = mount(t, {
    calls,
    api: [
      {
        ...CUSTOM,
        modelOverrides: overrides,
        models: [
          { id: 'acme-1', manual: true },
          { id: 'acme-2', manual: true },
        ],
      },
    ],
    handlers: { saveCustomProvider: (i) => i },
  });
  await render();
  await click(button('Edit'));
  assert.equal(document.querySelector('details').open, true);
  await type(document.querySelector('details input'), 'extra');
  await click(button('Add model'));
  await click(button('Remove acme-2'));
  await submit();
  const saved = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal('models' in saved, false);
  assert.deepEqual(saved.modelOverrides, {
    'acme-1': { name: 'Acme One', contextWindow: 1000, manual: true },
    // Removing a manual model drops only `manual`; its own settings stay.
    'acme-2': { reasoning: { levels: ['low'] } },
    discovered: { hidden: true },
    extra: { manual: true },
  });
  assert.equal(
    calls.some((c) => c.capability === 'discoverCustomProviderModels'),
    false
  );
});

test('visible explicit models are still submitted after the URL changes, and editing the draft clears errors', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      saveCustomProvider: (i) => i,
      testCustomProvider: () => ({ ok: false, phase: 'discovery', error: { kind: 'empty' } }),
    },
  });
  await render();
  await click(button('Edit'));
  await type(field('Base URL'), 'https://other.test/v1');
  await click(button('Test connection'));
  assert.deepEqual(calls.at(-1).args[0].modelOverrides, CUSTOM.modelOverrides);
  await click(button('Test connection'));
  assert.match(alerts(), /returned no models/);
  await type(document.querySelector('details input'), 'z');
  assert.equal(alerts(), '');
  await submit();
  assert.deepEqual(calls.find((c) => c.capability === 'saveCustomProvider').args[0].modelOverrides, {
    ...CUSTOM.modelOverrides,
    z: { manual: true },
  });
});

test('non-local HTTP base URLs are rejected before any backend call', async (t) => {
  const calls = [];
  const { render } = mount(t, { calls, handlers: { testCustomProvider: () => ({ ok: true }) } });
  await render();
  await click(button('Add custom provider'));
  await type(field('Base URL'), 'http://remote.test/v1');
  await click(button('Test connection'));
  assert.match(document.querySelector('[role=alert]').textContent, /HTTPS/);
  assert.equal(calls.length, 0);
  await type(field('Base URL'), 'http://localhost:11434/v1');
  await click(button('Test connection'));
  assert.equal(calls.length, 1);
});

test('edit keeps secret blank, sends id; delete is confirmed', async (t) => {
  const calls = [];
  const { render, confirms } = mount(t, { calls, handlers: { saveCustomProvider: (i) => i } });
  await render();
  await click(button('Edit'));
  assert.equal(document.querySelector('[role=dialog]'), customForm());
  assert.equal(field('API key').value, '');
  assert.equal(field('API key').required, false);
  assert.equal(field('Display name').value, 'Acme');
  // The only textarea is the advanced request options JSON field.
  assert.deepEqual(
    [...customForm().querySelectorAll('textarea')].map((area) => area.labels[0].textContent),
    ['Advanced request options']
  );
  await type(field('Display name'), 'Acme 2');
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(save.id, 'custom:acme');
  assert.equal('apiKey' in save, false);
  assert.equal(save.auth, 'key');
  assert.equal(save.schemaVersion, 2);
  assert.deepEqual(save.modelOverrides, CUSTOM.modelOverrides);

  await click(button('Delete'));
  assert.equal(
    calls.some((c) => c.capability === 'removeCustomProvider'),
    false
  );
  assert.equal(confirms.length, 1);
  await confirms[0].onConfirm();
  assert.deepEqual(calls.at(-1), { capability: 'removeCustomProvider', args: ['custom:acme'] });
});

const levelsTrigger = () => modelEditor().querySelector('[role=combobox][aria-label="Reasoning levels"]');
const levelOption = (name) =>
  [...document.querySelectorAll('[role=listbox][aria-label="Reasoning levels"] [role=option]')].find(
    (o) => o.textContent === name
  );
// The levels dropdown is a checklist menu: it opens on demand and stays open while toggling.
async function toggleLevel(name) {
  if (!levelOption(name)) await click(levelsTrigger());
  await click(levelOption(name));
}
const editorBtn = (label) =>
  [...modelEditor().querySelectorAll('footer button')].find((el) => el.textContent === label);
const ROWS = [
  {
    id: 'acme-1',
    manual: false,
    hidden: false,
    supportsReasoning: true,
    reasoningLevels: ['low', 'high'],
    customReasoning: {},
  },
  { id: 'acme-2', manual: false, hidden: true, customReasoning: {} },
];
const withRows = (extra = {}) => ({ ...CUSTOM, models: ROWS, ...extra });
// Consistent with ROWS, as the runtime's effective rows always are.
const OVERRIDDEN = { 'acme-1': { maxOutputTokens: 9, reasoning: { levels: ['low', 'high'] } } };

test('keyless provider disables the key field and its source control, and saves auth none without a key', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: { discoverCustomProviderModels: () => ({ models: [{ id: 'm' }] }), saveCustomProvider: (i) => i },
  });
  await render();
  await click(button('Add custom provider'));
  await type(field('Display name'), 'Local');
  await type(field('Base URL'), 'http://localhost:11434/v1');
  await submit();
  assert.match(alerts(), /No API key/);
  assert.equal(button('Direct input').disabled, false);
  await act(async () => document.querySelector('input[aria-label="No authentication (local server)"]').click());
  assert.equal(button('Direct input').disabled, true);
  assert.equal(button('Environment variable').disabled, true);
  assert.equal(field('API key').disabled, true);
  assert.equal(field('API key').required, false);
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(save.auth, 'none');
  assert.equal('apiKey' in save, false);
});

const settle = (ms = 400) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
const hint = () => rowTitled('API key environment variable', customForm()).querySelector('[role=status]');

test('environment variable mode: control, hints, contract-shaped input and invalid name', async (t) => {
  const calls = [];
  let found = true;
  const { render } = mount(t, {
    calls,
    handlers: {
      checkCustomProviderKeyEnv: () => ({ found }),
      discoverCustomProviderModels: () => ({ models: [{ id: 'm' }] }),
      saveCustomProvider: (i) => i,
      testCustomProvider: () => ({ ok: true }),
    },
  });
  await render();
  await click(button('Add custom provider'));
  const group = document.querySelector('[role=radiogroup][aria-label="API key source"]');
  assert.equal(group.closest('.mx-row'), rowTitled('API key'));
  assert.equal(button('Direct input').getAttribute('aria-checked'), 'true');
  await type(field('Display name'), 'Env');
  await type(field('Base URL'), 'https://env.test/v1');
  await click(button('Environment variable'));
  assert.equal(field('API key environment variable').type, 'text');
  assert.equal(hint(), null);

  await type(field('API key environment variable'), '1BAD');
  await settle();
  assert.equal(hint(), null);
  await submit();
  assert.match(alerts(), /valid environment variable name/);
  assert.equal(
    calls.some((c) => c.capability === 'saveCustomProvider'),
    false
  );

  await type(field('API key environment variable'), 'GROQ_API_KEY');
  await settle();
  assert.deepEqual(calls.filter((c) => c.capability === 'checkCustomProviderKeyEnv').at(-1).args, ['GROQ_API_KEY']);
  assert.equal(hint().textContent, 'Environment variable found. The key is read each time and is not stored.');

  found = false;
  await type(field('API key environment variable'), 'GROQ_KEY');
  await settle();
  assert.equal(hint().textContent, 'GROQ_KEY was not found yet. If you just set it, restart the app to apply it.');

  await click(button('Test connection'));
  const tested = calls.find((c) => c.capability === 'testCustomProvider').args[0];
  assert.equal(tested.apiKeyEnv, 'GROQ_KEY');
  assert.equal('apiKey' in tested, false);
  // Not found is a warning only: save still goes through.
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(save.apiKeyEnv, 'GROQ_KEY');
  assert.equal('apiKey' in save, false);
  assert.equal(customForm(), null);
});

test('env mode with an unset variable still saves when discovery fails; direct mode stays blocked', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      checkCustomProviderKeyEnv: () => ({ found: false }),
      discoverCustomProviderModels: () => ({
        models: [],
        error: { kind: 'authentication', status: 401, message: 'x' },
      }),
      saveCustomProvider: (i) => i,
    },
  });
  await render();
  await click(button('Add custom provider'));
  await type(field('Display name'), 'Env');
  await type(field('Base URL'), 'https://env.test/v1');
  await type(field('API key'), 'sk-x');
  await submit();
  assert.equal(
    calls.some((c) => c.capability === 'saveCustomProvider'),
    false
  );
  await click(button('Environment variable'));
  await type(field('API key environment variable'), 'UNSET_KEY');
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(save.apiKeyEnv, 'UNSET_KEY');
  assert.equal(customForm(), null);
});

test('editing an env-key provider opens in env mode; switching to direct clears it', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    api: [{ ...CUSTOM, apiKeyEnv: 'ACME_KEY' }],
    handlers: { checkCustomProviderKeyEnv: () => ({ found: true }), saveCustomProvider: (i) => i },
  });
  await render();
  await click(button('Edit'));
  assert.equal(field('API key environment variable').value, 'ACME_KEY');
  assert.equal(button('Environment variable').getAttribute('aria-checked'), 'true');
  await settle();
  await submit();
  assert.equal(calls.find((c) => c.capability === 'saveCustomProvider').args[0].apiKeyEnv, 'ACME_KEY');

  await click(button('Edit'));
  await click(button('Direct input'));
  assert.equal(field('API key').required, true);
  await submit();
  assert.match(alerts(), /No API key/);
  await type(field('API key'), 'sk-new');
  calls.length = 0;
  await submit();
  const save = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(save.apiKey, 'sk-new');
  assert.equal(save.apiKeyEnv, null);
});

test('model editor sends only touched fields: chips, explicit [], reset null', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    api: [withRows({ modelOverrides: OVERRIDDEN })],
    handlers: { updateCustomProviderModel: () => ({}) },
  });
  await render();
  await click(button('Edit'));
  await click(button('Edit model acme-1'));
  // One row with a summary trigger; the menu lists every level with a check on the chosen ones.
  assert.equal(levelsTrigger().textContent, 'low · high');
  await click(levelsTrigger());
  assert.equal(
    document.querySelector('[role=listbox][aria-label="Reasoning levels"]').getAttribute('aria-multiselectable'),
    'true'
  );
  assert.equal(levelOption('low').getAttribute('aria-selected'), 'true');
  assert.equal(levelOption('medium').getAttribute('aria-selected'), 'false');
  await toggleLevel('medium');
  assert.equal(levelOption('medium').getAttribute('aria-selected'), 'true');
  assert.equal(levelsTrigger().textContent, 'low · medium · high');
  await toggleLevel('none');
  assert.equal(levelsTrigger().textContent, 'none · low · medium · high');
  await click(editorBtn('Save'));
  const args = () => calls.filter((c) => c.capability === 'updateCustomProviderModel').at(-1).args;
  assert.deepEqual(args(), ['custom:acme', 'acme-1', { reasoning: { levels: ['none', 'low', 'medium', 'high'] } }]);

  await click(button('Edit model acme-1'));
  for (const name of ['low', 'high']) await toggleLevel(name);
  await click(editorBtn('Save'));
  assert.deepEqual(args()[2], { reasoning: { levels: [] } });

  await click(button('Edit model acme-1'));
  await click(button('Reset Reasoning levels to inherited'));
  await type(field('Context window'), '5000');
  await click(button('Reset Max output tokens to inherited'));
  await click(editorBtn('Save'));
  assert.deepEqual(args()[2], { reasoning: { levels: null }, contextWindow: 5000, maxOutputTokens: null });
});

test('reopening a model editor after a save shows the saved values and keeps unsaved provider fields', async (t) => {
  const calls = [];
  const api = [withRows()];
  const { render } = mount(t, {
    calls,
    api,
    handlers: {
      updateCustomProviderModel: () => {
        // The panel reloads the provider after a refreshing capability.
        api[0] = withRows({ models: [{ ...ROWS[0], contextWindow: 12345 }, ROWS[1]] });
        return {};
      },
    },
  });
  await render();
  await click(button('Edit'));
  await type(field('Display name'), 'Draft name');
  await click(button('Edit model acme-1'));
  await type(rowTitled('Context window', modelEditor()).querySelector('input'), '12345');
  await click(editorBtn('Save'));
  await render();
  await click(button('Edit model acme-1'));
  // The row carries the applied override; the placeholder is not that value.
  assert.equal(rowTitled('Context window', modelEditor()).querySelector('input').placeholder, 'Inherited');
  await click(editorBtn('Cancel'));
  assert.equal(field('Display name').value, 'Draft name');
});

test('saving the provider before the panel reloads keeps a model save made in this form', async (t) => {
  const calls = [];
  const saved = { 'acme-1': { manual: true, contextWindow: 12345 } };
  const { render } = mount(t, {
    calls,
    // The panel's reload has not landed: the form still holds the pre-save overrides.
    api: [withRows()],
    handlers: {
      updateCustomProviderModel: () => withRows({ modelOverrides: saved }),
      saveCustomProvider: (input) => input,
    },
  });
  await render();
  await click(button('Edit'));
  await type(field('Display name'), 'Draft name');
  await click(button('Edit model acme-1'));
  await type(rowTitled('Context window', modelEditor()).querySelector('input'), '12345');
  await click(editorBtn('Save'));
  await click(button('Edit model acme-1'));
  assert.ok(!button('Reset Context window to inherited').disabled, 'the reopened editor knows the saved override');
  await click(editorBtn('Cancel'));
  await submit();
  const input = calls.find((c) => c.capability === 'saveCustomProvider').args[0];
  assert.equal(input.name, 'Draft name');
  assert.deepEqual(input.modelOverrides, saved);
});

test('reopening a discovered model after a save shows the saved values, not the discovery row', async (t) => {
  const calls = [];
  const saved = { contextWindow: 12345, name: 'Saved name', reasoning: { levels: ['high'] } };
  const { render } = mount(t, {
    calls,
    api: [withRows()],
    handlers: {
      discoverCustomProviderModels: () => ({ models: ROWS }),
      updateCustomProviderModel: () => withRows({ modelOverrides: { ...CUSTOM.modelOverrides, 'acme-1': saved } }),
    },
  });
  await render();
  await click(button('Edit'));
  await click(button('Refresh models'));
  await click(button('Edit model acme-1'));
  const TITLES = { name: 'Display name', contextWindow: 'Context window', maxOutputTokens: 'Max output tokens' };
  const input = (key) => rowTitled(TITLES[key], modelEditor()).querySelector('input');
  await type(input('contextWindow'), '12345');
  await type(input('name'), 'Saved name');
  await toggleLevel('low');
  await click(editorBtn('Save'));
  await click(button('Edit model acme-1'));
  assert.equal(input('contextWindow').value, '12345');
  assert.equal(input('name').value, 'Saved name');
  assert.equal(levelsTrigger().textContent, 'high');
});

test('name is trimmed, bounded and validated inline before saving', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: { saveCustomProvider: (i) => i, discoverCustomProviderModels: () => ({ models: [{ id: 'm' }] }) },
  });
  await render();
  await click(button('Add custom provider'));
  const name = field('Display name');
  assert.equal(name.maxLength, 200);
  await type(field('Base URL'), 'https://x.test');
  await type(field('API key'), 'k');
  await type(name, '   ');
  await submit();
  assert.ok(name.getAttribute('aria-invalid') === 'true');
  assert.equal(calls.length, 0);
  await type(name, 'a'.repeat(201));
  await submit();
  assert.equal(calls.length, 0);
  assert.equal(name.getAttribute('aria-invalid'), 'true');
  await type(name, '  Ok  ');
  await submit();
  assert.equal(calls.find((c) => c.capability === 'saveCustomProvider').args[0].name, 'Ok');
});

const headersSection = () => foldTitled('HTTP headers', customForm());
const headerRows = () => [...headersSection().querySelectorAll('.mx-entry')];
const headerValues = () => headerRows().map((row) => [...row.querySelectorAll('input')].map((input) => input.value));
const lastSave = (calls) => calls.filter((c) => c.capability === 'saveCustomProvider').at(-1).args[0];

test('HTTP headers: a folded section below the models list; added headers go with test, refresh and save', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      testCustomProvider: () => ({ ok: true }),
      discoverCustomProviderModels: () => ({ models: [{ id: 'found' }] }),
      saveCustomProvider: (i) => i,
    },
  });
  await render();
  await fillNew();
  const sections = [...customForm().querySelectorAll('details')];
  assert.equal(sections.length, 3);
  assert.equal(sections[1], headersSection());
  assert.equal(sections[2].querySelector('summary').textContent, 'Advanced');
  assert.equal(sections[2].open, false);
  assert.equal(sections[0].querySelector('summary').textContent, 'Add models manually');
  assert.equal(headersSection().open, false);
  const summary = headersSection().querySelector('summary');
  assert.equal(summary.textContent, 'HTTP headers');
  assert.equal(
    headersSection().querySelector(':scope > p').textContent,
    'Optional. Sent with chat, discovery, and test calls.'
  );
  // Without headers nothing is sent.
  await click(button('Test connection'));
  assert.equal('headers' in calls.at(-1).args[0], false);
  // The first (empty) row takes the first header.
  const [name, value] = headerRows()[0].querySelectorAll('input');
  await type(name, 'originator');
  await type(value, 'codex_cli_rs');
  assert.equal(summary.textContent, 'HTTP headers· 1');
  await click(button('Add'));
  assert.equal(headerRows().length, 2);
  await type(headerRows()[1].querySelectorAll('input')[0], 'X-Team');
  await type(headerRows()[1].querySelectorAll('input')[1], 'blue');
  assert.equal(summary.textContent, 'HTTP headers· 2');
  const expected = { originator: 'codex_cli_rs', 'X-Team': 'blue' };
  await click(button('Test connection'));
  assert.deepEqual(calls.at(-1).args[0].headers, expected);
  await submit();
  const discover = calls.find((c) => c.capability === 'discoverCustomProviderModels');
  assert.deepEqual(discover.args[0].headers, expected);
  assert.deepEqual(lastSave(calls).headers, expected);
  assert.equal(customForm(), null);
});

test('HTTP headers: editing shows the stored headers open and saves changed, added and removed ones', async (t) => {
  const calls = [];
  const stored = { originator: 'codex_cli_rs', 'X-Team': 'blue' };
  const { render } = mount(t, {
    calls,
    api: [{ ...CUSTOM, headers: stored }],
    handlers: { saveCustomProvider: (i) => i },
  });
  await render();
  const edit = async () => {
    await click(button('Edit'));
    assert.equal(headersSection().open, true);
    assert.equal(headersSection().querySelector('summary').textContent, 'HTTP headers· 2');
    assert.deepEqual(headerValues(), [
      ['originator', 'codex_cli_rs'],
      ['X-Team', 'blue'],
    ]);
  };
  // An untouched dialog saves the stored headers back.
  await edit();
  await submit();
  assert.deepEqual(lastSave(calls).headers, stored);
  assert.equal(lastSave(calls).id, CUSTOM.id);
  // Change one value, add one header, remove another.
  await edit();
  await type(headerRows()[1].querySelectorAll('input')[1], 'green');
  await click(button('Add'));
  await type(headerRows()[2].querySelectorAll('input')[0], 'X-Extra');
  await type(headerRows()[2].querySelectorAll('input')[1], '1');
  await click(button('Remove originator'));
  assert.deepEqual(headerValues(), [
    ['X-Team', 'green'],
    ['X-Extra', '1'],
  ]);
  assert.equal(headersSection().querySelector('summary').textContent, 'HTTP headers· 2');
  await submit();
  assert.deepEqual(lastSave(calls).headers, { 'X-Team': 'green', 'X-Extra': '1' });
  // Removing every header sends an empty object, which clears the stored ones.
  await edit();
  await click(button('Remove originator'));
  await click(button('Remove X-Team'));
  assert.equal(headersSection().querySelector('summary').textContent, 'HTTP headers');
  await submit();
  assert.deepEqual(lastSave(calls).headers, {});
});

test('HTTP headers: a provider without headers saves none and a nameless value is refused', async (t) => {
  const calls = [];
  const { render } = mount(t, { calls, handlers: { saveCustomProvider: (i) => i } });
  await render();
  await click(button('Edit'));
  assert.equal(headersSection().open, false);
  await submit();
  assert.equal('headers' in lastSave(calls), false);
  await click(button('Edit'));
  await type(headerRows()[0].querySelectorAll('input')[1], 'orphan');
  calls.length = 0;
  await submit();
  assert.equal(calls.length, 0);
  assert.match(alerts(), /HTTP headers contains a value without a key/);
});

test('HTTP headers: a credential header is flagged inline and blocks save, test and refresh', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: {
      testCustomProvider: () => ({ ok: true }),
      discoverCustomProviderModels: () => ({ models: [{ id: 'found' }] }),
      saveCustomProvider: (i) => i,
    },
  });
  await render();
  await fillNew();
  const [name, value] = headerRows()[0].querySelectorAll('input');
  await type(value, 'Bearer sk-other');
  for (const blocked of ['Authorization', 'x-api-key', 'API-KEY']) {
    await type(name, blocked);
    const inline = headersSection().querySelector('[role=alert]');
    assert.equal(
      inline.textContent,
      `The ${blocked} header cannot be set here. Enter the API key in the API key field instead.`
    );
    assert.equal(name.getAttribute('aria-invalid'), 'true');
  }
  calls.length = 0;
  await submit();
  assert.equal(calls.length, 0);
  assert.equal(headersSection().open, true);
  await click(button('Test connection'));
  assert.equal(calls.length, 0);
  // A permitted name clears the message and unblocks save.
  await type(name, 'originator');
  assert.equal(headersSection().querySelector('[role=alert]'), null);
  assert.equal(name.getAttribute('aria-invalid'), null);
  await submit();
  assert.deepEqual(lastSave(calls).headers, { originator: 'Bearer sk-other' });
});

test('Advanced request options: JSON is saved with the provider; app-owned keys block Save inline', async (t) => {
  const calls = [];
  const { render } = mount(t, {
    calls,
    handlers: { saveCustomProvider: (i) => i, discoverCustomProviderModels: () => ({ models: [{ id: 'found' }] }) },
  });
  await render();
  await fillNew();
  const area = field('Advanced request options');
  await type(area, '{"model":"glm-5","stream":false,"temperature":0.2}');
  assert.equal(area.getAttribute('aria-invalid'), 'true');
  assert.match(customForm().querySelector('[role=alert]').textContent, /model, stream are set by the app/);
  assert.equal(button('Save').disabled, true);
  await type(area, '{"service_tier":"flex"');
  assert.match(customForm().querySelector('[role=alert]').textContent, /valid JSON/);
  assert.equal(button('Save').disabled, true);
  await type(area, '{"service_tier":"flex","provider":{"order":["z-ai"]}}');
  assert.equal(button('Save').disabled, false);
  await submit();
  assert.deepEqual(lastSave(calls).requestBody, { service_tier: 'flex', provider: { order: ['z-ai'] } });
});
